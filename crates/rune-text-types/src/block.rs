//! Paragraph-level block attributes for `\n`-delimited lines.

/// Maximum nesting level (`0..=MAX_LIST_LEVEL`) for [`Block::Bullet`], [`Block::Numbered`] and
/// [`Block::Task`].
pub const MAX_LIST_LEVEL: u8 = 3;

/// Maximum heading level (`1..=MAX_HEADING_LEVEL`) for [`Block::Heading`].
pub const MAX_HEADING_LEVEL: u8 = 6;

/// The size of each heading level, as a multiple of the text's (`RichStyle::heading_sizes`).
pub const HEADING_SIZES: [f32; MAX_HEADING_LEVEL as usize] = [1.5, 1.3, 1.15, 1.05, 1.0, 0.92];

/// Paragraph-level block attribute for a `\n`-delimited line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Block {
    #[default]
    Paragraph,
    /// Bullet list item (`•`, `◦`, `▪`) at nesting level `0..=MAX_LIST_LEVEL`.
    Bullet(u8),
    /// Numbered list item at nesting level `0..=MAX_LIST_LEVEL`: its number goes on from the item
    /// above it, or is 1.
    Numbered(u8),
    /// Numbered list item with a number of its own, which the [`Block::Numbered`] items under it
    /// go on from.
    NumberedFrom { level: u8, number: u32 },
    /// Task list item (a box, checked when `done`) at nesting level `0..=MAX_LIST_LEVEL`.
    Task { level: u8, done: bool },
    /// Indented quote paragraph with a vertical left bar.
    Quote,
    /// Monospace code block line with a background fill; inline marks do not apply.
    Code,
    /// Heading paragraph at level `1..=MAX_HEADING_LEVEL` (HTML `<h1>`–`<h6>`).
    Heading(u8),
    /// Non-editable horizontal rule divider line (HTML `<hr>`).
    Rule,
}

impl Block {
    pub fn is_list(self) -> bool {
        self.list_level().is_some()
    }

    /// Whether this is a list item that shows a number.
    pub fn is_numbered(self) -> bool {
        matches!(self, Block::Numbered(_) | Block::NumberedFrom { .. })
    }

    /// The number a numbered item shows, `above` being that of the item above it in its list, or 0.
    pub fn list_number(self, above: u32) -> u32 {
        match self {
            Block::NumberedFrom { number, .. } => number,
            _ => above.saturating_add(1),
        }
    }

    /// The block of a new line under this one: a number goes on.
    pub fn next_item(self) -> Self {
        match self {
            Block::NumberedFrom { level, .. } => Block::Numbered(level),
            other => other,
        }
    }

    pub fn list_level(self) -> Option<u8> {
        match self {
            Block::Bullet(l) | Block::Numbered(l) | Block::NumberedFrom { level: l, .. } | Block::Task { level: l, .. } => Some(l),
            _ => None,
        }
    }

    pub fn is_heading(self) -> bool {
        matches!(self, Block::Heading(_))
    }

    /// Heading level (`1..=MAX_HEADING_LEVEL`) when `self` is [`Block::Heading`].
    pub fn heading_level(self) -> Option<u8> {
        match self {
            Block::Heading(l) => Some(l.clamp(1, MAX_HEADING_LEVEL)),
            _ => None,
        }
    }

    pub fn is_rule(self) -> bool {
        matches!(self, Block::Rule)
    }

    pub fn with_level(self, level: u8) -> Self {
        let l = level.min(MAX_LIST_LEVEL);
        match self {
            Block::Bullet(_) => Block::Bullet(l),
            Block::Numbered(_) => Block::Numbered(l),
            Block::NumberedFrom { number, .. } => Block::NumberedFrom { level: l, number },
            Block::Task { done, .. } => Block::Task { level: l, done },
            other => other,
        }
    }

    /// Clamp list nesting levels (`0..=MAX_LIST_LEVEL`) and heading levels (`1..=MAX_HEADING_LEVEL`).
    pub fn normalize(self) -> Self {
        match self {
            Block::Bullet(l) => Block::Bullet(l.min(MAX_LIST_LEVEL)),
            Block::Numbered(l) => Block::Numbered(l.min(MAX_LIST_LEVEL)),
            Block::NumberedFrom { level, number } => Block::NumberedFrom { level: level.min(MAX_LIST_LEVEL), number },
            Block::Task { level, done } => Block::Task { level: level.min(MAX_LIST_LEVEL), done },
            Block::Heading(l) => Block::Heading(l.clamp(1, MAX_HEADING_LEVEL)),
            other => other,
        }
    }

    /// Whether `self` and `other` share the same block kind (ignoring list nesting level and
    /// whether a task is done, while distinct heading levels differ so toggling H2 on an H1 switches levels instead of clearing).
    pub fn same_kind(self, other: Block) -> bool {
        match (self, other) {
            (Block::Paragraph, Block::Paragraph)
            | (Block::Bullet(_), Block::Bullet(_))
            | (Block::Numbered(_) | Block::NumberedFrom { .. }, Block::Numbered(_) | Block::NumberedFrom { .. })
            | (Block::Task { .. }, Block::Task { .. })
            | (Block::Quote, Block::Quote)
            | (Block::Code, Block::Code)
            | (Block::Rule, Block::Rule) => true,
            (Block::Heading(a), Block::Heading(b)) => {
                a.clamp(1, MAX_HEADING_LEVEL) == b.clamp(1, MAX_HEADING_LEVEL)
            }
            _ => false,
        }
    }

    /// This block's kind as one bit, for `TextEdit::allow_blocks`.
    #[doc(hidden)]
    pub fn kind_bit(self) -> u16 {
        1 << match self {
            Block::Paragraph => 0,
            Block::Bullet(_) => 1,
            Block::Numbered(_) | Block::NumberedFrom { .. } => 2,
            Block::Quote => 3,
            Block::Code => 4,
            Block::Heading(l) => 5 + (l.clamp(1, MAX_HEADING_LEVEL) - 1),
            Block::Rule => 11,
            Block::Task { .. } => 12,
        }
    }

    /// Heading font size in points over a field's body `base_size`, from a table of the levels'
    /// (the default is [`HEADING_SIZES`]).
    #[doc(hidden)]
    pub fn heading_size(self, base_size: f32, sizes: &[f32; MAX_HEADING_LEVEL as usize]) -> Option<f32> {
        let level = self.heading_level()?.clamp(1, MAX_HEADING_LEVEL);
        Some((base_size * sizes[level as usize - 1]).round().max(1.0))
    }

    /// The box of a [`Block::Task`] whose text starts at `x` with this `baseline`: its left, top
    /// and side, in device px. As tall as the text of `font_size` points (`k` px each), its middle
    /// at the capitals', and at the outermost level its left where a paragraph's text starts.
    #[doc(hidden)]
    pub fn task_box(x: f32, baseline: f32, font_size: f32, k: f32) -> [f32; 3] {
        let side = font_size * k;
        [x - side * 1.43, baseline - side * 0.86, side]
    }

    /// Left indentation in points (before scale) for this block type.
    #[doc(hidden)]
    pub fn indent_pt(self, font_size: f32) -> f32 {
        let unit = (font_size * 1.45).round().max(18.0);
        match self {
            Block::Paragraph | Block::Heading(_) | Block::Rule => 0.0,
            Block::Bullet(l) | Block::Numbered(l) | Block::NumberedFrom { level: l, .. } | Block::Task { level: l, .. } => {
                unit * (l.min(MAX_LIST_LEVEL) as f32 + 1.0)
            }
            Block::Quote => (font_size * 1.1).round().max(14.0),
            Block::Code => (font_size * 0.75).round().max(10.0),
        }
    }

    /// Left indent and right padding in device px reserved during line breaking for this block.
    #[doc(hidden)]
    pub fn pad_px(self, font_size: f32, scale: f32) -> [f32; 2] {
        let indent = (self.indent_pt(font_size) * scale).round();
        let right = if self == Block::Code { indent } else { 0.0 };
        [indent, right]
    }

    /// Left indent and right padding in device px, applying [`CodeBlockLayout`] for [`Block::Code`].
    #[doc(hidden)]
    pub fn pad_px_with(self, font_size: f32, scale: f32, code: CodeBlockLayout, digits: u8) -> [f32; 2] {
        if self == Block::Code {
            let g = code.line_geometry(font_size, scale, digits);
            [g.text_x, g.right_pad]
        } else {
            self.pad_px(font_size, scale)
        }
    }
}

/// Layout spacing and gutter settings for [`Block::Code`] paragraphs (in logical points).
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CodeBlockLayout {
    /// Horizontal inner padding in points on the left of the code block (before any line-number
    /// gutter) and on the right of the code text. `None` uses [`Block::Code`]'s default indent.
    pub pad_x: Option<f32>,
    /// Vertical inner padding in points above the first line and below the last line of each
    /// contiguous [`Block::Code`] run (inside its background fill). `None` preserves the legacy
    /// zero-layout-shift behaviour (paint uses its 2 pt background overhang).
    pub pad_y: Option<f32>,
    /// Outer vertical margin in points above and below each contiguous [`Block::Code`] run
    /// (outside its background fill).
    pub margin_y: f32,
    /// Reserve a left gutter for 1-based line numbers inside [`Block::Code`] paragraphs.
    pub line_numbers: bool,
    /// Explicit digit count for the enclosing code run when laying out a single paragraph in
    /// isolation (`0` means infer from the `blocks` slice).
    pub digits_override: u8,
}

/// Resolved horizontal device-pixel geometry for one [`Block::Code`] line.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CodeLineGeometry {
    /// Left edge of code text (device px from layout origin `x`).
    pub text_x: f32,
    /// Trailing right padding (device px).
    pub right_pad: f32,
    /// Right alignment edge for line-number glyphs (device px from layout origin `x`), or `0.0`
    /// when line numbers are off.
    pub number_right_x: f32,
    /// X position of the 1 pt vertical gutter divider (device px from layout origin `x`), or
    /// `None` when line numbers are off.
    pub divider_x: Option<f32>,
}

/// Number of monospace digit columns reserved for a code block with `line_count` lines (minimum 2).
#[doc(hidden)]
pub fn code_digits_for_count(line_count: usize) -> u8 {
    let n = line_count.max(1);
    ((n.ilog10() as u8) + 1).max(2)
}

/// Digit column count for the contiguous [`Block::Code`] run containing paragraph `idx`.
#[doc(hidden)]
pub fn code_run_digits(blocks: &[Block], idx: usize) -> u8 {
    if blocks.get(idx).copied() != Some(Block::Code) {
        return code_digits_for_count(1);
    }
    let mut start = idx;
    while start > 0 && blocks[start - 1] == Block::Code {
        start -= 1;
    }
    let mut end = idx + 1;
    while end < blocks.len() && blocks[end] == Block::Code {
        end += 1;
    }
    code_digits_for_count(end - start)
}

impl CodeBlockLayout {
    pub const DEFAULT: Self = Self {
        pad_x: None,
        pad_y: None,
        margin_y: 0.0,
        line_numbers: false,
        digits_override: 0,
    };

    #[inline]
    pub const fn is_default(self) -> bool {
        self.pad_x.is_none() && self.pad_y.is_none() && self.margin_y == 0.0 && !self.line_numbers
    }

    /// Whether vertical layout offsets (inner top/bottom padding or outer margin) are non-zero.
    #[inline]
    pub const fn has_vertical_spacing(self) -> bool {
        let has_pad_y = match self.pad_y {
            Some(p) => p > 0.0,
            None => false,
        };
        has_pad_y || self.margin_y > 0.0
    }

    #[inline]
    pub const fn with_digits(mut self, digits: u8) -> Self {
        self.digits_override = digits;
        self
    }

    /// Inner vertical padding in device px reserved in layout (`0.0` when `pad_y` is `None`).
    pub fn layout_pad_y_px(self, scale: f32) -> f32 {
        match self.pad_y {
            Some(p) if p.is_finite() && p > 0.0 => (p * scale).round(),
            _ => 0.0,
        }
    }

    /// Outer vertical margin in device px reserved above and below a contiguous code run.
    pub fn margin_y_px(self, scale: f32) -> f32 {
        if self.margin_y.is_finite() && self.margin_y > 0.0 {
            (self.margin_y * scale).round()
        } else {
            0.0
        }
    }

    /// Vertical padding in device px applied when painting the code background rect: configured
    /// `pad_y`, or the legacy `2.0` pt overhang when `pad_y` is `None`.
    pub fn paint_pad_y_px(self, scale: f32, tk: f32) -> f32 {
        let pt = match self.pad_y {
            Some(p) if p.is_finite() && p >= 0.0 => p,
            Some(_) => 0.0,
            None => 2.0,
        };
        if tk == 1.0 { (pt * scale).round() } else { pt * scale * tk }
    }

    /// Horizontal device-pixel geometry for a [`Block::Code`] line in a run needing `digits`
    /// line-number columns. Shared by line breaking, caret/selection layout, and block painting.
    pub fn line_geometry(self, font_size: f32, scale: f32, digits: u8) -> CodeLineGeometry {
        let default_pad = Block::Code.indent_pt(font_size);
        let pad_x_pt = match self.pad_x {
            Some(p) if p.is_finite() && p >= 0.0 => p,
            Some(_) => 0.0,
            None => default_pad,
        };
        let pad_x_px = (pad_x_pt * scale).round();
        if !self.line_numbers {
            return CodeLineGeometry {
                text_x: pad_x_px,
                right_pad: pad_x_px,
                number_right_x: 0.0,
                divider_x: None,
            };
        }
        let d = digits.max(2) as f32;
        let num_w_pt = (d * font_size * 0.65).ceil();
        let gap_l_pt = (font_size * 0.5).round().max(6.0);
        let div_w_pt = 1.0;
        let gap_r_pt = (font_size * 0.65).round().max(8.0);
        let number_right_x = ((pad_x_pt + num_w_pt) * scale).round();
        let divider_x = ((pad_x_pt + num_w_pt + gap_l_pt) * scale).round();
        let text_x = ((pad_x_pt + num_w_pt + gap_l_pt + div_w_pt + gap_r_pt) * scale).round();
        CodeLineGeometry { text_x, right_pad: pad_x_px, number_right_x, divider_x: Some(divider_x) }
    }

    #[doc(hidden)]
    pub fn pad_x_bits(self) -> Option<u32> {
        self.pad_x.map(|v| if v == 0.0 { 0.0f32.to_bits() } else { v.to_bits() })
    }

    #[doc(hidden)]
    pub fn hash_bits(self, h: &mut impl std::hash::Hasher) {
        use std::hash::Hash;
        let pad_y_bits = self.pad_y.map(|v| if v == 0.0 { 0.0f32.to_bits() } else { v.to_bits() });
        let margin_bits = if self.margin_y == 0.0 { 0.0f32.to_bits() } else { self.margin_y.to_bits() };
        (self.pad_x_bits(), pad_y_bits, margin_bits, self.line_numbers, self.digits_override).hash(h);
    }
}
