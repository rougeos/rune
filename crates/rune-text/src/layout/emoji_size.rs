//! How large an emoji is beside its text ([`set_emoji_by_text_size`]).

use std::sync::atomic::{AtomicBool, Ordering};

static BY_TEXT_SIZE: AtomicBool = AtomicBool::new(false);

/// Where an emoji's middle is, in ems of its text above the baseline.
const MIDDLE: f32 = 0.375;

/// Draws emoji larger than their text where the text is small, for the whole process, as macOS
/// does.
///
/// Off (the default), an emoji is drawn at its text's size: one em. On, it is 1.25 em up to 16
/// points, grows by half a point for each point of text above that, and is one em again from 24
/// points. Its advance grows with it, and its middle stays where it is at one em. The line's
/// height, its baseline, the caret, selections and decorations are those of the text, unchanged.
/// Emoji in monospace text keep one em, for their cells.
///
/// Paragraphs already shaped stay as they are, so call it before the first text lays out.
pub fn set_emoji_by_text_size(on: bool) {
    BY_TEXT_SIZE.store(on, Ordering::Relaxed);
}

/// Whether [`set_emoji_by_text_size`] is on.
pub fn emoji_by_text_size() -> bool {
    BY_TEXT_SIZE.load(Ordering::Relaxed)
}

/// An emoji's size in text of `size` points, in points.
fn in_text(size: f32) -> f32 {
    (1.25 * size).min(12.0 + 0.5 * size).max(size)
}

/// An emoji's size in text of `size` device px, of which `point` are a point, and how far down it
/// moves for its middle to stay, to the whole px. `point` is 0 where the rule does not apply.
#[inline]
pub(crate) fn emoji_in_text(size: f32, point: f32) -> (f32, f32) {
    if point <= 0.0 {
        return (size, 0.0);
    }
    let emoji = in_text(size / point) * point;
    (emoji, (MIDDLE * (emoji - size)).round())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_emoji_is_larger_than_small_text_and_one_em_from_24_points() {
        for (text, emoji) in [(12.0, 15.0), (14.0, 17.5), (16.0, 20.0), (17.0, 20.5), (20.0, 22.0), (24.0, 24.0), (28.0, 28.0)] {
            assert_eq!(in_text(text), emoji, "{text}");
        }
        assert_eq!(emoji_in_text(28.0, 2.0), (35.0, 3.0));
        assert_eq!(emoji_in_text(28.0, 0.0), (28.0, 0.0));
    }
}
