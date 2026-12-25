//! Opening a popup at the size its content takes, laid out in the popup's own runtime before the
//! popup is asked for, so that a caller need not lay the content out elsewhere first (a frame
//! spent on a measuring copy) to learn the size to ask for.

use super::super::actions::ContentSource;
use super::super::types::{PopupId, PopupOutcome, PopupSpec};
use super::PopupHost;
use super::content::PopupContent;
use crate::{El, col, el};

/// The key of the element that wraps the content while it is measured.
const FIT_KEY: &str = "rune-popup-fit";

impl PopupHost {
    /// Opens a popup at the size `content` takes within `max` (logical points, the shadow's
    /// margin left out), in place of `spec`'s placement size. The content is laid out first in
    /// the runtime the popup then keeps, and stays its content until [`Self::set_content`]
    /// replaces it. Returns the outcome and the size asked for. A later change of the content's
    /// size is the caller's [`Self::reposition`].
    pub fn open_fitted(&mut self, spec: &PopupSpec, max: (f32, f32), content: El) -> (PopupOutcome, (f32, f32)) {
        // Measured at the scale it opens at.
        self.follow_overlay_scale();
        // `open` gives the next id; the content's actions are sent for it.
        let id = PopupId::from_raw(self.next_popup_id);
        let sender = self.ensure_action_queue().sender(id);
        let max = (max.0.max(1.0), max.1.max(1.0));
        let bleed = spec.get_shadow_insets().max(0.0);
        let mut runtime = PopupContent::new_context(
            sender,
            (max.0 + 2.0 * bleed, max.1 + 2.0 * bleed),
            self.scale_factor,
            self.system_dark,
            self.srgb_blend,
        );
        runtime.apply_settings(self.settings);
        // At its own size: the column does not stretch it across, nor down.
        let fit = col().w_full().h_full().items_start().child(el().key(FIT_KEY).w_fit().child(content.clone()));
        let _ = runtime.set_context_source(ContentSource::Static(fit));
        let size = runtime
            .layout_now(FIT_KEY)
            .map_or(spec.placement().size(), |r| (r[2].clamp(1.0, max.0), r[3].clamp(1.0, max.1)));
        let outcome = self.open(&spec.clone().with_size(size));
        if let PopupOutcome::Native(handle) = &outcome
            && handle.id() == id
        {
            let _ = runtime.set_context_source(ContentSource::Static(content));
            if let Some(entry) = self.entries.get_mut(&id) {
                entry.content = Some(Box::new(runtime));
                entry.frame_wait.on_new_work();
            }
            self.reset_frame_retry();
        }
        (outcome, size)
    }
}
