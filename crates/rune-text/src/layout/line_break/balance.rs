//! `text-wrap-style: balance` for [`super`]: a paragraph's lines at about equal length.
//!
//! The lines are the greedy ones of the narrowest width that takes no more of them, as in
//! Chromium. That width depends on the text and its number of lines alone, not on the box's width,
//! so the lines stand still while the box is resized.

use std::sync::Arc;

use crate::engine::{BreakReason, BrokenParagraph, EngineScratch, ShapedParagraph};

use super::{BreakSpec, CapsMap};

/// The most lines a text is balanced in, as in Chromium: a longer one is read line by line, where
/// even lines are worth less than what each more costs at every width tried.
pub(super) const MAX_LINES: usize = 6;
/// The finest difference between two widths, in device px (`LayoutUnit`'s).
const STEP: f32 = 1.0 / 64.0;
/// Once the narrowest width is known to this many device px, the next one tried is just below it:
/// words are wider than this, so that it seldom fits.
const NEAR: f32 = 4.0;

#[derive(Clone, Copy, Default)]
struct Lines {
    count: usize,
    widest: f32,
}

/// The lines of each paragraph of `layout`, its first [`MAX_LINES`] paragraphs.
fn lines(layout: &BrokenParagraph) -> [Lines; MAX_LINES] {
    let mut out = [Lines::default(); MAX_LINES];
    let mut para = 0;
    for line in layout.lines() {
        let Some(p) = out.get_mut(para) else { break };
        p.count += 1;
        let m = line.metrics();
        p.widest = p.widest.max(match line.break_reason() {
            // A word broken inside to fit: no width does that for even lines.
            BreakReason::Emergency => f32::INFINITY,
            _ => m.indent + m.advance - m.hanging_advance,
        });
        para += usize::from(line.break_reason() == BreakReason::Explicit);
    }
    out
}

impl BreakSpec<'_> {
    /// Breaks `target`, which holds the greedy lines of `shaped`, again with balanced ones.
    pub(super) fn balance(&self, scratch: &mut EngineScratch, target: &mut BrokenParagraph, shaped: &Arc<ShapedParagraph>) {
        let Some(max_width) = self.max_width else { return };
        if !(2..=MAX_LINES).contains(&target.len()) {
            return;
        }
        let greedy = lines(target);
        // Nothing to even out, or a word broken inside or wider than the box.
        if greedy.iter().all(|p| p.count < 2) || greedy.iter().any(|p| p.widest > max_width + STEP) {
            return;
        }
        // For each paragraph, the widest width found to take more lines, and the longest line at
        // the narrowest one found not to.
        let mut low = [0.0f32; MAX_LINES];
        let mut high = greedy.map(|p| p.widest);
        loop {
            let mut rooms = [0.0; MAX_LINES];
            let mut found = true;
            for i in (0..MAX_LINES).filter(|&i| greedy[i].count > 1) {
                let left = high[i] - low[i];
                found &= left <= STEP;
                rooms[i] = if left <= STEP {
                    high[i] + STEP
                } else if left <= NEAR {
                    high[i] - STEP
                } else {
                    low[i] + left / 2.0
                };
            }
            let caps = CapsMap { rooms, ..CapsMap::default() };
            self.break_with_blocks(scratch, target, Arc::clone(shaped), caps, 0.0, &[]);
            if found {
                return;
            }
            let tried = lines(target);
            for i in 0..MAX_LINES {
                if greedy[i].count < 2 || high[i] - low[i] <= STEP {
                    continue;
                }
                if tried[i].count <= greedy[i].count && tried[i].widest < rooms[i] + STEP {
                    high[i] = tried[i].widest;
                } else {
                    low[i] = rooms[i];
                }
            }
        }
    }
}
