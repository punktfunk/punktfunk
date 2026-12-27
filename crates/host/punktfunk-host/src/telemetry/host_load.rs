//! How busy the whole box is: its CPU, and the GPU the host encodes on, once a second.
//!
//! One sampler serves every session. It starts with the first [`subscribe`] and ends within a
//! second of the last receiver, so a box nobody asks measures nothing. The GPU is the one the
//! newest encoder opened on ([`pf_gpu::active`]), for every session. A figure this box can't
//! measure is `None`.

use anyhow::Context as _;
use punktfunk_core::quic::HostLoad;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;
use tokio::sync::watch;

#[cfg(target_os = "linux")]
#[forbid(unsafe_code)]
#[path = "host_load/linux.rs"]
mod os;
#[cfg(target_os = "macos")]
#[path = "host_load/macos.rs"]
mod os;
#[cfg(windows)]
#[path = "host_load/windows.rs"]
mod os;
#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
mod os {
    pub(super) fn cpu_time() -> anyhow::Result<super::CpuTime> {
        anyhow::bail!("no CPU counters on this platform")
    }

    pub(super) struct GpuMeter;

    impl GpuMeter {
        pub(super) fn open() -> Self {
            GpuMeter
        }

        pub(super) fn busy(&self, _: &pf_gpu::GpuInfo) -> anyhow::Result<u8> {
            anyhow::bail!("no GPU counters on this platform")
        }
    }
}

/// Time between two samples, and so the span each figure covers.
pub(crate) const EVERY: Duration = Duration::from_secs(1);

/// The box's one feed.
static FEED: LazyLock<Feed> = LazyLock::new(Feed::new);

/// The host's load as it changes, for one session. The first `changed` is due at once and holds
/// what the sampler last read, `None` before its first sample.
pub(crate) fn subscribe() -> watch::Receiver<Option<HostLoad>> {
    let feed = &*FEED;
    feed.subscribe(|| {
        std::thread::Builder::new()
            .name("punktfunk-host-load".into())
            .spawn(|| {
                let mut sampler = Sampler::new();
                loop {
                    std::thread::sleep(EVERY);
                    if !feed.step(|| sampler.sample()) {
                        return;
                    }
                }
            })
            .is_ok()
    })
}

struct Feed {
    load: watch::Sender<Option<HostLoad>>,
    /// Whether a sampler runs. Held while a receiver is made and while the sampler looks for one,
    /// so a new receiver never meets a sampler that is about to end.
    sampling: Mutex<bool>,
}

impl Feed {
    fn new() -> Self {
        Feed {
            load: watch::Sender::new(None),
            sampling: Mutex::new(false),
        }
    }

    /// A receiver, and `start` when no sampler runs. `start` says whether one does now.
    fn subscribe(&self, start: impl FnOnce() -> bool) -> watch::Receiver<Option<HostLoad>> {
        let mut sampling = self.sampling.lock().unwrap_or_else(|e| e.into_inner());
        let mut load = self.load.subscribe();
        load.mark_changed();
        *sampling = *sampling || start();
        load
    }

    /// Publishes one `sample` when it differs from the last. `false` ends the sampler: nobody
    /// listens, and nothing was sampled.
    fn step(&self, sample: impl FnOnce() -> HostLoad) -> bool {
        {
            let mut sampling = self.sampling.lock().unwrap_or_else(|e| e.into_inner());
            if self.load.receiver_count() == 0 {
                *sampling = false;
                self.load.send_replace(None);
                return false;
            }
        }
        let now = Some(sample());
        self.load.send_if_modified(|load| {
            let changed = *load != now;
            *load = now;
            changed
        });
        true
    }
}

/// CPU time since boot, summed over every core, in a unit of the platform's own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CpuTime {
    busy: u64,
    total: u64,
}

impl CpuTime {
    /// The busy share of the time since `earlier`, in percent. `None` when the total stood still
    /// or ran backwards.
    fn share_since(self, earlier: CpuTime) -> Option<u8> {
        let total = self.total.checked_sub(earlier.total).filter(|t| *t > 0)?;
        let busy = self.busy.saturating_sub(earlier.busy);
        Some((busy * 100 / total).min(100) as u8)
    }
}

struct Sampler {
    cpu: Option<CpuTime>,
    /// The GPU the newest encoder opened on, looked up again only when another takes its place.
    gpu: Option<pf_gpu::GpuInfo>,
    meter: os::GpuMeter,
    /// The CPU's and the GPU's first failure is logged; the next ones are not.
    logged: [bool; 2],
}

impl Sampler {
    fn new() -> Self {
        Sampler {
            cpu: os::cpu_time().ok(),
            gpu: None,
            meter: os::GpuMeter::open(),
            logged: [false; 2],
        }
    }

    fn sample(&mut self) -> HostLoad {
        let (cpu, gpu) = (self.cpu_share(), self.gpu_share());
        HostLoad {
            cpu_pct: measured("cpu", cpu, &mut self.logged[0]),
            gpu_pct: measured("gpu", gpu, &mut self.logged[1]),
        }
    }

    fn cpu_share(&mut self) -> anyhow::Result<u8> {
        let now = os::cpu_time()?;
        self.cpu
            .replace(now)
            .and_then(|earlier| now.share_since(earlier))
            .context("the CPU counters did not move forward")
    }

    fn gpu_share(&mut self) -> anyhow::Result<u8> {
        let id = pf_gpu::active().map(|(gpu, _)| gpu.id).unwrap_or_default();
        anyhow::ensure!(!id.is_empty(), "no GPU encodes");
        if self.gpu.as_ref().is_none_or(|gpu| gpu.id != id) {
            self.gpu = pf_gpu::enumerate().into_iter().find(|gpu| gpu.id == id);
        }
        let gpu = self.gpu.as_ref().context("find the GPU that encodes")?;
        self.meter
            .busy(gpu)
            .with_context(|| format!("read the load of {}", gpu.name))
    }
}

/// `read`, or `None` and one log line for `figure`'s first failure.
fn measured(figure: &str, read: anyhow::Result<u8>, logged: &mut bool) -> Option<u8> {
    match read {
        Ok(pct) => Some(pct.min(100)),
        Err(error) => {
            if !std::mem::replace(logged, true) {
                tracing::debug!(figure, error = %format!("{error:#}"), "host load not measured");
            }
            None
        }
    }
}

/// The box's CPU time in `/proc/stat`: its first line, summed over every core. Idle time is the
/// `idle` and `iowait` fields. `guest` and `guest_nice` are inside `user` and `nice` already.
#[cfg(any(target_os = "linux", test))]
fn parse_proc_stat(stat: &str) -> Option<CpuTime> {
    let fields = stat.lines().next()?.strip_prefix("cpu ")?;
    let ticks: Vec<u64> = fields
        .split_ascii_whitespace()
        .take(8)
        .map(|field| field.parse().ok())
        .collect::<Option<_>>()?;
    let idle = ticks.get(3)? + ticks.get(4).unwrap_or(&0);
    let total = ticks.iter().sum();
    Some(CpuTime {
        busy: total - idle,
        total,
    })
}

/// The busiest engine of one adapter, in percent, out of the rows of the Windows counter
/// `\GPU Engine(*)\Utilization Percentage`: what Task Manager shows for a GPU. A row is one
/// process on one engine, named `pid_1234_luid_0x00000000_0x0000C2F4_phys_0_eng_3_engtype_Copy`,
/// so an engine's load is the sum of its rows. `None` when no row names the adapter.
#[cfg(any(windows, test))]
fn busiest_engine(
    rows: impl IntoIterator<Item = (String, f64)>,
    luid_high: i32,
    luid_low: u32,
) -> Option<u8> {
    let adapter = format!("_luid_0x{luid_high:08x}_0x{luid_low:08x}_");
    let mut engines = std::collections::HashMap::<String, f64>::new();
    for (name, pct) in rows {
        let name = name.to_ascii_lowercase();
        if let Some((_, engine)) = name.split_once(&adapter) {
            *engines.entry(engine.to_owned()).or_default() += pct;
        }
    }
    let busiest = engines.into_values().reduce(f64::max)?;
    Some(busiest.round().min(100.0) as u8)
}

/// Receivers on the box's feed.
#[cfg(test)]
pub(crate) fn receivers() -> usize {
    FEED.load.receiver_count()
}

#[cfg(test)]
mod tests {
    use super::*;

    const STAT: &str = "cpu  10132153 290696 3084719 46828483 16683 0 25195 1200 175628 7\n\
                        cpu0 1393280 32966 572056 13343292 6130 0 17875 100 23933 0\n\
                        intr 199292 0 9 0 0\n";

    #[test]
    fn proc_stat_counts_waiting_as_idle_and_a_guest_once() {
        let idle = 46_828_483 + 16_683;
        let busy = 10_132_153 + 290_696 + 3_084_719 + 25_195 + 1_200;
        let total = busy + idle;
        assert_eq!(parse_proc_stat(STAT), Some(CpuTime { busy, total }));
        for broken in [
            "",
            "cpu0 1 2 3 4",
            "cpu  1 2 3",
            "cpu  1 2 x 4",
            "intr 1 2 3 4",
        ] {
            assert_eq!(parse_proc_stat(broken), None, "{broken:?}");
        }
    }

    #[test]
    fn a_share_never_leaves_its_range() {
        let at = |busy, total| CpuTime { busy, total };
        let share = |now: CpuTime| now.share_since(at(500, 1_000));
        assert_eq!(share(at(543, 1_100)), Some(43));
        assert_eq!(share(at(500, 1_100)), Some(0));
        assert_eq!(share(at(600, 1_100)), Some(100));
        assert_eq!(share(at(700, 1_100)), Some(100), "more busy than total");
        assert_eq!(share(at(400, 1_100)), Some(0), "busy ran backwards");
        assert_eq!(share(at(500, 1_000)), None, "no time went by");
        assert_eq!(share(at(400, 900)), None, "the total ran backwards");
    }

    #[test]
    fn the_busiest_engine_sums_processes_and_skips_other_adapters() {
        let busiest = |rows: &[(&str, f64)]| {
            let rows = rows.iter().map(|(name, pct)| (name.to_string(), *pct));
            busiest_engine(rows, 0, 0xC2F4)
        };
        let rows = [
            (
                "pid_4_luid_0x00000000_0x0000C2F4_phys_0_eng_0_engtype_3D",
                30.2,
            ),
            (
                "pid_908_luid_0x00000000_0x0000C2F4_phys_0_eng_0_engtype_3D",
                12.4,
            ),
            (
                "pid_908_luid_0x00000000_0x0000C2F4_phys_0_eng_3_engtype_Copy",
                25.0,
            ),
            (
                "pid_908_luid_0x00000000_0x0000C2F4_phys_0_eng_4_engtype_Copy",
                25.0,
            ),
            (
                "pid_4_luid_0x00000000_0x0001A7B1_phys_0_eng_0_engtype_3D",
                99.0,
            ),
            (
                "pid_4_luid_0x00000001_0x0000C2F4_phys_0_eng_0_engtype_3D",
                98.0,
            ),
        ];
        assert_eq!(busiest(&rows), Some(43));
        assert_eq!(busiest(&rows[4..]), None, "no row of this adapter");
        let over = [(rows[0].0, 80.0), (rows[1].0, 40.0)];
        assert_eq!(busiest(&over), Some(100));
    }

    #[test]
    fn nothing_is_sampled_without_a_receiver() {
        let feed = Feed::new();
        let load = |cpu| HostLoad {
            cpu_pct: Some(cpu),
            gpu_pct: None,
        };
        assert!(!feed.step(|| unreachable!("sampled for nobody")));

        let mut one = feed.subscribe(|| true);
        assert_eq!(*one.borrow_and_update(), None);
        assert!(feed.step(|| load(43)));
        assert!(one.has_changed().unwrap());
        one.mark_unchanged();
        assert!(feed.step(|| load(43)));
        assert!(!one.has_changed().unwrap(), "the same figures again");

        let two = feed.subscribe(|| unreachable!("a second sampler"));
        assert!(
            two.has_changed().unwrap(),
            "a later session is told at once"
        );
        assert_eq!(*two.borrow(), Some(load(43)));

        drop((one, two));
        assert!(!feed.step(|| unreachable!("sampled for nobody")));
        let mut started = false;
        let next = feed.subscribe(|| {
            started = true;
            true
        });
        assert!(started, "the next session starts a sampler");
        assert_eq!(*next.borrow(), None, "no figure from an earlier session");
    }

    #[test]
    #[ignore = "prints this box's live figures"]
    fn live_figures() {
        let mut sampler = Sampler::new();
        for _ in 0..3 {
            std::thread::sleep(EVERY);
            println!("cpu: {:?}", sampler.cpu_share());
            for gpu in pf_gpu::enumerate() {
                println!("{}: {:?}", gpu.name, sampler.meter.busy(&gpu));
            }
        }
    }
}
