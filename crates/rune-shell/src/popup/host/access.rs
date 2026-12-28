//! What assistive clients see of a popup: a tree of its own beside its parent's, as an overlay on
//! a layer surface has.

use std::sync::Arc;

use super::super::types::{PopupId, PopupParent};
use super::PopupHost;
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
    /// Lets assistive clients find the popup through what `adapter` makes, once it is on screen.
    fn offer(&mut self, adapter: impl FnOnce() -> Option<Adapter>) {
        if matches!(self, Self::Waiting) {
            *self = adapter()
                .map_or(Self::Closed, |a| Self::Offered { adapter: Box::new(a), focused: false });
        }
    }

    /// Takes in what assistive clients asked of the popup. Returns whether something was queued on
    /// `rt`, which needs a frame.
    fn hear(&mut self, rt: &mut RuntimeCore) -> bool {
        let Self::Offered { adapter, .. } = self else { return false };
        adapter.receive_core(rt, "popup")
    }

    /// Tells assistive clients whether the focus is in this popup, when that changed.
    fn focus(&mut self, focused: bool) {
        if let Self::Offered { adapter, focused: told } = self
            && *told != focused
        {
            adapter.focus(focused);
            *told = focused;
        }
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
            let Some(content) = entry.content.as_deref_mut() else { continue };
            if let Some(wake) = wake {
                entry.access.offer(|| self.backend.as_ref().access_adapter(*id, Arc::clone(wake)));
            }
            let mut heard = entry.access.hear(content.core_mut());
            // A popup's runtime is its own, so its clipboard is served here too.
            if let Some(wake) = wake {
                entry.clipboard.connect(Arc::clone(wake));
                heard |= entry.clipboard.receive_core(content.core_mut());
            }
            if heard {
                content.mark_deferred_dirty();
            }
        }
    }

    /// After the frames of a poll.
    #[doc(hidden)] pub fn tell_assistive_clients(&mut self) {
        for entry in self.entries.values_mut() {
            if let Some(content) = entry.content.as_deref_mut() {
                entry.access.tell(content.core_mut());
                entry.clipboard.flush_core(content.core_mut());
            }
        }
        // The popup that loses the focus says so before the one that gains it.
        let focused = self.access_focus();
        for (id, entry) in &mut self.entries {
            if Some(*id) != focused {
                entry.access.focus(false);
            }
        }
        if let Some(entry) = focused.and_then(|id| self.entries.get_mut(&id)) {
            entry.access.focus(true);
        }
    }

    /// The popup whose focus assistive clients follow: the one that holds the keyboard, or the
    /// topmost popup opened from it that marks an element with `El::a11y_focused`. A submenu that
    /// takes no grab gets its keys through its menu, and marks the row they act on.
    fn access_focus(&mut self) -> Option<PopupId> {
        let holds = |e: &super::PopupEntry| e.state.holds_keyboard_focus();
        let holder = self.order.iter().copied().find(|id| self.entries.get(id).is_some_and(holds))?;
        for at in (0..self.order.len()).rev() {
            let id = self.order[at];
            if id != holder && self.is_opened_from(id, holder) && self.marks_focus(id) {
                return Some(id);
            }
        }
        Some(holder)
    }

    /// Whether popup `id` was opened from `from`, or from a popup that was.
    fn is_opened_from(&self, id: PopupId, from: PopupId) -> bool {
        let mut at = id;
        while let Some(PopupParent::Popup(parent)) = self.entries.get(&at).map(|e| e.parent) {
            if parent == from {
                return true;
            }
            at = parent;
        }
        false
    }

    /// Whether an element of popup `id` is marked with `El::a11y_focused`. Asked only while a
    /// client listens to it.
    fn marks_focus(&mut self, id: PopupId) -> bool {
        let Some(entry) = self.entries.get_mut(&id).filter(|e| e.state.is_mapped()) else { return false };
        let Some(content) = entry.content.as_deref_mut() else { return false };
        let rt = content.core_mut();
        rt.a11y_active()
            && rt.semantic_view().nodes().iter().any(|n| n.a11y.more.as_deref().is_some_and(|m| m.proxy.focused))
    }

    /// Seconds until an update held back for assistive clients is due.
    #[doc(hidden)] pub fn next_access_delay(&self) -> Option<f64> {
        let due = self.entries.values().filter_map(|e| e.access.deadline()).min()?;
        Some(due.saturating_duration_since(crate::time::now()).as_secs_f64())
    }
}
