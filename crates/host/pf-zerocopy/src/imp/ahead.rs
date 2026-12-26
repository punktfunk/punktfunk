//! Workers started ahead of the capture and the encoder that take them.
//!
//! A capture's worker costs its process start and its EGL display, the encoder's its process
//! start, a Vulkan device and the convert pipeline: a few hundred milliseconds each, paid one
//! after the other once the display exists. [`start_ahead`] starts the kinds the last pipeline took, each on a thread, so
//! they come up beside the display. The capture and the encoder take one that matches before
//! they start their own. The worker that answered whether this box converts stays here as well
//! ([`keep`]): it is the one the first encoder asks for.
//!
//! The encoder's Vulkan slot device goes the same way ([`slot_blend`]): one more device to
//! create, which otherwise waits for the first frame.

use std::sync::{Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

use super::vkslot::VkSlotBlend;
use super::{cuda, Importer};

/// What a capture or an encoder asks of a worker: the range its converts write, and whether
/// it is the encoder's, which only converts and has its convert pipeline built. A slot device has the range alone.
pub(super) type Kind = (bool, bool);

/// A worker started ahead is taken within this, or ends. Ten seconds covers a slow display. Past
/// that the wait is the display's, and the capture or encoder starts its own worker.
const TAKEN_WITHIN: Duration = Duration::from_secs(10);

type Start<W> = JoinHandle<anyhow::Result<W>>;

struct Pool<W> {
    /// Kinds taken since the last [`Pool::start_ahead`].
    took: Vec<Kind>,
    /// Kinds the last pipeline that took any took.
    wanted: Vec<Kind>,
    /// Starts no one took yet, each with the number of the [`Pool::start_ahead`] that made it.
    ahead: Vec<(u64, Kind, Start<W>)>,
    calls: u64,
}

impl<W: Send + 'static> Pool<W> {
    const fn new() -> Self {
        Self {
            took: Vec::new(),
            wanted: Vec::new(),
            ahead: Vec::new(),
            calls: 0,
        }
    }

    /// Starts one worker of each wanted kind with `start`. Returns this call's number, `None`
    /// when it started nothing.
    fn start_ahead(&mut self, start: fn(Kind) -> anyhow::Result<W>) -> Option<u64> {
        if !self.took.is_empty() {
            self.wanted = std::mem::take(&mut self.took);
        }
        self.calls += 1;
        let call = self.calls;
        let before = self.ahead.len();
        for &kind in &self.wanted {
            let thread = std::thread::Builder::new().name("pf-worker-ahead".into());
            match thread.spawn(move || start(kind)) {
                Ok(started) => self.ahead.push((call, kind, started)),
                Err(e) => tracing::debug!(error = %e, "worker start thread did not start"),
            }
        }
        (self.ahead.len() > before).then_some(call)
    }

    /// Holds `worker`, which is up, for the next taker of `kind`. Returns this call's number,
    /// `None` when `worker` was dropped instead.
    fn keep(&mut self, kind: Kind, worker: W) -> Option<u64> {
        let thread = std::thread::Builder::new().name("pf-worker-ahead".into());
        let started = thread.spawn(move || Ok(worker)).ok()?;
        self.calls += 1;
        self.ahead.push((self.calls, kind, started));
        Some(self.calls)
    }

    /// The start of a `kind` worker made ahead, if one is left. Notes `kind` as taken.
    fn take(&mut self, kind: Kind) -> Option<Start<W>> {
        if !self.took.contains(&kind) {
            self.took.push(kind);
        }
        let at = self.ahead.iter().position(|(_, k, _)| *k == kind)?;
        Some(self.ahead.swap_remove(at).2)
    }

    /// The starts `call` made that no one took.
    fn untaken(&mut self, call: u64) -> Vec<Start<W>> {
        let (gone, kept) = std::mem::take(&mut self.ahead)
            .into_iter()
            .partition(|(made_by, _, _)| *made_by == call);
        self.ahead = kept;
        gone.into_iter().map(|(_, _, started)| started).collect()
    }
}

static WORKERS: Mutex<Pool<Importer>> = Mutex::new(Pool::new());
static SLOTS: Mutex<Pool<VkSlotBlend>> = Mutex::new(Pool::new());

fn lock<W>(pool: &Mutex<Pool<W>>) -> MutexGuard<'_, Pool<W>> {
    pool.lock().unwrap_or_else(|e| e.into_inner())
}

/// Starts a worker of each kind the last pipeline took, and its slot device, for the pipeline
/// about to be built. One that no capture or encoder takes within [`TAKEN_WITHIN`] ends.
/// Process-wide: a second pipeline built at the same moment may take one, and the first then
/// starts its own.
pub fn start_ahead() {
    if let Some(call) = lock(&SLOTS).start_ahead(start_slots) {
        reap_after(&SLOTS, call);
    }
    if super::imports_in_process() {
        return;
    }
    if let Some(call) = lock(&WORKERS).start_ahead(start) {
        reap_after(&WORKERS, call);
    }
}

/// Holds `worker`, which is up, for the next taker of `kind`, [`TAKEN_WITHIN`] at most.
pub(super) fn keep(kind: Kind, worker: Importer) {
    if let Some(call) = lock(&WORKERS).keep(kind, worker) {
        reap_after(&WORKERS, call);
    }
}

/// Ends what `call` put in `pool` and no one took within [`TAKEN_WITHIN`].
fn reap_after<W: Send + 'static>(pool: &'static Mutex<Pool<W>>, call: u64) {
    // Dropping a start detaches its thread. What it made ends when that thread returns it.
    let reap = move || {
        std::thread::sleep(TAKEN_WITHIN);
        drop(lock(pool).untaken(call));
    };
    let thread = std::thread::Builder::new().name("pf-worker-reap".into());
    if let Err(e) = thread.spawn(reap) {
        tracing::debug!(error = %e, "worker reap thread did not start");
        drop(lock(pool).untaken(call));
    }
}

/// The encoder's slot device for `full_range`: the one started ahead when it came up, else a
/// new one. The shared CUDA context is current on the calling thread.
pub fn slot_blend(full_range: bool) -> anyhow::Result<VkSlotBlend> {
    let kind = (full_range, false);
    let ahead = lock(&SLOTS).take(kind);
    if let Some(started) = ahead {
        match started.join() {
            Ok(Ok(slots)) => return Ok(slots),
            Ok(Err(e)) => {
                tracing::debug!(error = %format!("{e:#}"), "slot device started ahead did not come up")
            }
            Err(_) => tracing::debug!("slot device start thread panicked"),
        }
    }
    VkSlotBlend::new(full_range)
}

/// A new slot device on this thread, which gets the shared CUDA context the device needs.
fn start_slots((full_range, _): Kind) -> anyhow::Result<VkSlotBlend> {
    cuda::make_current()?;
    VkSlotBlend::new(full_range)
}

/// A worker of `kind`: the one started ahead when it came up, else a new one.
pub(super) fn take(kind: Kind) -> anyhow::Result<Importer> {
    let ahead = lock(&WORKERS).take(kind);
    if let Some(started) = ahead {
        match started.join() {
            Ok(Ok(worker)) if !worker.dead() => return Ok(worker),
            Ok(Ok(_)) => tracing::debug!("worker started ahead died before it was taken"),
            Ok(Err(e)) => {
                tracing::debug!(error = %format!("{e:#}"), "worker started ahead did not come up")
            }
            Err(_) => tracing::debug!("worker start thread panicked"),
        }
    }
    start(kind)
}

/// A new worker of that kind. The encoder's only converts, and builds its convert pipeline here.
fn start((full_range, convert): Kind) -> anyhow::Result<Importer> {
    let mut worker = Importer::Remote(super::client::RemoteImporter::spawn(full_range, convert)?);
    if convert {
        worker.convert_timeline()?;
    }
    Ok(worker)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: Kind = (true, false);
    const CONVERT: Kind = (true, true);

    fn fake((_, convert): Kind) -> anyhow::Result<u32> {
        Ok(u32::from(convert))
    }

    /// The first pipeline finds nothing ahead. The next one finds what the first took, once
    /// each, and what one call started and no one took leaves with that call alone.
    #[test]
    fn the_next_pipeline_finds_what_the_last_one_took() {
        let mut pool = Pool::<u32>::new();
        assert_eq!(pool.start_ahead(fake), None, "nothing was taken yet");
        assert!(pool.take(PLAIN).is_none());
        assert!(pool.take(CONVERT).is_none());
        assert!(pool.take(CONVERT).is_none(), "a second ask of one kind");

        let first = pool.start_ahead(fake).expect("two kinds were taken");
        let convert = pool.take(CONVERT).expect("started ahead");
        assert_eq!(convert.join().unwrap().unwrap(), 1);
        assert!(pool.take(CONVERT).is_none(), "one of a kind");

        // A pipeline that took one kind only: the next call starts that kind alone.
        let next = pool.start_ahead(fake).expect("the convert kind");
        assert_eq!(pool.untaken(first).len(), 1, "the first call's plain one");
        assert_eq!(pool.untaken(next).len(), 1);
        assert!(pool.ahead.is_empty());

        // A pipeline that took nothing leaves the kinds as they were.
        assert!(pool.start_ahead(fake).is_some());
        assert_eq!(pool.wanted, [CONVERT]);
    }

    /// A worker that is up goes to the next taker of its kind, and to no other kind.
    #[test]
    fn a_kept_worker_goes_to_the_next_taker_of_its_kind() {
        let mut pool = Pool::<u32>::new();
        let call = pool.keep(CONVERT, 7).expect("held");
        assert!(pool.take(PLAIN).is_none());
        assert_eq!(pool.take(CONVERT).unwrap().join().unwrap().unwrap(), 7);
        assert!(pool.untaken(call).is_empty());
        let call = pool.keep(CONVERT, 8).expect("held");
        assert_eq!(pool.untaken(call).len(), 1, "no one took it");
    }
}
