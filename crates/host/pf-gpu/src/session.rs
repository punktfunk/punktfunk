//! The session GPU on Linux: the GPU that allocates the frames a session captures. Every encoder,
//! capture offer and codec list of the session follows it, so no encoder imports another GPU's
//! buffer (`design/session-gpu.md` in the planning repo).
//!
//! The box's own session compositor names its GPU (linux-dmabuf `main_device`); the answer is
//! kept after that session stops. A session on that compositor encodes there. A gamescope the
//! host starts runs on the named GPU (console pick or `PUNKTFUNK_RENDER_NODE`), else on the
//! compositor's GPU, else on the GPU Mesa ranks first for a program with no display: the
//! boot-VGA GPU.
//!
//! A compositor that names no GPU has its frames copied through the CPU, so any GPU can encode
//! them. That session takes the named GPU, else the NVIDIA GPU, else the boot-VGA GPU.

use crate::{enumerate, linux_named_gpu, nvidia_present, GpuInfo, VENDOR_NVIDIA};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Why a GPU is a session's GPU. Logged with it, and shown by the console.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuWhy {
    /// The box has one GPU.
    Only,
    /// The box's session compositor renders on it.
    Compositor,
    /// A running compositor named no GPU, and NVIDIA's driver is loaded. NVENC needs nothing
    /// but that driver; a VA driver for the boot-VGA GPU is not always installed.
    Nvidia,
    /// No compositor has named a GPU; Mesa ranks the boot-VGA GPU first.
    BootVga,
    /// No compositor has named a GPU and no GPU is the boot-VGA one: the first render node.
    First,
    /// The GPU the operator named: for a gamescope the host starts, or for a running compositor
    /// that named none.
    Named,
}

impl GpuWhy {
    pub fn tag(self) -> &'static str {
        match self {
            GpuWhy::Only => "only",
            GpuWhy::Compositor => "compositor",
            GpuWhy::Nvidia => "nvidia",
            GpuWhy::BootVga => "boot_vga",
            GpuWhy::First => "first",
            GpuWhy::Named => "named",
        }
    }
}

/// One session's GPU and the rule that chose it.
#[derive(Clone, Debug)]
pub struct SessionGpu {
    pub info: GpuInfo,
    pub why: GpuWhy,
}

impl SessionGpu {
    /// The render node. Every GPU [`enumerate`] lists has one.
    pub fn node(&self) -> &Path {
        self.info
            .handle
            .render_node
            .as_deref()
            .unwrap_or(Path::new("/dev/dri/renderD128"))
    }
}

/// The DRM device the box's session compositor last named, as a `dev_t`.
static COMPOSITOR_DEVICE: Mutex<Option<u64>> = Mutex::new(None);

/// Record the device the box's session compositor names as its main device. The answer is kept
/// after that session stops: a Dedicated launch stops it, and its games still belong there.
pub fn note_compositor_device(dev: u64) {
    let mut kept = COMPOSITOR_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
    if *kept != Some(dev) {
        let gpu = gpu_of_device(&enumerate(), dev);
        tracing::info!(
            device = format_args!("{}:{}", dev_major(dev), dev_minor(dev)),
            gpu = gpu.as_ref().map(|g| g.name.as_str()).unwrap_or("unknown"),
            "box GPU: the session compositor renders here"
        );
        *kept = Some(dev);
    }
}

/// Why a capture copies its frames through the CPU instead of handing the encoder a buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CpuCopy {
    /// The producer allocates on another GPU than the encoder's.
    OtherGpu,
    /// The compositor did not say which GPU it renders on.
    Unknown,
}

/// The last capture's [`CpuCopy`]; `None` when it read its frames in place.
static CPU_COPY: Mutex<Option<CpuCopy>> = Mutex::new(None);

/// Record whether a capture copies through the CPU, and why.
pub fn note_cpu_copy(reason: Option<CpuCopy>) {
    *CPU_COPY.lock().unwrap_or_else(|e| e.into_inner()) = reason;
}

/// [`note_cpu_copy`]'s last reason, for the console.
pub fn last_cpu_copy() -> Option<CpuCopy> {
    *CPU_COPY.lock().unwrap_or_else(|e| e.into_inner())
}

/// The box's GPU: the GPU a session on the box's running compositor encodes on.
pub fn box_gpu() -> Option<SessionGpu> {
    session_gpu(false)
}

/// The GPU of a session that starts its own gamescope (`starts_gamescope`) or captures the box's
/// running compositor: [`choose`] over the box's facts as they are now.
pub fn session_gpu(starts_gamescope: bool) -> Option<SessionGpu> {
    let named = linux_named_gpu();
    let gpus = enumerate();
    let dev = *COMPOSITOR_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
    let compositor = dev.and_then(|d| gpu_of_device(&gpus, d));
    let nvidia = gpus
        .iter()
        .find(|g| g.vendor_id == VENDOR_NVIDIA)
        .filter(|_| nvidia_present());
    let boot = gpus.iter().find(|g| is_boot_vga(g));
    choose(
        &gpus,
        named.as_ref(),
        starts_gamescope,
        compositor.as_ref(),
        nvidia,
        boot,
    )
}

/// The GPUs a session may land on before its route is known: the box GPU, and the named GPU when
/// one is named and differs. A codec offered before the route must encode on each of them.
pub fn candidate_gpus() -> Vec<SessionGpu> {
    let mut out: Vec<SessionGpu> = box_gpu().into_iter().collect();
    if let Some(named) = session_gpu(true)
        .filter(|s| s.why == GpuWhy::Named && out.iter().all(|b| b.node() != s.node()))
    {
        out.push(named);
    }
    out
}

/// The rule, over facts already read. The named GPU places a gamescope the host starts. A
/// running compositor's frames are encoded where that compositor renders; one that did not say
/// where (`compositor` is `None`) is copied, and the named GPU or `nvidia` encodes the copy.
/// `nvidia` is the NVIDIA GPU while its driver is loaded.
fn choose(
    gpus: &[GpuInfo],
    named: Option<&GpuInfo>,
    starts_gamescope: bool,
    compositor: Option<&GpuInfo>,
    nvidia: Option<&GpuInfo>,
    boot_vga: Option<&GpuInfo>,
) -> Option<SessionGpu> {
    let pick = |info: &GpuInfo, why| {
        Some(SessionGpu {
            info: info.clone(),
            why,
        })
    };
    match gpus {
        [] => return None,
        [only] => return pick(only, GpuWhy::Only),
        _ => {}
    }
    if let Some(n) = named.filter(|_| starts_gamescope) {
        return pick(n, GpuWhy::Named);
    }
    if let Some(c) = compositor {
        return pick(c, GpuWhy::Compositor);
    }
    if !starts_gamescope {
        if let Some(n) = named {
            return pick(n, GpuWhy::Named);
        }
        if let Some(nv) = nvidia {
            return pick(nv, GpuWhy::Nvidia);
        }
    }
    match boot_vga {
        Some(b) => pick(b, GpuWhy::BootVga),
        None => pick(&gpus[0], GpuWhy::First),
    }
}

fn is_boot_vga(g: &GpuInfo) -> bool {
    let Some(name) = g.handle.render_node.as_deref().and_then(Path::file_name) else {
        return false;
    };
    std::fs::read_to_string(
        Path::new("/sys/class/drm")
            .join(name)
            .join("device/boot_vga"),
    )
    .is_ok_and(|v| v.trim() == "1")
}

/// The GPU that owns DRM device `dev`: a render or primary node of the same PCI device.
pub fn gpu_of_device(gpus: &[GpuInfo], dev: u64) -> Option<GpuInfo> {
    gpu_of_device_in(gpus, dev, Path::new("/sys"))
}

fn gpu_of_device_in(gpus: &[GpuInfo], dev: u64, sys: &Path) -> Option<GpuInfo> {
    let device_dir = |p: PathBuf| std::fs::canonicalize(p.join("device")).ok();
    let want = device_dir(sys.join("dev/char").join(format!(
        "{}:{}",
        dev_major(dev),
        dev_minor(dev)
    )))?;
    gpus.iter()
        .find(|g| {
            g.handle
                .render_node
                .as_deref()
                .and_then(Path::file_name)
                .and_then(|n| device_dir(sys.join("class/drm").join(n)))
                .is_some_and(|d| d == want)
        })
        .cloned()
}

/// The PCI address of the device behind render node `node`, as sysfs spells `PCI_SLOT_NAME`.
pub fn pci_slot(node: &Path) -> Option<String> {
    let dir = Path::new("/sys/class/drm")
        .join(node.file_name()?)
        .join("device");
    std::fs::canonicalize(dir)
        .ok()?
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
}

/// glibc's `major()` for a 64-bit `dev_t`.
pub fn dev_major(dev: u64) -> u64 {
    ((dev >> 8) & 0xfff) | ((dev >> 32) & !0xfff)
}

/// glibc's `minor()` for a 64-bit `dev_t`.
pub fn dev_minor(dev: u64) -> u64 {
    (dev & 0xff) | ((dev >> 12) & !0xff)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GpuHandle;

    fn gpu(vendor: u32, node: &str) -> GpuInfo {
        GpuInfo {
            id: format!("{vendor:04x}-{node}"),
            name: node.into(),
            vendor_id: vendor,
            device_id: 1,
            occurrence: 0,
            vram_bytes: 0,
            handle: GpuHandle {
                render_node: Some(PathBuf::from(format!("/dev/dri/{node}"))),
            },
        }
    }

    #[test]
    fn the_named_gpu_places_only_a_gamescope_the_host_starts() {
        let (amd, nv) = (gpu(0x1002, "renderD128"), gpu(0x10de, "renderD129"));
        let gpus = [amd.clone(), nv.clone()];
        let at =
            |starts, named: Option<&GpuInfo>, comp: Option<&GpuInfo>, boot: Option<&GpuInfo>| {
                choose(&gpus, named, starts, comp, None, boot).map(|s| (s.info.id, s.why))
            };
        // A running compositor's frames stay where it renders, whatever GPU is named.
        assert_eq!(
            at(false, Some(&amd), Some(&nv), None),
            Some((nv.id.clone(), GpuWhy::Compositor))
        );
        // A gamescope the host starts goes to the named GPU.
        assert_eq!(
            at(true, Some(&amd), Some(&nv), None),
            Some((amd.id.clone(), GpuWhy::Named))
        );
        // With none named it runs where a game started at the box would.
        assert_eq!(
            at(true, None, Some(&nv), Some(&amd)),
            Some((nv.id.clone(), GpuWhy::Compositor))
        );
        assert_eq!(
            at(true, None, None, Some(&amd)),
            Some((amd.id.clone(), GpuWhy::BootVga))
        );
        assert_eq!(
            at(false, None, None, None),
            Some((amd.id.clone(), GpuWhy::First))
        );
    }

    /// A running compositor that names no GPU is copied: the named GPU encodes, else the NVIDIA
    /// GPU. A gamescope the host starts keeps Mesa's default, where its game renders.
    #[test]
    fn a_compositor_that_names_no_gpu_keeps_the_named_or_nvidia_gpu() {
        let (amd, nv) = (gpu(0x1002, "renderD128"), gpu(0x10de, "renderD129"));
        let gpus = [amd.clone(), nv.clone()];
        let at = |starts, named: Option<&GpuInfo>, comp: Option<&GpuInfo>| {
            choose(&gpus, named, starts, comp, Some(&nv), Some(&amd)).map(|s| (s.info.id, s.why))
        };
        assert_eq!(at(false, None, None), Some((nv.id.clone(), GpuWhy::Nvidia)));
        assert_eq!(
            at(false, Some(&amd), None),
            Some((amd.id.clone(), GpuWhy::Named))
        );
        assert_eq!(
            at(true, None, None),
            Some((amd.id.clone(), GpuWhy::BootVga))
        );
        // An answer outranks the NVIDIA GPU: the hybrid laptop whose desktop is on the iGPU.
        assert_eq!(
            at(false, None, Some(&amd)),
            Some((amd.id.clone(), GpuWhy::Compositor))
        );
    }

    #[test]
    fn one_gpu_is_every_sessions_gpu() {
        let only = gpu(0x8086, "renderD128");
        let other = gpu(0x10de, "renderD129");
        let s = choose(
            std::slice::from_ref(&only),
            Some(&other),
            true,
            Some(&other),
            Some(&other),
            None,
        )
        .unwrap();
        assert_eq!((s.info.id, s.why), (only.id, GpuWhy::Only));
        assert!(choose(&[], None, false, None, None, None).is_none());
    }

    #[test]
    fn a_device_number_finds_its_gpu_through_sysfs() {
        let sys = tempfile::tempdir().unwrap();
        let mk = |pci: &str, chr: &str, node: &str| {
            let dev = sys.path().join("devices").join(pci);
            std::fs::create_dir_all(&dev).unwrap();
            for link in [
                sys.path().join("dev/char").join(chr),
                sys.path().join("class/drm").join(node),
            ] {
                std::fs::create_dir_all(&link).unwrap();
                std::os::unix::fs::symlink(&dev, link.join("device")).unwrap();
            }
        };
        mk("0000:01:00.0", "226:129", "renderD129");
        mk("0000:7a:00.0", "226:128", "renderD128");
        // The primary node of the 4090 names the same PCI device as its render node.
        std::os::unix::fs::symlink(sys.path().join("devices/0000:01:00.0"), {
            let p = sys.path().join("dev/char/226:2");
            std::fs::create_dir_all(&p).unwrap();
            p.join("device")
        })
        .unwrap();
        let gpus = [gpu(0x1002, "renderD128"), gpu(0x10de, "renderD129")];
        let found = |dev| gpu_of_device_in(&gpus, dev, sys.path()).map(|g| g.vendor_id);
        // 0xE281 is 226:129, the value gamescope sends as its main device on that box.
        assert_eq!(found(0xE281), Some(0x10de));
        assert_eq!(found(0xE202), Some(0x10de));
        assert_eq!(found(0xE280), Some(0x1002));
        assert_eq!(found(0xE2FF), None);
        assert_eq!((dev_major(0xE281), dev_minor(0xE281)), (226, 129));
    }
}
