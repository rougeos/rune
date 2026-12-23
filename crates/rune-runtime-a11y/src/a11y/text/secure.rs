//! What a reader is told of a password field: one dot for each of its characters, as it hears
//! them on other systems, so that it knows a key was taken and how many the field holds.
//!
//! The dots are made from the number of characters alone. No function here hands a field's text
//! on, so no letter of it reaches the tree, whether the field is hidden or revealed.

use rune_a11y::{Node as AkNode, NodeId as AkId, TextPosition, TextSelection};
use rune_core::fx::FxHasher;
use std::hash::{Hash, Hasher};

use super::line_cache::layout_break_sig;
use super::{LocalLines, for_each_run, node_text_origin_with, runs};
use crate::a11y::tree::{LINK_BASE, Walk, line_id, round};
use crate::runtime::Node;
use crate::runtime::semantic::SemanticView;

const DOT: char = '•';

/// How many dots a password field tells, and how many stand before its selection's two ends:
/// one a character. A hidden field of several lines draws a mask of one length, so as not to
/// show its number, and tells that mask. `None` for anything but a password field.
fn dots(n: &Node) -> Option<[usize; 3]> {
    if !n.is_secure() {
        return None;
    }
    let edit = &n.input.as_deref()?.edit;
    let before = |byte: usize| {
        if edit.is_hidden_multiline() {
            edit.display_index(byte) / DOT.len_utf8()
        } else {
            edit.text[..edit.text.floor_char_boundary(byte)].chars().count()
        }
    };
    Some([before(edit.text.len()), before(edit.anchor), before(edit.focus)])
}

/// Whether node `i` tells dots.
pub(crate) fn tells_dots(n: &Node) -> bool {
    n.is_secure() && n.input.is_some()
}

/// Where the dots stand: as they are drawn, or, while the field draws something else (its
/// letters, when revealed), anywhere in its box.
fn lines(view: SemanticView<'_>, i: usize, dots: &str) -> Vec<runs::Line> {
    let n = view.node(i);
    let drawn = || {
        let spec = n.text_spec()?;
        if !n.input.as_deref()?.edit.is_masked() || n.elided.is_some() || spec.positioned().is_some() {
            return None;
        }
        let layout = n.text_layout()?.view();
        if runs::layout_end_byte(layout, dots) != Some(dots.len()) {
            return None;
        }
        let (origin, px) = node_text_origin_with(view, i, spec, layout, true);
        let lines = runs::lines(layout, dots, &[], px, origin);
        (!lines.is_empty() && lines.iter().map(|l| l.range.len()).sum::<usize>() == dots.len()).then_some(lines)
    };
    let lines = drawn().unwrap_or_else(|| {
        let r = view.drawn_at(i);
        let count = dots.len() / DOT.len_utf8();
        vec![runs::Line {
            range: 0..dots.len(),
            text: None,
            raw_offsets: None,
            rect: [0.0, 0.0, r[2], r[3]],
            lengths: vec![DOT.len_utf8() as u8; count],
            positions: vec![0.0; count],
            widths: vec![r[2]; count],
            word_starts: if count == 0 { Vec::new() } else { vec![0] },
            rtl: false,
            continues_line: false,
            spelling_error: false,
            highlighted: false,
            lang: None,
        }]
    });
    runs::chunk_lines(dots, lines)
}

/// Adds a password field's dots, and its caret or selection among them, to its node: the last
/// of `out`.
pub(super) fn push_dots(view: SemanticView<'_>, i: usize, w: &Walk, out: &mut Vec<(AkId, AkNode)>) {
    let n = view.node(i);
    let Some([count, anchor, focus]) = dots(n) else { return };
    let text = DOT.to_string().repeat(count);
    let lines = lines(view, i, &text);
    if lines.len() > LINK_BASE as usize - 2 {
        return;
    }
    let me = out.len() - 1;
    let at = |dot: usize| {
        runs::position(&lines, dot * DOT.len_utf8())
            .map(|(k, c)| TextPosition { node: line_id(n.id, k), character_index: c })
    };
    if let (Some(anchor), Some(focus)) = (at(anchor), at(focus)) {
        out[me].1.set_text_selection(TextSelection { anchor, focus });
    }
    let r = view.drawn_at(i);
    let base = [round(f64::from(r[0]) + w.shift[0]), round(f64::from(r[1]) + w.shift[1])];
    for_each_run(LocalLines::Owned(lines), &text, n.id, base, w, |_, _, _, id, run, _| {
        out[me].1.push_child(id);
        out.push((id, run));
    });
}

/// Fingerprint of all that [`push_dots`] reads: the number of characters and where they draw,
/// never what they are. `0` for anything but a password field.
pub(super) fn dots_print(view: SemanticView<'_>, i: usize, w: &Walk) -> u64 {
    let n = view.node(i);
    let Some(dots) = dots(n) else { return 0 };
    let mut h = FxHasher::default();
    let d = view.drawn_at(i);
    (
        3u8,
        dots,
        n.input.as_deref().is_some_and(|inp| inp.edit.is_masked()),
        [round(f64::from(d[0]) + w.shift[0]), round(f64::from(d[1]) + w.shift[1])].map(f64::to_bits),
        [d[2].to_bits(), d[3].to_bits()],
        view.scale().to_bits(),
        view.drawn_scale().get(i).copied().unwrap_or(1.0).to_bits(),
        view.node_inset(n).map(f32::to_bits),
        view.input_scroll(&n.path).map(f32::to_bits),
        n.text_layout().map(layout_break_sig),
    )
        .hash(&mut h);
    w.hash_clip(&mut h);
    h.finish().max(1)
}
