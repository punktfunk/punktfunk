//! The load counters of a Linux box, each one readable by any user. Intel's GPU counters need
//! `CAP_PERFMON`, which the host does not hold, so an Intel GPU has no figure.

use super::CpuTime;
use anyhow::Context as _;

pub(super) fn cpu_time() -> anyhow::Result<CpuTime> {
    let stat = std::fs::read_to_string("/proc/stat").context("read /proc/stat")?;
    super::parse_proc_stat(&stat).context("parse /proc/stat")
}

pub(super) struct GpuMeter;

impl GpuMeter {
    pub(super) fn open() -> Self {
        GpuMeter
    }

    /// NVML for an NVIDIA card. Any other driver has a figure when it writes `gpu_busy_percent`
    /// beside its render node, as amdgpu does.
    pub(super) fn busy(&self, gpu: &pf_gpu::GpuInfo) -> anyhow::Result<u8> {
        let node = gpu
            .handle
            .render_node
            .as_deref()
            .context("no render node")?;
        if gpu.vendor_id == pf_gpu::VENDOR_NVIDIA {
            let slot = pf_gpu::session::pci_slot(node).context("read the PCI address")?;
            return crate::encoder_sessions::utilization(&slot).context("ask NVML");
        }
        let file = std::path::Path::new("/sys/class/drm")
            .join(node.file_name().context("no render node")?)
            .join("device/gpu_busy_percent");
        std::fs::read_to_string(&file)
            .with_context(|| format!("read {}", file.display()))?
            .trim()
            .parse()
            .with_context(|| format!("parse {}", file.display()))
    }
}
