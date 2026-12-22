//! A Wayland `xdg_popup`'s surface painted on the CPU into `wl_shm` buffers, for a host that has
//! no live GPU (a window drawn by the CPU painter).
//!
//! The buffers are the window's own kind (`platform::cpu_frames::wayland::Frames`): slots of one
//! memory file, on the popup's connection through a queue of their own. Each frame paints the
//! popup's whole scene and sends it whole: a popup is small, and is mostly painted once.

use std::ffi::c_void;
use std::ptr::NonNull;

use super::positioner::PopupBufferLayout;
use super::surface::PopupSurfaceOps;
use crate::platform::cpu_frames::Put;
use crate::platform::cpu_frames::wayland::Frames;
use crate::popup::{PopupFallbackReason, PresentOutcome};
use crate::render::cpu_boot::{CpuPainter, Target, attach_text};
use crate::runtime::RuntimeCore;
use crate::window::cpu_first::frame_host::{build_cpu_scene, fill_cpu_masks};

/// The largest buffer side a CPU popup takes, in device pixels (a popup is far smaller).
const MAX_DIM: u32 = 8192;

/// Threads the popup's painter uses: one, as a popup's scene is small.
const THREADS: usize = 1;

#[doc(hidden)] pub struct PopupCpuSurface {
    display: NonNull<c_void>,
    surface: NonNull<c_void>,
    /// Made at the first frame, when the buffer's size is known.
    frames: Option<Frames>,
    painter: CpuPainter,
}

impl PopupCpuSurface {
    /// Prepares CPU frames for `wl_surface` on `display_ptr`. Attaches and commits nothing: that
    /// happens strictly after the compositor's `xdg_surface.configure`.
    ///
    /// # Safety
    /// `display_ptr` and `wl_surface` must be live on the current UI thread, and the returned
    /// surface must be torn down via [`PopupSurfaceOps::teardown`] strictly before
    /// `wl_surface.destroy` (with `display_dead = true` if `wl_display` has failed).
    #[allow(unsafe_code)]
    #[doc(hidden)] pub unsafe fn try_create(
        display_ptr: usize,
        wl_surface: NonNull<c_void>,
    ) -> Result<Box<dyn PopupSurfaceOps>, PopupFallbackReason> {
        let display = NonNull::new(display_ptr as *mut c_void).ok_or(PopupFallbackReason::BackendError)?;
        Ok(Box::new(Self { display, surface: wl_surface, frames: None, painter: CpuPainter::new(THREADS) }))
    }
}

impl PopupSurfaceOps for PopupCpuSurface {
    fn max_texture_dim(&self) -> u32 {
        MAX_DIM
    }

    fn configure_and_present(
        &mut self,
        layout: PopupBufferLayout,
        rt: &mut RuntimeCore,
        before_present: &mut dyn FnMut(),
    ) -> Result<PresentOutcome, PopupFallbackReason> {
        let size = (layout.buffer_width.max(1), layout.buffer_height.max(1));
        if self.frames.is_none() {
            // A popup has a shadow outside its shape, so its buffers carry alpha.
            self.frames = Some(
                Frames::new(self.display.as_ptr(), self.surface.as_ptr(), size, true)
                    .ok_or(PopupFallbackReason::SurfaceCreationFailed)?,
            );
        }
        let frames = self.frames.as_mut().ok_or(PopupFallbackReason::SurfaceCreationFailed)?;
        // The popup's text queues the masks this painter fills (as `CpuPainter::paint_runtime`).
        attach_text(&mut rt.text.atlas);
        fill_cpu_masks(&mut self.painter, rt);
        let Some(canvas) = frames.begin(size) else {
            // Every buffer is still the compositor's: the frame callback brings the next try.
            return Ok(PresentOutcome::DeferredForFrameCallback);
        };
        if !canvas.kept {
            self.painter.forget();
        }
        let (bytes, stride) = (canvas.bytes, canvas.stride);
        let scene = build_cpu_scene(rt, size, false);
        let mut painted = self.painter.paint(&scene, &mut Target::with_stride(&mut *bytes, size.0, size.1, stride));
        if painted.is_err() {
            // What the CPU cannot draw exactly (a backdrop blur) is drawn degraded rather than
            // not at all: a menu without its blur still works.
            let degraded = scene.degraded(true);
            painted = self.painter.paint(&degraded, &mut Target::with_stride(&mut *bytes, size.0, size.1, stride));
        }
        if painted.is_err() {
            return Err(PopupFallbackReason::NoSurfaceRenderer);
        }
        self.painter.sync_resident_caches(&mut rt.text.atlas.resident_caches);
        // `ack_configure`, the window geometry, the scale and the frame callback go in the same
        // commit as this buffer.
        before_present();
        if frames.present(Put::All) {
            Ok(PresentOutcome::Presented)
        } else {
            Err(PopupFallbackReason::BackendError)
        }
    }

    fn teardown(mut self: Box<Self>, display_dead: bool) {
        if display_dead {
            // The connection is gone: nothing may be sent on it, not even a buffer's destroy.
            std::mem::forget(self.frames.take());
        }
    }
}
