//! Which nodes macOS assistive clients read: [`common_filter`]'s, without the layout inside a
//! list, a table or an outline.

#![forbid(unsafe_code)]

use crate::{FilterResult, NodeRef, Role, common_filter};

use super::table::{is_cell_role, is_row_role, is_visible_rows_container};

/// [`common_filter`], leaving out what only lays out rows. A list's rows are read as the list's own
/// children: with a scroll area or a group in between, VoiceOver stops at each on the way in and
/// loses the row's place in the list ("2 of 4"). In a row, an image without a name is left out too:
/// VoiceOver reads a row by its first element, and says "image".
pub(crate) fn mac_filter(node: &NodeRef<'_>) -> FilterResult {
    match common_filter(node) {
        FilterResult::Include if is_layout_of_rows(node) => FilterResult::ExcludeNode,
        result => result,
    }
}

fn is_layout_of_rows(node: &NodeRef<'_>) -> bool {
    let is_image = node.role() == Role::Image;
    if !is_image && !matches!(node.role(), Role::Group | Role::ScrollView) {
        return false;
    }
    if node.is_focused()
        || node.is_clickable(&common_filter)
        || node.role_description().is_some()
        || node.label().is_some()
        || node.description().is_some()
    {
        return false;
    }
    let mut cur = node.parent();
    while let Some(parent) = cur {
        match parent.role() {
            Role::Group | Role::ScrollView | Role::GenericContainer => cur = parent.parent(),
            role if is_image => {
                return is_row_role(role) || is_cell_role(role) || role == Role::ListBoxOption;
            }
            _ => return is_visible_rows_container(&parent),
        }
    }
    false
}
