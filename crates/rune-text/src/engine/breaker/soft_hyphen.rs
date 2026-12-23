//! Soft hyphens (`U+00AD`): a line may end at one if its hyphen has room too, and draws it then.

#![forbid(unsafe_code)]

use std::sync::Arc;

use super::super::shaped::ShapedParagraph;
use super::BreakerCursor;
use super::align::slice_advance;

/// Records the soft-wrap opportunity at `cur`. One after a soft hyphen counts when the hyphen fits
/// in `avail`. Without that room it is a place to cut the word like any other (`overflow_wrap`),
/// or, when the line has no opportunity before it, the one that runs over the least.
#[inline]
pub(super) fn record_soft_break(
    shaped: &ShapedParagraph,
    cur: &BreakerCursor,
    avail: f32,
    overflow_wrap: bool,
    soft_break: &mut Option<BreakerCursor>,
    emerg_break: &mut Option<BreakerCursor>,
) {
    let fits = shaped
        .hyphen_before(cur.cluster_idx as usize)
        .is_none_or(|h| cur.x + h.advance <= avail);
    if fits || (!overflow_wrap && soft_break.is_none()) {
        *soft_break = Some(*cur);
    } else if overflow_wrap {
        *emerg_break = Some(*cur);
    }
}

/// `shaped` with the hyphens at the `taken` clusters (ascending) as those clusters' own glyphs and
/// widths, so that painting, bounds and the caret read them as they read any other. The text, its
/// clusters and their bytes are the same. The copy keeps `shaped` for the next line breaking.
pub(super) fn drawn(shaped: &Arc<ShapedParagraph>, taken: &[u32]) -> Arc<ShapedParagraph> {
    let mut copy = ShapedParagraph::clone(shaped);
    for &cluster in taken {
        if let Some(hyphen) = shaped.hyphen_before(cluster as usize + 1) {
            let c = &mut copy.clusters[cluster as usize];
            *c = c.with_hyphen(hyphen);
        }
    }
    for ri in 0..copy.runs.len() {
        let (start, end) = (copy.runs[ri].cluster_start, copy.runs[ri].cluster_end);
        let first = taken.partition_point(|&c| c < start);
        if taken.get(first).is_some_and(|&c| c < end) {
            copy.runs[ri].advance = slice_advance(&copy, start as usize, end as usize);
        }
    }
    if let Some(rare) = copy.rare.as_deref_mut() {
        rare.unhyphenated = Some(Arc::clone(shaped));
    }
    Arc::new(copy)
}
