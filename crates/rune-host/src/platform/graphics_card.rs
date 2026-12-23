//! Linux: whether this machine has a graphics card at all, told from the device files and never
//! from a driver.
//!
//! Asking Vulkan loads every installed driver, Mesa's software one and LLVM with it, and keeps them
//! for the life of the process: about 30 MB for an app that then draws on the CPU, because all there
//! was to find was that software driver (`GpuJob::SoftwareDeferred`). On a machine with no card that
//! answer is known before anything is loaded. Two places ask, and both read this first: the warm-up at
//! the app's start (`render::warm::start_for`) and a CPU window's own start of its GPU
//! (`window::linux::handover`).
//!
//! Only a plain no counts. A card is a render node in `/dev/dri`, or a device file of a driver that
//! has none. The one render node that says nothing is virtio-gpu's: a virtual machine has it with
//! 3D or without, and the device's own first feature bit (`VIRTIO_GPU_F_VIRGL`) tells which.
//! Whatever can't be read counts as a card, so that Vulkan is asked as before.

use std::path::Path;

/// Device files of drivers that draw with no render node: NVIDIA's own driver without its display
/// part, WSL's, Arm's and Qualcomm's.
const OTHERS: [&str; 5] = ["nvidiactl", "nvidia0", "dxg", "mali0", "kgsl-3d0"];

/// Whether a graphics card may be here. Read again at each call: a card can come late.
pub(crate) fn may_be_here() -> bool {
    may_be_in(Path::new("/dev"), Path::new("/sys/class/drm"))
}

fn may_be_in(dev: &Path, drm: &Path) -> bool {
    if OTHERS.iter().any(|name| dev.join(name).exists()) {
        return true;
    }
    match std::fs::read_dir(dev.join("dri")) {
        Ok(entries) => entries.into_iter().any(|entry| match entry {
            Ok(entry) => {
                let name = entry.file_name();
                name.to_string_lossy().starts_with("renderD") && !is_without_3d(&drm.join(&name).join("device"))
            }
            Err(_) => true,
        }),
        Err(error) => error.kind() != std::io::ErrorKind::NotFound,
    }
}

/// Whether the device is a virtio-gpu whose host offers no 3D.
fn is_without_3d(device: &Path) -> bool {
    let driver = std::fs::read_link(device.join("driver"));
    driver.is_ok_and(|to| to.file_name().is_some_and(|name| name == "virtio_gpu"))
        && std::fs::read_to_string(device.join("features")).is_ok_and(|bits| bits.starts_with('0'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// A machine made of files: `/dev` with the names given, and each render node's driver and features.
    fn machine(name: &str, files: &[&str], nodes: &[(&str, &str, Option<&str>)]) -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("graphics-card-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (dev, drm) = (root.join("dev"), root.join("drm"));
        std::fs::create_dir_all(&dev).unwrap();
        for file in files {
            std::fs::create_dir_all(dev.join(file).parent().unwrap()).unwrap();
            std::fs::write(dev.join(file), "").unwrap();
        }
        for (node, driver, features) in nodes {
            let device = drm.join(node).join("device");
            std::fs::create_dir_all(&device).unwrap();
            std::os::unix::fs::symlink(root.join("drivers").join(driver), device.join("driver")).unwrap();
            if let Some(features) = features {
                std::fs::write(device.join("features"), features).unwrap();
            }
        }
        (dev, drm)
    }

    #[test]
    fn a_card_is_told_from_the_device_files() {
        let node = "renderD128";
        let bits = |first: &'static str| [first, "100000000000000000000000000000001"].concat();
        let (with_3d, without) = (bits("1"), bits("0"));
        for (name, files, nodes, expected) in [
            ("nothing", vec![], vec![], false),
            ("screen-only", vec!["dri/card0"], vec![], false),
            ("card", vec!["dri/card0", "dri/renderD128"], vec![(node, "amdgpu", None)], true),
            ("card-unknown", vec!["dri/renderD128"], vec![], true),
            ("vm-3d", vec!["dri/renderD128"], vec![(node, "virtio_gpu", Some(with_3d.as_str()))], true),
            ("vm-no-3d", vec!["dri/card0", "dri/renderD128"], vec![(node, "virtio_gpu", Some(without.as_str()))], false),
            ("vm-unread", vec!["dri/renderD128"], vec![(node, "virtio_gpu", None)], true),
            ("vm-and-card", vec!["dri/renderD128", "dri/renderD129"], vec![(node, "virtio_gpu", Some(without.as_str())), ("renderD129", "nvidia", None)], true),
            ("nvidia-alone", vec!["nvidiactl"], vec![], true),
        ] {
            let (dev, drm) = machine(name, &files, &nodes);
            assert_eq!(may_be_in(&dev, &drm), expected, "{name}");
            std::fs::remove_dir_all(dev.parent().unwrap()).unwrap();
        }
    }
}
