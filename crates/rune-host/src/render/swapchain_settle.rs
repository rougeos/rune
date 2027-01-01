//! NVIDIA's Vulkan driver on Linux: when a second swapchain is made on a device while another
//! lives, within about half a second of the device's making, a thread of the driver's
//! (`[vkps] Update`) keeps waking every 7 ms for as long as the device lives, with nothing drawn.
//! Seen with driver 620 on an RTX 5080: quiet from 500 ms, not at 450 ms. Nothing but destroying
//! the device ends it.
//!
//! So on such a device the first swapchain is made at once, and a layer surface that would be a
//! second one before the device is [`SETTLE`] old waits for that age (`overlay::layer_configure`).
//! Only layer surfaces wait: a window or a popup is made when it is asked for, and counts.
//! `RUNE_SWAPCHAIN_SETTLE=1` sets the rule on any driver, for a check.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::time::Instant;

/// The device's age before which it makes no second swapchain.
#[doc(hidden)] pub const SETTLE: Duration = Duration::from_millis(600);

/// The rule on one device. A device made again after a loss has its own, so the rule starts over.
#[doc(hidden)] pub struct Settle {
    made: Instant,
    has_swapchain: AtomicBool,
}

impl Settle {
    /// For a device just made on `info`'s adapter: `None` where the rule does not apply.
    #[doc(hidden)] pub fn for_device(info: &rune_gpu::AdapterInfo) -> Option<Settle> {
        let is_nvidia = cfg!(target_os = "linux") && info.vendor == 0x10de && info.driver == "NVIDIA";
        let is_set = rune_core::env::var("RUNE_SWAPCHAIN_SETTLE").is_some_and(|v| v == "1");
        (is_nvidia || is_set).then(|| Settle { made: crate::time::now(), has_swapchain: AtomicBool::new(false) })
    }

    /// A swapchain was made on the device.
    #[doc(hidden)] pub fn configured(&self) {
        self.has_swapchain.store(true, Ordering::Relaxed);
    }

    /// When the device may make another swapchain, if that is not now.
    #[doc(hidden)] pub fn wait(&self, now: Instant) -> Option<Instant> {
        let until = self.made + SETTLE;
        (self.has_swapchain.load(Ordering::Relaxed) && now < until).then_some(until)
    }
}
