//! Drawing a selection's highlight: the line boxes of the selected bytes, joined into one rect
//! per run of words flowed as separate texts.
use super::*;

/// Trims `rect`'s vertical extent against previously emitted selection/mark highlight rects
/// recorded in `sel_rects` with matching `fill` and `clip` that horizontally overlap `rect` and
/// lie on a different visual line. Prevents 1+ px double-blended seams from pixel rounding, chip
/// height expansion, or stacked `selection_group` texts while never falsely trimming against
/// unrelated UI rects and preserving multi-column gutters and same-line BiDi/chip joining.
pub(in crate::runtime::selection) fn clamp_vertical_overlap(
    out: &[Instance],
    sel_rects: &[usize],
    rect: &mut [f32; 4],
    fill: [f32; 4],
    clip: [f32; 4],
) {
    clamp_vertical_overlap_excluding(out, sel_rects, rect, fill, clip, None);
}

fn clamp_vertical_overlap_excluding(
    out: &[Instance],
    sel_rects: &[usize],
    rect: &mut [f32; 4],
    fill: [f32; 4],
    clip: [f32; 4],
    skip: Option<usize>,
) {
    for &idx in sel_rects.iter().rev() {
        if skip == Some(idx) {
            continue;
        }
        if rect[3] <= 0.0 {
            return;
        }
        let Some(i) = out.get(idx) else {
            continue;
        };
        if i.params[1] != crate::render::KIND_RECT
            || i.params[0] != 0.0
            || i.fill != fill
            || i.clip != clip
            || i.rect[3] <= 0.0
        {
            continue;
        }
        let (r_x0, r_y0, r_x1, r_y1, r_h) = (rect[0], rect[1], rect[0] + rect[2], rect[1] + rect[3], rect[3]);
        let (i_x0, i_y0, i_x1, i_y1, i_h) = (i.rect[0], i.rect[1], i.rect[0] + i.rect[2], i.rect[1] + i.rect[3], i.rect[3]);
        if !(i_x0 < r_x1 && i_x1 > r_x0) {
            continue;
        }
        if (r_y0 - i_y0).abs() < 0.5 * i_h.min(r_h) {
            continue;
        }
        if i_y0 < r_y0 && i_y1 > r_y0 {
            rect[1] = i_y1;
            rect[3] = (r_y1 - i_y1).max(0.0);
        } else if i_y0 > r_y0 && i_y0 < r_y1 {
            rect[3] = (i_y0 - r_y0).max(0.0);
        }
    }
}

/// Pushes the selection boxes of bytes `a..b` of `layout`, whose top-left draws at `origin`
/// (device px) `k` times its size. Text fields and selectable text both draw through here, so
/// their highlights match.
#[allow(clippy::too_many_arguments)]
pub(in crate::runtime) fn push_selection(
    out: &mut Vec<Instance>,
    sel_rects: &mut Vec<usize>,
    flow: TextFlow<'_>,
    a: usize,
    b: usize,
    origin: [f32; 2],
    k: f32,
    fill: [f32; 4],
    s: f32,
    clip: [f32; 4],
    fade: [f32; 4],
    join_from: usize,
) {
    if flow.is_multi_column() {
        // Multi-column line boxes share y bands across gutters; never bridge them with `extend_run`.
        push_field_selection(out, sel_rects, flow, a, b, origin, k, fill, s, clip, fade, None, None);
        return;
    }
    for (bb, _) in flow.range_boxes(a, b, true) {
        let mut rect = super::super::text_marks::pixel_rect(origin, bb, k);
        if !super::super::visibility::rect_in_clip(rect, clip) { continue; }
        clamp_vertical_overlap(out, sel_rects, &mut rect, fill, clip);
        if rect[3] <= 0.0 { continue; }
        let radius = 2.0 * s * k;
        extend_run(out, sel_rects, rect, fill, radius, clip, fade, 40.0 * s * k, join_from);
    }
}

/// A text field's selection: one layout, so no runs to join, and a field's own fill behind it
/// is the field, not a chip the highlight should stretch to. With `caret` (a caret style whose
/// [`selection_follows`](crate::CaretStyle::selection_follows) is set), each line's highlight
/// spans what the caret spans on that line, and from the second line on reaches up to the bottom
/// of the line above's, so lines join with no stripe. With `shape` (the left and right edges of
/// the field's text, device px; [`selection_one_shape`](crate::CaretStyle::selection_one_shape)),
/// a selection over several lines is one shape ([`one_shape`]).
#[allow(clippy::too_many_arguments)]
pub(in crate::runtime) fn push_field_selection(
    out: &mut Vec<Instance>,
    sel_rects: &mut Vec<usize>,
    layout: TextFlow<'_>,
    a: usize,
    b: usize,
    origin: [f32; 2],
    k: f32,
    fill: [f32; 4],
    s: f32,
    clip: [f32; 4],
    fade: [f32; 4],
    caret: Option<crate::CaretStyle>,
    shape: Option<[f32; 2]>,
) {
    // The line being drawn (its baseline) and its span, and the bottom of the line above.
    let mut line: Option<(f32, f32, f32)> = None;
    let mut above: Option<f32> = None;
    let mut rects: Vec<([f32; 4], usize, f32)> = Vec::new();
    for (bb, base, li) in layout.range_boxes_with_lines(a, b, true) {
        let mut rect = super::super::text_marks::pixel_rect(origin, bb, k);
        if let Some(st) = caret {
            let (top, h) = match line {
                Some((b0, top, bottom)) if b0 == base => (top, bottom - top),
                _ => {
                    if let Some((_, _, bottom)) = line { above = Some(bottom); }
                    let (y0, h) = crate::runtime::paint::helpers::caret_line_span(
                        origin[1], bb.y0 as f32, (bb.y1 - bb.y0) as f32, Some(base), k, s, Some(st),
                    );
                    // Joined to the line above: no stripe between two selected lines.
                    let top = above.map_or(y0, |b| b.min(y0));
                    line = Some((base, top, y0 + h));
                    (top, y0 + h - top)
                }
            };
            rect[1] = top;
            rect[3] = h;
        }
        rects.push((rect, li, 0.5 * (bb.y0 + bb.y1) as f32));
    }
    let radius = 2.0 * s * k;
    let corners = match shape {
        Some(edges) if !layout.is_multi_column() => one_shape(layout, &mut rects, b, edges, radius),
        _ => Vec::new(),
    };
    for (n, &(mut rect, _, _)) in rects.iter().enumerate() {
        if !super::super::visibility::rect_in_clip(rect, clip) { continue; }
        clamp_vertical_overlap(out, sel_rects, &mut rect, fill, clip);
        if rect[3] <= 0.0 { continue; }
        let idx = out.len();
        let mut inst = rect_inst(rect, fill, radius, clip, fade);
        if let Some(&r) = corners.get(n) { inst.radii = r; }
        out.push(inst);
        sel_rects.push(idx);
    }
}

/// A field's selection over several lines as one shape, as AppKit draws it in a text view: every
/// line the selection runs past the end of is highlighted to the text's edge on the side the
/// line ends (the right for a left-to-right paragraph, the left for a right-to-left one), every
/// line after the first from the edge it starts on, so a line in the middle spans the whole width
/// and a blank one too; the last line stops at its last selected character, unless its line
/// break is selected. Only the shape's outer corners are rounded: a box's top corners when no
/// box on the line above meets it, its bottom ones when none on the line below does, so a
/// selection within one line keeps its four and the joins between lines are square.
/// `rects` are `(rect, visual line, the layout row of its middle)` in line order; returns each
/// one's corner radii, `[tl, tr, br, bl]`.
fn one_shape(
    layout: TextFlow<'_>,
    rects: &mut Vec<([f32; 4], usize, f32)>,
    b: usize,
    edges: [f32; 2],
    radius: f32,
) -> Vec<[f32; 4]> {
    let (Some(first), Some(last)) = (rects.iter().map(|r| r.1).min(), rects.iter().map(|r| r.1).max()) else {
        return Vec::new();
    };
    let [left, right] = edges.map(f32::round);
    let mut lines: Vec<([f32; 4], usize, f32)> = Vec::with_capacity(rects.len());
    let mut at = 0;
    while at < rects.len() {
        let li = rects[at].1;
        let end = at + rects[at..].iter().take_while(|r| r.1 == li).count();
        let (rtl, breaks) = paragraph_at(layout, rects[at].2, b);
        let (to_end, from_start) = (li != last || breaks, li != first);
        let line = &mut rects[at..end];
        if to_end && from_start {
            // All of it: one box from edge to edge, as tall as the line's boxes.
            let top = line.iter().map(|r| r.0[1]).fold(f32::INFINITY, f32::min);
            let bottom = line.iter().map(|r| r.0[1] + r.0[3]).fold(f32::NEG_INFINITY, f32::max);
            let x0 = line.iter().map(|r| r.0[0]).fold(left, f32::min);
            let x1 = line.iter().map(|r| r.0[0] + r.0[2]).fold(right, f32::max);
            lines.push(([x0, top, x1 - x0, bottom - top], li, line[0].2));
        } else {
            // The box at the side the line ends (or starts) on reaches the edge there.
            let leftmost = (0..line.len()).min_by(|&i, &j| line[i].0[0].total_cmp(&line[j].0[0]));
            let rightmost = (0..line.len()).max_by(|&i, &j| (line[i].0[0] + line[i].0[2]).total_cmp(&(line[j].0[0] + line[j].0[2])));
            let (to_left, to_right) = if rtl { (to_end, from_start) } else { (from_start, to_end) };
            if let (true, Some(i)) = (to_left, leftmost) {
                let r = &mut line[i].0;
                let x0 = r[0].min(left);
                (r[2], r[0]) = (r[0] + r[2] - x0, x0);
            }
            if let (true, Some(i)) = (to_right, rightmost) {
                let r = &mut line[i].0;
                r[2] = (r[0] + r[2]).max(right) - r[0];
            }
            lines.extend_from_slice(line);
        }
        at = end;
    }
    *rects = lines;
    let meets = |r: &[f32; 4], li: usize| {
        rects.iter().any(|o| o.1 == li && o.0[0] < r[0] + r[2] && r[0] < o.0[0] + o.0[2])
    };
    rects
        .iter()
        .map(|(r, li, _)| {
            let top = if *li > first && meets(r, li - 1) { 0.0 } else { radius };
            let bottom = if *li < last && meets(r, li + 1) { 0.0 } else { radius };
            [top, top, bottom, bottom]
        })
        .collect()
}

/// Whether the paragraph holding layout row `y` reads right to left, and whether a selection
/// ending at byte `b` takes its line break.
fn paragraph_at(layout: TextFlow<'_>, y: f32, b: usize) -> (bool, bool) {
    match layout {
        TextFlow::Paragraphs(pl) => {
            let count = pl.paragraphs.len();
            layout
                .pieces_in(y, y)
                .find(|p| p.y <= y && y < p.y + p.height)
                .map_or((false, false), |p| (p.flow == crate::el::Flow::Rtl, p.index + 1 < count && p.end < b))
        }
        TextFlow::Single(_) | TextFlow::Columns(_) => (layout.flow() == crate::el::Flow::Rtl, false),
        TextFlow::Custom(_) => (false, false),
    }
}

/// Words flowed as separate texts each draw their own highlight. One that starts where a recent
/// one on the same line ended (or after the little gap a chip's icon and padding leave) joins
/// it, so a run reads as one rect with no seams, as tall as the line's tallest text. When
/// something filled was drawn in between (a chip's background), a rect of its own is drawn on
/// top, reaching back to where the last one ended.
#[allow(clippy::too_many_arguments)]
fn extend_run(
    out: &mut Vec<Instance>,
    sel_rects: &mut Vec<usize>,
    mut rect: [f32; 4],
    fill: [f32; 4],
    radius: f32,
    clip: [f32; 4],
    fade: [f32; 4],
    reach: f32,
    join_from: usize,
) {
    let from = out.len().saturating_sub(256).max(join_from);
    let found = sel_rects
        .iter()
        .rev()
        .copied()
        .take_while(|&idx| idx >= join_from)
        .find(|&idx| {
            let Some(i) = out.get(idx) else { return false; };
            let gap = rect[0] - (i.rect[0] + i.rect[2]);
            let overlap = (i.rect[1] + i.rect[3]).min(rect[1] + rect[3]) - i.rect[1].max(rect[1]);
            i.fill == fill
                && i.clip == clip
                && i.radii == [radius; 4]
                && i.params[1] == crate::render::KIND_RECT
                && (-1.0..=reach).contains(&gap)
                && overlap > 0.6 * i.rect[3].min(rect[3])
        });
    let Some(at) = found else {
        // First on its line, inside a chip's background: start the highlight at the chip's edge.
        let chip = out[from..]
            .iter()
            .rfind(|i| {
                let overlap = (i.rect[1] + i.rect[3]).min(rect[1] + rect[3]) - i.rect[1].max(rect[1]);
                i.params[1] == crate::render::KIND_RECT
                    && i.fill != fill
                    && i.fill[3] > 0.0
                    && i.rect[0] >= rect[0] - reach
                    && i.rect[0] < rect[0]
                    && i.rect[0] + i.rect[2] > rect[0]
                    && i.rect[3] <= 1.8 * rect[3]
                    && overlap > 0.6 * rect[3]
            })
            .map(|i| i.rect);
        if let Some(c) = chip {
            let (top, bottom) = (c[1].min(rect[1]), (c[1] + c[3]).max(rect[1] + rect[3]));
            rect = [c[0], top, rect[0] + rect[2] - c[0], bottom - top];
            clamp_vertical_overlap(out, sel_rects, &mut rect, fill, clip);
            if rect[3] <= 0.0 {
                return;
            }
        }
        let idx = out.len();
        out.push(rect_inst(rect, fill, radius, clip, fade));
        sel_rects.push(idx);
        return;
    };
    let covered = out[at + 1..]
        .iter()
        .any(|i| i.params[1] == crate::render::KIND_RECT && i.fill != fill && i.fill[3] > 0.0);
    let prev_rect = out[at].rect;
    let (top, bottom) = (
        prev_rect[1].min(rect[1]),
        (prev_rect[1] + prev_rect[3]).max(rect[1] + rect[3]),
    );
    if covered {
        let left = (prev_rect[0] + prev_rect[2]).min(rect[0]);
        rect = [left, top, rect[0] + rect[2] - left, bottom - top];
        clamp_vertical_overlap(out, sel_rects, &mut rect, fill, clip);
        if rect[3] <= 0.0 {
            return;
        }
        let idx = out.len();
        out.push(rect_inst(rect, fill, radius, clip, fade));
        sel_rects.push(idx);
        return;
    }
    let mut merged = [
        prev_rect[0],
        top,
        prev_rect[0].max(rect[0] + rect[2]) - prev_rect[0],
        bottom - top,
    ];
    clamp_vertical_overlap_excluding(out, sel_rects, &mut merged, fill, clip, Some(at));
    if merged[3] > 0.0 {
        out[at].rect = merged;
    }
}
