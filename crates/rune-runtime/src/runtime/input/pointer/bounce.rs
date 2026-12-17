//! The viewport a precise trackpad pan stretches although its content fits
//! (`El::always_bounce_x`, `El::always_bounce_y`; a touch drag takes it through
//! `drag_scroll_at_axis`).

use super::*;

impl RuntimeCore {
    /// The innermost scroll viewport on `horizontal` at (x, y), walking up from where the chain
    /// starts, when its content fits on that axis and it bounces anyway: a drag that starts over
    /// it stretches it, as UIKit's inner scroll view takes the pan, rather than going to an
    /// enclosing viewport. `None` when the first viewport on the axis has room to scroll (the
    /// usual pick then decides), when none bounces, or when the chain stops before one.
    #[doc(hidden)] pub fn bounce_only_at(
        &self,
        x: f32,
        y: f32,
        horizontal: bool,
        start: crate::runtime::gesture_dispatch::WheelStart,
    ) -> Option<NodeId> {
        let mut at = match start {
            crate::runtime::gesture_dispatch::WheelStart::At(s) => s,
            crate::runtime::gesture_dispatch::WheelStart::Unknown => self.chain_start(x, y),
        };
        while let Some(i) = at {
            if self.is_scroll_viewport(i, horizontal) {
                let n = self.tree.node(i);
                let st = self.scroll.scrolls.get(&n.id)?;
                if (if horizontal { st.x.max } else { st.max }) > 0.0 {
                    return None;
                }
                if n.scroll_edges.always_bounce(horizontal) {
                    return Some(n.id);
                }
                if self.node_overscroll(i, horizontal).stops_chaining() {
                    return None;
                }
            }
            at = self.tree.node(i).parent();
        }
        None
    }
}
