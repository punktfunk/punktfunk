//! The load counters of a Windows box: the system times, and the performance counters Task
//! Manager reads for a GPU.

use super::CpuTime;
use anyhow::Context as _;
use windows::core::{w, Owned, PCWSTR};
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhOpenQueryW,
    PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE,
    PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA,
};
use windows::Win32::System::Threading::GetSystemTimes;

pub(super) fn cpu_time() -> anyhow::Result<CpuTime> {
    let [mut idle, mut kernel, mut user] = [FILETIME::default(); 3];
    // SAFETY: three live locals the call fills.
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }
        .context("read the system times")?;
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    // The kernel time includes the idle time.
    let total = ticks(kernel) + ticks(user);
    Ok(CpuTime {
        busy: total.saturating_sub(ticks(idle)),
        total,
    })
}

/// A PDH status as a result.
fn pdh(call: &str, status: u32) -> anyhow::Result<()> {
    anyhow::ensure!(status == 0, "{call}: {status:#010x}");
    Ok(())
}

pub(super) struct GpuMeter(anyhow::Result<EngineCounters>);

impl GpuMeter {
    pub(super) fn open() -> Self {
        GpuMeter(EngineCounters::open())
    }

    pub(super) fn busy(&self, gpu: &pf_gpu::GpuInfo) -> anyhow::Result<u8> {
        let counters = self.0.as_ref().map_err(|e| anyhow::anyhow!("{e:#}"))?;
        let rows = counters.rows()?;
        super::busiest_engine(rows, gpu.handle.luid_high, gpu.handle.luid_low)
            .context("no engine of this adapter in the counters")
    }
}

struct EngineCounters {
    query: Owned<PDH_HQUERY>,
    /// Lives as long as `query`.
    counter: PDH_HCOUNTER,
}

impl EngineCounters {
    /// The query over every engine of every adapter, with the first of the two readings a rate
    /// needs. Windows re-reads which processes there are at each reading.
    fn open() -> anyhow::Result<Self> {
        let mut query = PDH_HQUERY::default();
        // SAFETY: no data source means the live counters; `query` is a live local.
        pdh("PdhOpenQueryW", unsafe {
            PdhOpenQueryW(PCWSTR::null(), 0, &mut query)
        })?;
        // SAFETY: the query was just opened and nothing else closes it.
        let query = unsafe { Owned::new(query) };
        let mut counter = PDH_HCOUNTER::default();
        let path = w!(r"\GPU Engine(*)\Utilization Percentage");
        // SAFETY: the query is open, the path is a static string and `counter` a live local.
        pdh("PdhAddEnglishCounterW", unsafe {
            PdhAddEnglishCounterW(*query, path, 0, &mut counter)
        })?;
        // SAFETY: the query is open.
        pdh("PdhCollectQueryData", unsafe {
            PdhCollectQueryData(*query)
        })?;
        Ok(EngineCounters { query, counter })
    }

    /// Each instance's name and its percentage since the last reading.
    fn rows(&self) -> anyhow::Result<Vec<(String, f64)>> {
        type Row = PDH_FMT_COUNTERVALUE_ITEM_W;
        // SAFETY: the query is open.
        pdh("PdhCollectQueryData", unsafe {
            PdhCollectQueryData(*self.query)
        })?;
        let (mut rows, mut count, mut filled) = (Vec::new(), 0, PDH_MORE_DATA);
        // A process that starts after the size was read makes the buffer too small. The size a
        // too small buffer gets back is not reliable, so each try asks for it without one.
        for _ in 0..3 {
            let mut bytes = 0;
            // SAFETY: the counter is the open query's; no buffer asks for the size it takes.
            let size = unsafe {
                PdhGetFormattedCounterArrayW(
                    self.counter,
                    PDH_FMT_DOUBLE,
                    &mut bytes,
                    &mut count,
                    None,
                )
            };
            if size != PDH_MORE_DATA {
                pdh("PdhGetFormattedCounterArrayW", size)?;
            }
            // The names follow the rows in the same buffer.
            rows = vec![Row::default(); (bytes as usize).div_ceil(size_of::<Row>())];
            // SAFETY: `rows` is aligned for a row and at least `bytes` long.
            filled = unsafe {
                PdhGetFormattedCounterArrayW(
                    self.counter,
                    PDH_FMT_DOUBLE,
                    &mut bytes,
                    &mut count,
                    Some(rows.as_mut_ptr()),
                )
            };
            if filled != PDH_MORE_DATA {
                break;
            }
        }
        pdh("PdhGetFormattedCounterArrayW", filled)?;
        Ok(rows
            .iter()
            .take(count as usize)
            .filter(|row| {
                matches!(
                    row.FmtValue.CStatus,
                    PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA
                )
            })
            .filter_map(|row| {
                // SAFETY: the name is a terminated string inside `rows`, and a row of
                // `PDH_FMT_DOUBLE` with a valid status holds a double.
                unsafe {
                    let name = row.szName.to_string().ok()?;
                    Some((name, row.FmtValue.Anonymous.doubleValue))
                }
            })
            .collect())
    }
}
