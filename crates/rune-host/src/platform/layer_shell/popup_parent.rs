//! A layer surface as the parent of native popups.
//!
//! An app opens a popup from inside its overlay's own turn, while the overlay is borrowed, so what
//! a popup host needs of the surface is kept beside it: the role object that takes the popup, the
//! `wl_surface` whose presses may open one, and the size and scale last applied.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use rune_wayland::Proxy;
use rune_wayland::protocol::wl_surface::WlSurface;
use rune_wayland::wlr::layer_shell::v1::client::zwlr_layer_surface_v1::ZwlrLayerSurfaceV1;
use rune_wayland::xdg::shell::client::xdg_popup::XdgPopup;

/// Shared by a [`super::LayerSurface`] and its overlay's handles. Emptied when the surface goes,
/// so a handle that outlives the surface never names it.
#[derive(Default)]
#[doc(hidden)] pub struct PopupParent(Mutex<Option<PopupParentSurface>>);

/// A live layer surface, as it was when asked. To be used at once, on the event loop's thread.
#[derive(Clone)]
#[doc(hidden)] pub struct PopupParentSurface {
    /// The `wl_display` the surface is on.
    #[doc(hidden)] pub display_ptr: usize,
    /// The protocol id of its `wl_surface`.
    #[doc(hidden)] pub surface_id: u32,
    /// Its `wl_surface`, as an address, and which of this process's layer surfaces it is: a later
    /// one may be made at the same address and with the same protocol id.
    surface_ptr: usize,
    number: u64,
    /// Its size in logical points; `None` until it is first applied.
    #[doc(hidden)] pub size: Option<(f32, f32)>,
    /// The scale its buffers are drawn at.
    #[doc(hidden)] pub scale: f32,
    layer: ZwlrLayerSurfaceV1,
}

impl PopupParentSurface {
    /// Makes this surface the parent of `popup`, which must have been created without one and not
    /// have been committed yet.
    #[doc(hidden)] pub fn adopt(&self, popup: &XdgPopup) {
        self.layer.get_popup(popup);
    }

    /// Its `wl_display` and `wl_surface`, and its number (`OverlayHandle::wayland_surface`).
    #[doc(hidden)] pub fn raw(&self) -> Option<(NonNull<c_void>, NonNull<c_void>, u64)> {
        Some((NonNull::new(self.display_ptr as *mut c_void)?, NonNull::new(self.surface_ptr as *mut c_void)?, self.number))
    }
}

impl PopupParent {
    #[doc(hidden)] pub fn new(display_ptr: usize, surface: &WlSurface, layer: &ZwlrLayerSurfaceV1, scale: f32) -> Self {
        static MADE: AtomicU64 = AtomicU64::new(0);
        Self(Mutex::new(Some(PopupParentSurface {
            display_ptr,
            surface_id: surface.id().protocol_id(),
            surface_ptr: surface.id().as_ptr() as usize,
            number: MADE.fetch_add(1, Ordering::Relaxed) + 1,
            size: None,
            scale,
            layer: layer.clone(),
        })))
    }

    #[doc(hidden)] pub fn surface(&self) -> Option<PopupParentSurface> {
        crate::sync::lock_unpoisoned(&self.0).clone()
    }

    #[doc(hidden)] pub fn set_geometry(&self, size: (f32, f32), scale: f32) {
        if let Some(surface) = crate::sync::lock_unpoisoned(&self.0).as_mut() {
            surface.size = Some(size);
            surface.scale = scale;
        }
    }

    #[doc(hidden)] pub fn close(&self) {
        crate::sync::lock_unpoisoned(&self.0).take();
    }
}
