//! What leaves stays where it was drawn when the elements it is in are laid out somewhere else: a
//! row as wide as its content and centered shrinks as it loses a child, and starts further along.

use super::*;
use rune_motion::Vec2;

/// Notes how far node `i` starts from where it was drawn on each axis it takes a new size on at
/// once, up to the size it lost: what being centered or at the end again accounts for. The rest is a
/// push from the elements around it, which carries what leaves it (a card under a line that grew),
/// as does a curve of its own. In a growing or virtual row (`row_like`) the row's stack owns the
/// vertical places.
#[doc(hidden)] pub fn note_jump(
    scene: &Scene, jumped: &mut Vec<(usize, Vec2)>, (i, id): (usize, NodeId), to: MRect, anim: &LayoutAnim, reduced_motion: bool,
    row_like: bool,
) {
    let Some(drawn) = scene.get(id, prop::FRAME) else { return };
    // Already on its way there: a commit with nothing new for it leaves its curve alone.
    if scene.in_flight_to(id, prop::FRAME, to) {
        return;
    }
    let at_once = |a: Anim| reduced_motion || (anim.lead.is_none() && a.is_instant());
    let own = |moved: f32, lost: f32| moved.max(lost.min(0.0)).min(lost.max(0.0));
    let by = Vec2::new(
        if at_once(anim.x) { own(to.x - drawn.x, drawn.w - to.w) } else { 0.0 },
        if at_once(anim.y) && !row_like { own(to.y - drawn.y, drawn.h - to.h) } else { 0.0 },
    );
    if by.x != 0.0 || by.y != 0.0 {
        jumped.push((i, by));
    }
}

/// Moves `old`, which is leaving, back by what the elements around it jumped in this commit.
#[cold] #[inline(never)]
pub(super) fn hold_in_place_cold(
    scene: &mut Scene, nodes: &[Node], jumped: &[(usize, Vec2)], old: &Node, old_box: &mut rune_layout::BoxLayout,
) {
    let mut by = Vec2::ZERO;
    let mut at = old.parent();
    while let Some(i) = at {
        if let Ok(k) = jumped.binary_search_by_key(&i, |j| j.0) {
            by.x -= jumped[k].1.x;
            by.y -= jumped[k].1.y;
        }
        // An overlay is drawn at its anchor, wherever the elements it was written in are.
        if nodes[i].above.is_some() {
            break;
        }
        at = nodes[i].parent();
    }
    scene.shift_frame(old.id, by);
    old_box.x += by.x;
    old_box.y += by.y;
}
