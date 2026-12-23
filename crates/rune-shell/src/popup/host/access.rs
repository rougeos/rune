//! What assistive clients see of a popup: a tree of its own beside its parent's, as an overlay on
//! a layer surface has.

use std::sync::Arc;

use super::PopupHost;
use crate::Waker;
use crate::a11y_host::Adapter;
use crate::runtime::RuntimeCore;
use crate::time::Instant;

/// One popup's side of the accessibility bus.
#[derive(Default)]
#[doc(hidden)] pub enum PopupAccess {
    /// Not offered yet: the popup is not on screen.
    #[default]
    Waiting,
    /// Assistive clients can find the popup. `focused` is what they were last told.
    Offered { adapter: Box<Adapter>, focused: bool },
    /// The popup closes, or there is no adapter to be had here.
    Closed,
}

impl PopupAccess {
    /// Takes in what assistive clients asked of the popup, and tells them whether it has the
    /// keyboard. Returns whether something was queued on `rt`, which needs a frame.
    fn hear(&mut self, rt: &mut RuntimeCore, focused: bool, wake: Option<&Waker>) -> bool {
        if matches!(self, Self::Waiting) {
            let Some(wake) = wake else { return false };
            *self = Adapter::windowless(Arc::clone(wake))
                .map_or(Self::Closed, |a| Self::Offered { adapter: Box::new(a), focused: false });
        }
        let Self::Offered { adapter, focused: told } = self else { return false };
        if *told != focused {
            adapter.focus(focused);
            *told = focused;
        }
        adapter.receive_core(rt, "popup")
    }

    /// Sends what the last frame changed.
    fn tell(&mut self, rt: &mut RuntimeCore) {
        if let Self::Offered { adapter, .. } = self {
            adapter.sync_core(rt);
        }
    }

    /// Takes the popup off the bus: what is asked of it from now on is answered as gone, and what
    /// was asked and not yet taken in is not run.
    #[doc(hidden)] pub fn close(&mut self) {
        *self = Self::Closed;
    }

    fn deadline(&self) -> Option<Instant> {
        match self {
            Self::Offered { adapter, .. } => adapter.sync_deadline(),
            Self::Waiting | Self::Closed => None,
        }
    }
}

impl PopupHost {
    /// Sets how an assistive client's request, which comes on a thread of its own, gets this host
    /// polled. Without it the bound window or overlay is woken, so call this after binding.
    pub fn set_accessibility_waker(&mut self, wake: impl Fn() + Send + Sync + 'static) {
        self.access_wake = Some(Arc::new(wake));
    }

    /// Before the frames of a poll, which then run what was asked for.
    #[doc(hidden)] pub fn hear_assistive_clients(&mut self) {
        let wake = self.access_wake.as_ref();
        for id in &self.order {
            let Some(entry) = self.entries.get_mut(id) else { continue };
            if !entry.state.is_mapped() {
                continue;
            }
            let focused = entry.state.holds_keyboard_focus();
            if let Some(content) = entry.content.as_deref_mut()
                && entry.access.hear(content.core_mut(), focused, wake)
            {
                content.mark_deferred_dirty();
            }
        }
    }

    /// After the frames of a poll.
    #[doc(hidden)] pub fn tell_assistive_clients(&mut self) {
        for entry in self.entries.values_mut() {
            if let Some(content) = entry.content.as_deref_mut() {
                entry.access.tell(content.core_mut());
            }
        }
    }

    /// Seconds until an update held back for assistive clients is due.
    #[doc(hidden)] pub fn next_access_delay(&self) -> Option<f64> {
        let due = self.entries.values().filter_map(|e| e.access.deadline()).min()?;
        Some(due.saturating_duration_since(crate::time::now()).as_secs_f64())
    }
}
