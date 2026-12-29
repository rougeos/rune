//! Window-activation classification for mouse presses ([`crate::Tx::press_activation`]).
//!
//! Combines the window's own focus reports (`WindowEvent::Focused`) with the platform's word
//! when the host supplies one (Windows `WM_MOUSEACTIVATE`, macOS `acceptsFirstMouse:` and the order
//! of a Wayland compositor's events).

#[cfg(any(test, feature = "test-hooks"))]
use crate::PressActivation;

#[doc(hidden)] pub use rune_core::input_scope::press_activation::{PlatformActivation, current};
#[allow(unused_imports)]
#[doc(hidden)] pub use rune_core::input_scope::press_activation::Scope;
#[cfg_attr(
    all(not(any(test, feature = "test-hooks")), any(target_arch = "wasm32", target_os = "ios", target_os = "android")),
    allow(unused_imports)
)]
#[doc(hidden)] pub use rune_core::input_scope::press_activation::scope;
#[doc(hidden)] pub use rune_el::runtime_pods::input::WindowFocusActivation;

/// Queries the host platform for whether the mouse-down event of `button` currently being dispatched
/// on `window` brought that window to the front.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
#[inline]
#[doc(hidden)] pub fn for_window(window: &winit::window::Window, button: winit::event::MouseButton) -> PlatformActivation {
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    let _ = button;
    #[cfg(target_os = "windows")]
    {
        match crate::platform::win32::press_point::current_activated(window) {
            Some(true) => PlatformActivation::Activating,
            Some(false) => PlatformActivation::Ordinary,
            None => PlatformActivation::Unknown,
        }
    }
    #[cfg(target_os = "macos")]
    {
        let _ = window;
        if winit::platform::macos::current_event_is_first_mouse() {
            PlatformActivation::Activating
        } else {
            PlatformActivation::Ordinary
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        // The compositor sends a press on a window without the keyboard before the keyboard's coming.
        // A program that read both late hears the keyboard first, and only the order says which was which.
        match crate::platform::wayland::serial::wire::take_press(window, button) {
            Some(true) => PlatformActivation::Activating,
            Some(false) => PlatformActivation::Ordinary,
            None => PlatformActivation::Unknown,
        }
    }
}
