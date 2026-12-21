//! Pure-Rust automatic text substitutions (Smart Quotes, Smart Dashes, and user-defined
//! Text Replacement) applied on user typing as standalone undoable edit steps, matching
//! native macOS `NSTextView` semantics.

use rune_text_types::segmenter::{GeneralCategory, general_category};

use super::*;

const EN_DASH: &str = "\u{2013}";
const EM_DASH: &str = "\u{2014}";

/// Typographic quote strings used by Smart Quotes substitution (`“`/`”` and `‘`/`’` by default).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct QuoteStyle {
    pub double_open: String,
    pub double_close: String,
    pub single_open: String,
    pub single_close: String,
}

impl Default for QuoteStyle {
    fn default() -> Self {
        Self::english()
    }
}

impl QuoteStyle {
    /// Standard English typographic curly quotes (`“`/`”`, `‘`/`’`).
    pub fn english() -> Self {
        Self {
            double_open: "\u{201C}".into(),
            double_close: "\u{201D}".into(),
            single_open: "\u{2018}".into(),
            single_close: "\u{2019}".into(),
        }
    }

    /// Builds a [`QuoteStyle`] from `[double_open, double_close, single_open, single_close]`
    /// (matching macOS `NSSpellChecker.userQuotesArrayForLanguage:`), falling back to English
    /// curly quotes for any empty slot.
    pub fn from_quad([double_open, double_close, single_open, single_close]: [String; 4]) -> Self {
        let fallback = Self::english();
        Self {
            double_open: if double_open.is_empty() { fallback.double_open } else { double_open },
            double_close: if double_close.is_empty() { fallback.double_close } else { double_close },
            single_open: if single_open.is_empty() { fallback.single_open } else { single_open },
            single_close: if single_close.is_empty() { fallback.single_close } else { single_close },
        }
    }

    #[inline]
    pub fn double_quote(&self, opening: bool) -> &str {
        if opening { &self.double_open } else { &self.double_close }
    }

    #[inline]
    pub fn single_quote(&self, opening: bool) -> &str {
        if opening { &self.single_open } else { &self.single_close }
    }
}

/// Configurable automatic text substitutions for a [`TextEdit`] or text field
/// (`El::text_substitutions`).
///
/// Defaults to [`Self::NONE`] (all flags `false`) so code editors, command inputs, password
/// fields, URL/email inputs, and existing fields are never mutated unexpectedly. Use
/// [`Self::PROSE`] (or individual builders) on prose inputs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct TextSubstitutions {
    /// Convert straight `"` and `'` to context-aware typographic quotes (`“`/`”`, `‘`/`’`).
    pub smart_quotes: bool,
    /// Convert `--` to en-dash (`–`) and `---` (or `–-`) to em-dash (`—`).
    pub smart_dashes: bool,
    /// Expand user-defined text replacements (e.g. macOS System Settings > Keyboard > Text
    /// Replacements such as `omw` -> `On my way!`) when a word boundary is typed.
    pub text_replacement: bool,
    /// Convert two consecutive non-repeat spaces typed quickly after a word or closing delimiter
    /// into `". "` (matching macOS "Add period with double-space").
    pub smart_period: bool,
}

const _: () = assert!(std::mem::size_of::<TextSubstitutions>() == 4);

impl TextSubstitutions {
    /// All automatic text substitutions disabled (the default).
    pub const NONE: Self = Self {
        smart_quotes: false,
        smart_dashes: false,
        text_replacement: false,
        smart_period: false,
    };

    /// All prose substitutions enabled (Smart Quotes, Smart Dashes, Text Replacement, and Smart
    /// Period).
    pub const PROSE: Self = Self {
        smart_quotes: true,
        smart_dashes: true,
        text_replacement: true,
        smart_period: true,
    };

    /// Alias for [`Self::PROSE`].
    pub const ALL: Self = Self::PROSE;

    /// Whether any substitution flag is enabled.
    #[inline]
    pub const fn any(self) -> bool {
        self.smart_quotes || self.smart_dashes || self.text_replacement || self.smart_period
    }

    /// Returns a copy with `smart_quotes` set to `on`.
    #[inline]
    pub const fn with_smart_quotes(mut self, on: bool) -> Self {
        self.smart_quotes = on;
        self
    }

    /// Returns a copy with `smart_dashes` set to `on`.
    #[inline]
    pub const fn with_smart_dashes(mut self, on: bool) -> Self {
        self.smart_dashes = on;
        self
    }

    /// Returns a copy with `text_replacement` set to `on`.
    #[inline]
    pub const fn with_text_replacement(mut self, on: bool) -> Self {
        self.text_replacement = on;
        self
    }

    /// Returns a copy with `smart_period` set to `on`.
    #[inline]
    pub const fn with_smart_period(mut self, on: bool) -> Self {
        self.smart_period = on;
        self
    }
}

/// One user-defined text replacement shortcut (`replace` -> `with`, e.g. `omw` -> `On my way!`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TextReplacement {
    pub replace: String,
    pub with: String,
}

impl TextReplacement {
    /// Creates a replacement mapping `replace` to `with`.
    pub fn new(replace: impl Into<String>, with: impl Into<String>) -> Self {
        Self {
            replace: replace.into(),
            with: with.into(),
        }
    }
}

impl From<(String, String)> for TextReplacement {
    fn from((replace, with): (String, String)) -> Self {
        Self { replace, with }
    }
}

impl From<(&str, &str)> for TextReplacement {
    fn from((replace, with): (&str, &str)) -> Self {
        Self::new(replace, with)
    }
}

/// Whether a quote inserted immediately after `before` should be an opening quote (`“` / `‘`)
/// rather than a closing quote or apostrophe (`”` / `’`).
pub(crate) fn is_opening_quote_context(before: &str) -> bool {
    match before.chars().next_back() {
        None => true,
        Some(c) => {
            c.is_whitespace()
                || matches!(
                    c,
                    '(' | '[' | '{' | '<' | '/' | '-' | '\u{2013}' | '\u{2014}' | '\u{201C}' | '\u{2018}'
                )
        }
    }
}

/// Checks whether a newly typed `-` at `insert_start..insert_start + 1` completes a Smart Dash
/// (`--` -> `–`, `–-` / `---` -> `—`), returning `(replace_start, replacement)`.
pub(crate) fn smart_dash_match(before: &str, insert_start: usize) -> Option<(usize, &'static str)> {
    if before.ends_with(EN_DASH) {
        Some((insert_start - EN_DASH.len(), EM_DASH))
    } else if before.ends_with("--") {
        Some((insert_start - 2, EM_DASH))
    } else if before.ends_with('-') {
        Some((insert_start - 1, EN_DASH))
    } else {
        None
    }
}

/// Whether `ch` (a base scalar after stripping trailing combining marks) can end a sentence and
/// trigger `". "` substitution. Excludes whitespace, sentence/clause punctuation, and the inline
/// pill sentinel `'\u{FFFC}'`.
#[inline]
fn is_period_preceding_char(ch: char) -> bool {
    ch.is_alphanumeric()
        || matches!(ch, '"' | '\'')
        || matches!(
            general_category(ch),
            GeneralCategory::ClosePunctuation | GeneralCategory::FinalPunctuation
        )
}

/// Whether a non-ASCII extended grapheme cluster is a pictographic emoji (excluding punctuation
/// pictographs such as `‼`/`⁉`), a regional-indicator flag, or a keycap sequence.
#[inline]
fn is_period_preceding_emoji(cluster: &str) -> bool {
    let is_keycap = cluster.contains('\u{20E3}')
        && matches!(cluster.as_bytes().first(), Some(b'0'..=b'9' | b'#' | b'*'));
    is_keycap
        || cluster.chars().any(|c| {
            (rune_text_types::is_pictographic(c)
                && general_category(c) != GeneralCategory::OtherPunctuation)
                || matches!(c, '\u{1F1E6}'..='\u{1F1FF}')
        })
}

#[inline]
fn has_period_preceding_char(text: &str, space_start: usize) -> bool {
    let bytes = text.as_bytes();
    // An ASCII `' '` byte guarantees `space_start` is a valid UTF-8 char boundary.
    if space_start == 0 || bytes.get(space_start) != Some(&b' ') {
        return false;
    }
    let prev = bytes[space_start - 1];
    if prev.is_ascii() {
        return prev.is_ascii_alphanumeric() || matches!(prev, b')' | b']' | b'}' | b'"' | b'\'');
    }
    let start = prev_char(text, space_start);
    let cluster = &text[start..space_start];
    if cluster
        .chars()
        .rev()
        .find(|&c| !general_category(c).is_mark())
        .is_some_and(is_period_preceding_char)
    {
        return true;
    }
    is_period_preceding_emoji(cluster)
}

/// Whether typing `c` terminates a word and triggers user text replacements.
pub(crate) fn is_replacement_boundary(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '.' | ',' | '!' | '?' | ';' | ':' | ')' | ']' | '}' | '"' | '\'' | '\u{201D}' | '\u{2019}'
        )
}

/// Whether `c` can immediately precede a replacement shortcut (`start-of-text`, whitespace, or
/// opening punctuation/quotes/dashes), preventing false expansions inside longer words.
fn is_replacement_prefix_boundary(c: Option<char>) -> bool {
    match c {
        None => true,
        Some(ch) => {
            ch.is_whitespace()
                || matches!(
                    ch,
                    '(' | '[' | '{' | '<' | '/' | '"' | '\'' | '\u{201C}' | '\u{2018}' | '\u{2013}' | '\u{2014}'
                )
        }
    }
}

/// Finds the longest matching replacement in `replacements` ending at the end of `before`.
/// Returns `(match_start_byte, replacement_text)`.
pub(crate) fn match_text_replacement<'a>(
    before: &str,
    replacements: &'a [TextReplacement],
) -> Option<(usize, &'a str)> {
    let mut best: Option<(usize, &'a str)> = None;
    let mut best_len = 0usize;
    for entry in replacements {
        let key = entry.replace.as_str();
        if key.is_empty() || key == entry.with.as_str() || key.len() <= best_len {
            continue;
        }
        if let Some(prefix) = before.strip_suffix(key)
            && is_replacement_prefix_boundary(prefix.chars().next_back())
        {
            best_len = key.len();
            best = Some((prefix.len(), entry.with.as_str()));
        }
    }
    best
}

impl TextEdit {
    /// Current automatic text-substitution flags (`TextSubstitutions::NONE` by default).
    #[inline]
    pub fn substitutions(&self) -> TextSubstitutions {
        self.substitutions
    }

    /// Sets automatic text-substitution flags on this model.
    #[inline]
    pub fn set_substitutions(&mut self, substitutions: TextSubstitutions) {
        self.substitutions = substitutions;
    }

    /// Builder form of [`Self::set_substitutions`].
    #[inline]
    pub fn with_substitutions(mut self, substitutions: TextSubstitutions) -> Self {
        self.substitutions = substitutions;
        self
    }

    /// Current user-defined text replacements installed on this model.
    #[inline]
    pub fn text_replacements(&self) -> &[TextReplacement] {
        self.text_replacements.as_deref().unwrap_or(&[])
    }

    /// Replaces this model's user-defined text replacement table.
    #[inline]
    pub fn set_text_replacements(&mut self, replacements: Option<Arc<[TextReplacement]>>) {
        self.text_replacements = replacements;
    }

    /// Builder form of [`Self::set_text_replacements`].
    pub fn with_text_replacements(
        mut self,
        replacements: impl IntoIterator<Item = TextReplacement>,
    ) -> Self {
        let list: Arc<[TextReplacement]> = replacements.into_iter().collect();
        self.text_replacements = (!list.is_empty()).then_some(list);
        self
    }

    /// Custom typographic quote pair used by Smart Quotes, if overridden.
    #[inline]
    pub fn quote_style(&self) -> Option<&QuoteStyle> {
        self.quote_style.as_deref()
    }

    /// Sets a custom typographic quote pair for Smart Quotes (`None` uses English `“`/`”`, `‘`/`’`).
    #[inline]
    pub fn set_quote_style(&mut self, style: Option<Arc<QuoteStyle>>) {
        self.quote_style = style;
    }

    /// Whether `a..b` (or byte `a` when `a == b`) overlaps a rich `Block::Code` line or an inline
    /// `Mark::Code` span, where automatic substitutions must never mutate text.
    fn range_intersects_code(&self, a: usize, b: usize) -> bool {
        let (a, b) = (a.min(b), a.max(b));
        if !self.blocks.is_empty() && self.blocks.contains(Block::Code) {
            let line_a = self.line_of_byte(a);
            let line_b = self.line_of_byte(b);
            if (line_a..=line_b).any(|line| self.blocks.get(line) == Block::Code) {
                return true;
            }
        }
        !self.marks.is_empty()
            && self.marks.iter().any(|m| {
                m.mark == Mark::Code
                    && if a == b {
                        m.start <= a && a <= m.end
                    } else {
                        m.start < b && a < m.end
                    }
            })
    }

    fn resolve_quote(&self, quote: char, opening: bool) -> String {
        match (&self.quote_style, quote) {
            (Some(style), '"') => style.double_quote(opening).to_owned(),
            (Some(style), '\'') => style.single_quote(opening).to_owned(),
            (None, '"') => if opening { "\u{201C}" } else { "\u{201D}" }.to_owned(),
            (None, '\'') => if opening { "\u{2018}" } else { "\u{2019}" }.to_owned(),
            _ => quote.to_string(),
        }
    }

    /// Runs applicable Smart Quotes, Smart Dashes, and Text Replacement right after a single
    /// typed character `typed` was inserted at `insert_start..insert_end`. Each substitution is
    /// recorded as a separate undoable `EditKind::Other` step so one Undo (`Cmd+Z`) restores the
    /// exact typed ASCII character without deleting it.
    pub(crate) fn try_substitute_after_typed(
        &mut self,
        typed: char,
        insert_start: usize,
        insert_end: usize,
    ) -> bool {
        if self.secure
            || !self.secondary.is_empty()
            || (!self.substitutions.any() && spelling_corrector().is_none())
            || insert_start > insert_end
            || insert_end > self.text.len()
            || !self.text.is_char_boundary(insert_start)
            || !self.text.is_char_boundary(insert_end)
            || self.range_intersects_code(insert_start, insert_start)
        {
            return false;
        }

        // 1. User text replacement on word boundary (e.g. `omw ` -> `On my way! `).
        let word_match = if self.substitutions.text_replacement && is_replacement_boundary(typed) {
            self.text_replacements.as_deref().and_then(|table| {
                let before = &self.text[..insert_start];
                match_text_replacement(before, table).map(|(start, with)| {
                    let clean = self.sanitize(with);
                    (start, clean.0.clone())
                })
            })
        } else {
            None
        };

        // 2. Smart Quotes (`"` / `'`). When a text replacement also matched immediately before a
        // closing quote (e.g. `omw"`), combine both into a single atomic substitution undo step.
        if self.substitutions.smart_quotes && matches!(typed, '"' | '\'') {
            if let Some((word_start, word_with)) = word_match
                && !word_with.is_empty()
            {
                let opening = is_opening_quote_context(&word_with);
                let curly = self.resolve_quote(typed, opening);
                let mut combined = String::with_capacity(word_with.len() + curly.len());
                combined.push_str(&word_with);
                combined.push_str(&curly);
                let caret_after = word_start + combined.len();
                return self.apply_substitution(word_start, insert_end, &combined, caret_after);
            }
            let opening = is_opening_quote_context(&self.text[..insert_start]);
            let curly = self.resolve_quote(typed, opening);
            let caret_after = insert_start + curly.len();
            return self.apply_substitution(insert_start, insert_end, &curly, caret_after);
        }

        // 3. Standalone user text replacement (keeping the boundary char and leaving caret after it).
        if let Some((word_start, word_with)) = word_match
            && !word_with.is_empty()
        {
            let boundary_len = insert_end - insert_start;
            let caret_after = word_start + word_with.len() + boundary_len;
            return self.apply_substitution(word_start, insert_start, &word_with, caret_after);
        }

        // 3b. Spelling correction of the word that just ended, when a corrector is installed
        // (`set_spelling_corrector`). An apostrophe does not end a word here (`don't`).
        if is_replacement_boundary(typed)
            && !matches!(typed, '\'' | '\u{2019}')
            && let Some((word_start, with)) = self.spelling_correction(insert_start)
        {
            let typed_word = self.text[word_start..insert_start].to_owned();
            let caret_after = word_start + with.len() + (insert_end - insert_start);
            if self.apply_substitution(word_start, insert_start, &with, caret_after) {
                self.note_spelling_correction(word_start, &with, typed_word);
                return true;
            }
        }

        // 4. Smart Dashes (`--` -> `–`, `–-` / `---` -> `—`).
        if self.substitutions.smart_dashes
            && typed == '-'
            && let Some((dash_start, dash)) = smart_dash_match(&self.text[..insert_start], insert_start)
        {
            let caret_after = dash_start + dash.len();
            return self.apply_substitution(dash_start, insert_end, dash, caret_after);
        }

        false
    }

    /// Whether a freshly typed single ASCII space at `space_start..space_start + 1` may arm
    /// automatic double-space period substitution ([`TextSubstitutions::smart_period`]).
    #[doc(hidden)]
    pub fn can_arm_double_space_period(&self, space_start: usize) -> bool {
        !self.secure
            && self.secondary.is_empty()
            && self.substitutions.smart_period
            && self.preedit().is_none()
            && self.anchor == self.focus
            && self.focus == space_start.saturating_add(1)
            && has_period_preceding_char(&self.text, space_start)
            && !self.range_intersects_code(space_start, space_start)
    }

    /// Replaces two consecutive ASCII spaces ending at `insert_end` (where the second space was
    /// just inserted at `insert_start..insert_end`) with `". "` as a standalone undoable step
    /// when [`TextSubstitutions::smart_period`] is enabled and the preceding character qualifies.
    #[doc(hidden)]
    pub fn try_substitute_double_space_period(
        &mut self,
        insert_start: usize,
        insert_end: usize,
    ) -> bool {
        if self.secure
            || !self.secondary.is_empty()
            || !self.substitutions.smart_period
            || self.preedit().is_some()
            || insert_start < 1
            || insert_end != insert_start.saturating_add(1)
            || self.anchor != insert_end
            || self.focus != insert_end
            || self.text.as_bytes().get(insert_start) != Some(&b' ')
        {
            return false;
        }
        let first_space = insert_start - 1;
        // Both `first_space` and `insert_start` hold ASCII `b' '`, so both are char boundaries.
        if !has_period_preceding_char(&self.text, first_space)
            || self.range_intersects_code(first_space, first_space)
            || self.range_intersects_code(first_space, insert_end)
        {
            return false;
        }
        self.apply_substitution(first_space, insert_end, ". ", insert_end)
    }

    /// Replaces `a..b` with `replacement` as a standalone undoable step (`EditKind::Other`) and
    /// places the caret at `caret_after`. Skips cleanly if the replacement would intersect a pill,
    /// code context, or display transform, or exceed an active `InputBudget`.
    fn apply_substitution(
        &mut self,
        a: usize,
        b: usize,
        replacement: &str,
        caret_after: usize,
    ) -> bool {
        if self.secure || a > b || b > self.text.len() || &self.text[a..b] == replacement {
            return false;
        }
        if let Some(budget) = self.active_budget(EditOrigin::User)
            && self.fit_with(budget, a, b, replacement) != replacement
        {
            return false;
        }
        self.sync_invariants();
        if self.range_intersects_pill(a, b)
            || self.range_intersects_code(a, b)
            || (self.has_display_transforms()
                && (self.concealed.iter().any(|r| r.start < b && a < r.end)
                    || self.replacements.iter().any(|(r, _)| r.start < b && a < r.end)))
        {
            return false;
        }
        let (pa, pb) = self.cover_pills(a, b);
        if (pa, pb) != (a, b) {
            return false;
        }
        self.break_history_group();
        let before = self.ranged(a, b, EditKind::Other);
        let inserted_marks = self.replacement_marks(a, b);
        self.apply_text_and_attr_replace((a, b), replacement, &inserted_marks, None, false);
        let clamped = caret_after.min(self.text.len());
        self.anchor = clamped;
        self.focus = clamped;
        self.record_ranged(before, replacement, EditKind::Other);
        true
    }
}

/// A spelling corrector for typed words (an autocorrect), installed for the process with
/// [`set_spelling_corrector`]: given a field's model id ([`TextEdit::model_id`]) and a word that
/// has just ended, the word to put in its place, or `None`. It is called on the thread that
/// handles the key, so it must answer at once and never wait.
pub type SpellingCorrector = Arc<dyn Fn(u64, &str) -> Option<String> + Send + Sync>;

static SPELLING_CORRECTOR: std::sync::RwLock<Option<SpellingCorrector>> = std::sync::RwLock::new(None);

/// The last correction, for Backspace right after it, and the words Backspace gave back, which are
/// not corrected again in the same place of the same field.
struct Corrections {
    last: Option<LastCorrection>,
    restored: Vec<(u64, usize, String)>,
}

struct LastCorrection {
    model: u64,
    start: usize,
    with: String,
    typed: String,
    caret: usize,
    revision: u64,
}

static CORRECTIONS: std::sync::Mutex<Corrections> =
    std::sync::Mutex::new(Corrections { last: None, restored: Vec::new() });

/// How many restored words are remembered (the oldest is forgotten first).
const MAX_RESTORED: usize = 64;

/// Installs the process's spelling corrector, or removes it with `None`. It is asked when a word
/// ends (a space, Return or closing punctuation typed right after it; not an apostrophe) in a
/// field that is not secure, has one caret and is not in code, and never inside an input method's
/// composition. The word is a run of letters that starts the text or follows a space or opening
/// punctuation. A correction is its own undo step; Backspace right after it (the caret where the
/// correction left it, the text unchanged since) gives back what was typed and keeps what ended
/// it, and that word is not corrected again in that place.
pub fn set_spelling_corrector(corrector: Option<SpellingCorrector>) {
    *SPELLING_CORRECTOR.write().unwrap_or_else(|e| e.into_inner()) = corrector;
}

pub(crate) fn spelling_corrector() -> Option<SpellingCorrector> {
    SPELLING_CORRECTOR.read().ok().and_then(|c| c.clone())
}

impl TextEdit {
    /// The start of the word ending at `end` and its correction, when a corrector is installed and
    /// gives one.
    fn spelling_correction(&self, end: usize) -> Option<(usize, String)> {
        if self.preedit().is_some() {
            return None;
        }
        let corrector = spelling_corrector()?;
        let before = &self.text[..end];
        let start = before.char_indices().rev().take_while(|&(_, c)| c.is_alphabetic()).last()?.0;
        // Part of a longer token (a contraction, a hyphenated or dotted name, an address, a number).
        if let Some(c) = before[..start].chars().next_back()
            && !(c.is_whitespace() || matches!(c, '(' | '[' | '{' | '"' | '\u{201C}' | '\u{2018}' | '\u{2013}' | '\u{2014}'))
        {
            return None;
        }
        let word = &before[start..];
        let model = self.model_id();
        let restored = CORRECTIONS
            .lock()
            .map(|c| {
                c.restored.iter().any(|(m, s, w)| *m == model && *s == start && w == word)
                    || c.last.as_ref().is_some_and(|l| l.model == model && l.start == start && l.typed == word)
            })
            .unwrap_or(true);
        if restored {
            return None;
        }
        let with = corrector(model, word)?;
        (!with.is_empty() && with != word).then_some((start, with))
    }

    fn note_spelling_correction(&self, start: usize, with: &str, typed: String) {
        let last = LastCorrection {
            model: self.model_id(),
            start,
            with: with.to_owned(),
            typed,
            caret: self.focus,
            revision: self.content_revision(),
        };
        if let Ok(mut c) = CORRECTIONS.lock() {
            c.last = Some(last);
        }
    }

    /// Backspace right after a correction: gives back the word as typed, keeping what ended it,
    /// as its own undo step. `false` when the last key was not a correction of this field, or the
    /// caret or the text moved since.
    pub(crate) fn restore_spelling_correction(&mut self) -> bool {
        // The lock is held only to take the last correction out and, below, to remember a word:
        // never across a call into a model, whose drop (another model's last copy) takes it too.
        let Some(last) = CORRECTIONS.lock().ok().and_then(|mut c| c.last.take()) else { return false };
        let end = last.start + last.with.len();
        // Undone since (Undo gave the typed word back): it is not corrected again there.
        if last.model == self.model_id()
            && self.text.get(last.start..end) != Some(last.with.as_str())
            && self.text.get(last.start..last.start + last.typed.len()) == Some(last.typed.as_str())
        {
            remember_restored(last.model, last.start, last.typed);
            return false;
        }
        if last.model != self.model_id()
            || last.revision != self.content_revision()
            || self.anchor != last.caret
            || self.focus != last.caret
            || self.secure
            || !self.secondary.is_empty()
            || end > last.caret
            || self.text.get(last.start..end) != Some(last.with.as_str())
        {
            return false;
        }
        let caret_after = last.start + last.typed.len() + (last.caret - end);
        if !self.apply_substitution(last.start, end, &last.typed, caret_after) {
            return false;
        }
        remember_restored(last.model, last.start, last.typed);
        true
    }
}

fn remember_restored(model: u64, start: usize, typed: String) {
    let Ok(mut c) = CORRECTIONS.lock() else { return };
    if c.restored.len() >= MAX_RESTORED {
        c.restored.remove(0);
    }
    c.restored.push((model, start, typed));
}

/// Forgets what was remembered about a model's corrections (its last one and the words given
/// back), when the model's last copy is dropped.
pub(crate) fn forget_spelling_corrections(model: u64) {
    if let Ok(mut c) = CORRECTIONS.lock() {
        if c.last.as_ref().is_some_and(|l| l.model == model) {
            c.last = None;
        }
        c.restored.retain(|(m, _, _)| *m != model);
    }
}

#[cfg(test)]
#[path = "substitutions_tests.rs"]
mod tests;