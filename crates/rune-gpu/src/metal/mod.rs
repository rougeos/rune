//! Rune's direct native Apple Metal backend.

#[doc(hidden)]
pub mod bench;
mod binding;
mod builtin;
#[cfg(test)]
mod builtin_tests;
mod cache;
#[cfg(test)]
mod cache_tests;
mod clear;
mod compute;
#[cfg(test)]
mod compute_tests;
#[cfg(all(test, target_os = "macos"))]
mod core_formats_tests;
#[cfg(test)]
mod depth_msaa_tests;
mod device;
mod encode;
#[cfg(test)]
mod encode_tests;
pub mod exports;
mod external_texture;
mod format;
mod layout;
mod pass;
mod pipeline;
mod pool;
#[cfg(test)]
mod pool_tests;
mod query;
#[cfg(all(test, target_os = "macos"))]
mod query_tests;
mod queue;
mod resource;
mod shader;
#[cfg(all(test, target_os = "macos"))]
mod shared_lazy_tests;
mod store;
#[cfg(test)]
mod store_tests;
mod submit;
pub(crate) mod surface;
#[cfg(test)]
mod texture_tests;
#[cfg(test)]
mod wgsl_hook_tests;
mod write_check;
#[cfg(test)]
mod write_check_tests;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::{MTLCopyAllDevices, MTLDevice};

pub use crate::surface_hdr::EdrMetadata;
pub(crate) use device::{MetalDevice, Shared};

pub type Obj<P> = Retained<ProtocolObject<P>>;

/// Keeps memory a texture made outside this backend reads valid until GPU work completes.
pub type Owner = std::sync::Arc<dyn std::any::Any + Send + Sync>;

mod interop;
pub use interop::*;
use interop::{as_metal_buffer, as_metal_device, as_metal_encoder, as_metal_texture, MAX_IMMEDIATE_SIZE};

macro_rules! send_sync {
    ($($t:ty),*) => { $(
        // SAFETY: Metal devices, queues, resources and events are thread-safe; command buffers,
        // encoders and drawables are used by one thread at a time.
        #[allow(unsafe_code)]
        unsafe impl Send for $t {}
        // SAFETY: as above; shared Metal objects are thread-safe.
        #[allow(unsafe_code)]
        unsafe impl Sync for $t {}
    )* };
}
pub(crate) use send_sync;

#[cold]
#[inline(never)]
fn unsupported_message(what: std::fmt::Arguments<'_>) -> String {
    format!("Rune's Metal backend doesn't support {what}")
}

macro_rules! unsupported {
    ($($what:tt)*) => { panic!("{}", super::unsupported_message(format_args!($($what)*))) };
}
pub(crate) use unsupported;

macro_rules! unsupported_call {
    ($shared:expr, $($what:tt)*) => {{
        let shared: std::sync::Arc<super::Shared> = $shared;
        shared.report(crate::types::ErrorFilter::Validation, super::unsupported_message(format_args!($($what)*)));
    }};
}
pub(crate) use unsupported_call;

#[derive(Debug)]
struct MetalAdapter {
    device: Obj<dyn MTLDevice>,
    caps: crate::features::MetalCapabilities,
    features: crate::types::Features,
}

impl MetalAdapter {
    fn new(device: Obj<dyn MTLDevice>) -> Self {
        let caps = device::capabilities(&device);
        let features = crate::features::metal_features(caps);
        Self { device, caps, features }
    }
}
send_sync!(MetalAdapter);

fn devices() -> Vec<Obj<dyn MTLDevice>> {
    MTLCopyAllDevices().to_vec()
}

/// Candidate Metal devices in Rune's evaluation order (`MTLCopyAllDevices`).
pub fn adapter_infos() -> Vec<crate::AdapterInfo> {
    devices().iter().map(|device| info(device)).collect()
}

fn preferred(
    devices: Vec<Obj<dyn MTLDevice>>,
    power: crate::types::PowerPreference,
) -> Option<Obj<dyn MTLDevice>> {
    let integrated = power != crate::types::PowerPreference::HighPerformance;
    let at = devices.iter().position(|d| d.hasUnifiedMemory() == integrated).unwrap_or(0);
    devices.into_iter().nth(at)
}

fn info(device: &ProtocolObject<dyn MTLDevice>) -> crate::types::AdapterInfo {
    let kind = if device.hasUnifiedMemory() {
        crate::types::DeviceType::IntegratedGpu
    } else {
        crate::types::DeviceType::DiscreteGpu
    };
    let mut info = crate::types::AdapterInfo::new(kind, crate::types::Backend::Metal);
    info.name = device.name().to_string();
    info.driver = "rune metal".into();
    info
}

fn limits(
    device: &ProtocolObject<dyn MTLDevice>,
    caps: crate::features::MetalCapabilities,
) -> crate::types::Limits {
    let buffer = (device.maxBufferLength() as u64).min(u64::from(u32::MAX));
    let storage = buffer & !(u64::from(crate::types::STORAGE_BINDING_SIZE_ALIGNMENT) - 1);
    let threads = device.maxThreadsPerThreadgroup();
    let apple4 = device.supportsFamily(objc2_metal::MTLGPUFamily::Apple4);
    crate::types::Limits {
        max_texture_dimension_1d: 16384,
        max_texture_dimension_2d: 16384,
        max_texture_array_layers: 2048,
        max_color_attachments: crate::features::max_color_attachments(caps),
        max_color_attachment_bytes_per_sample: crate::features::max_color_attachment_bytes_per_sample(apple4, caps),
        max_immediate_size: MAX_IMMEDIATE_SIZE,
        max_buffer_size: buffer,
        max_storage_buffer_binding_size: storage,
        max_uniform_buffer_binding_size: buffer,
        max_compute_workgroup_storage_size: device.maxThreadgroupMemoryLength() as u32,
        max_compute_invocations_per_workgroup: threads.width as u32,
        max_compute_workgroup_size_x: threads.width as u32,
        max_compute_workgroup_size_y: threads.height as u32,
        max_compute_workgroup_size_z: threads.depth as u32,
        ..crate::types::Limits::default()
    }
}
