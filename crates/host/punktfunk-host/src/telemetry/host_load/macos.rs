//! The load counters of a Mac.

use super::CpuTime;
use anyhow::Context as _;
use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_io_kit::{
    kIOMainPortDefault, IOObjectRelease, IORegistryEntryCreateCFProperty,
    IOServiceGetMatchingService, IOServiceMatching,
};
use std::sync::LazyLock;

/// The host port. Each `mach_host_self` call adds a reference the process has to give back, so it
/// is asked for once.
static HOST: LazyLock<libc::mach_port_t> = LazyLock::new(|| {
    #[allow(deprecated)]
    // SAFETY: takes no argument and returns a port name.
    unsafe {
        libc::mach_host_self()
    }
});

pub(super) fn cpu_time() -> anyhow::Result<CpuTime> {
    let mut info = libc::host_cpu_load_info { cpu_ticks: [0; 4] };
    let mut count = libc::HOST_CPU_LOAD_INFO_COUNT;
    let host = *HOST;
    // SAFETY: `info` is the struct this flavor fills, `count` is its length in 32-bit words, and
    // both outlive the call.
    let rc = unsafe {
        libc::host_statistics(
            host,
            libc::HOST_CPU_LOAD_INFO,
            (&raw mut info).cast(),
            &mut count,
        )
    };
    anyhow::ensure!(rc == libc::KERN_SUCCESS, "read host_statistics: {rc}");
    let total = info.cpu_ticks.iter().map(|t| u64::from(*t)).sum();
    let idle = u64::from(info.cpu_ticks[libc::CPU_STATE_IDLE as usize]);
    Ok(CpuTime {
        busy: total - idle,
        total,
    })
}

pub(super) struct GpuMeter;

impl GpuMeter {
    pub(super) fn open() -> Self {
        GpuMeter
    }

    /// The first accelerator in the IO registry: Apple silicon has one.
    pub(super) fn busy(&self, _: &pf_gpu::GpuInfo) -> anyhow::Result<u8> {
        // SAFETY: the name is a static C string.
        let matching =
            unsafe { IOServiceMatching(c"IOAccelerator".as_ptr()) }.context("no memory")?;
        let matching = CFRetained::from(&*matching);
        // SAFETY: the call consumes the reference to the matching dictionary it is given.
        let service = unsafe { IOServiceGetMatchingService(kIOMainPortDefault, Some(matching)) };
        anyhow::ensure!(service != 0, "no IOAccelerator service");
        let key = CFString::from_static_str("PerformanceStatistics");
        // SAFETY: `service` is held until after the call, which returns a copy.
        let stats = unsafe { IORegistryEntryCreateCFProperty(service, Some(&key), None, 0) };
        IOObjectRelease(service);
        let stats = stats
            .and_then(|stats| stats.downcast::<CFDictionary>().ok())
            .context("no PerformanceStatistics")?;
        // SAFETY: an IO registry dictionary has strings as keys and Core Foundation objects as
        // values.
        let stats = unsafe { stats.cast_unchecked::<CFString, CFType>() };
        let busy = stats
            .get(&CFString::from_static_str("Device Utilization %"))
            .and_then(|busy| busy.downcast::<CFNumber>().ok()?.as_i64())
            .context("no Device Utilization %")?;
        Ok(busy.clamp(0, 100) as u8)
    }
}
