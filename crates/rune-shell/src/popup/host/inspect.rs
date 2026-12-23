//! A popup read and driven by a tool or a test, as a window is through its tree.

use super::super::types::PopupId;
use super::PopupHost;
use crate::a11y::tree::element_id;
use crate::a11y::{Action, ActionRequest, TreeId};

impl PopupHost {
    /// The accessibility tree of popup `id` as JSON text, in the form a window's has under
    /// `"accessibility"`, in the points of the popup's surface: its content lies
    /// [`Self::effective_shadow_insets`] in from the corner. `None` when the popup is not on
    /// screen.
    pub fn accessibility_json(&mut self, id: PopupId) -> Option<String> {
        let entry = self.entries.get_mut(&id).filter(|e| e.state.is_mapped())?;
        Some(entry.content.as_deref_mut()?.core_mut().accessibility_json().to_string())
    }

    /// Presses the element keyed `key` in popup `id`, as an assistive client does. It runs at the
    /// next [`Self::poll_events`]. Returns whether the element took it, or `None` when the popup
    /// holds no such element.
    pub fn press_element(&mut self, id: PopupId, key: &str) -> Option<bool> {
        self.act_on(id, key, Action::Click)
    }

    /// As [`Self::press_element`], giving the element the focus.
    pub fn focus_element(&mut self, id: PopupId, key: &str) -> Option<bool> {
        self.act_on(id, key, Action::Focus)
    }

    fn act_on(&mut self, id: PopupId, key: &str, action: Action) -> Option<bool> {
        let entry = self.entries.get_mut(&id).filter(|e| e.state.is_mapped())?;
        let content = entry.content.as_deref_mut()?;
        let rt = content.core_mut();
        let node = rt.live_named(None, key)?;
        let target_node = element_id(rt.semantic_view().nodes()[node].id);
        let took = rt.a11y_action(&ActionRequest { action, target_tree: TreeId::ROOT, target_node, data: None });
        if took {
            content.mark_deferred_dirty();
        }
        Some(took)
    }
}
