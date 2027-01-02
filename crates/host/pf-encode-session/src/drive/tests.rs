//! [`Drive`] on one thread: a scripted pool, the fake encoder and a section in plain memory.
//!
//! The pool also plays the host. It hands out the script's frames whatever the credit, queues
//! a control op between two of them, reads each published slot back when the loop releases
//! its frame, and signals stop once the script has run out and nothing is owed. Only the pause
//! between two resets waits on a clock, so a run is the same every time.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::mem::offset_of;
use std::os::windows::io::RawHandle;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use bytemuck::Zeroable;
use pf_driver_proto::encode::SetEncodeRequest;
use pf_driver_proto::encode::au::{self, AuHeader, AuSlot};
use pf_encode_core::fake::FakeEncoder;
use pf_encode_core::rfi::{MidWave, RecoveryPolicy};
use pf_encode_core::{EncodedFrame, Encoder, Widened};
use pf_frame::{CapturedFrame, FramePayload, PixelFormat};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Threading::{CreateEventW, SetEvent};
use windows::core::PCWSTR;

use super::{
    Ask, Drive, FrameSource, MAX_RESETS, REPUBLISH_EVERY, RESET_PAUSE, Rates, Slot, WEDGE_AFTER,
};
use crate::section::{AuSection, Ctl, EncodeSession, SectionView};
use crate::{Fail, lock};

/// The section as plain memory. Every header and slot field is one aligned word of one width,
/// so the two atomic views never name the same bytes.
struct Mem {
    header: [u8; au::AU_HEADER_SIZE],
    words32: Vec<AtomicU32>,
    words64: Vec<AtomicU64>,
    heap: Mutex<Vec<u8>>,
}

impl Mem {
    fn new() -> Arc<Self> {
        let stamped = AuHeader {
            magic: au::AU_MAGIC,
            version: au::AU_VERSION,
            heap_offset: au::HEAP_OFFSET as u32,
            heap_bytes: au::HEAP_MIN_BYTES,
            slot_table_offset: au::SLOT_TABLE_OFFSET as u32,
            slot_count: au::AU_SLOTS,
            ..AuHeader::zeroed()
        };
        let mut header = [0u8; au::AU_HEADER_SIZE];
        header.copy_from_slice(bytemuck::bytes_of(&stamped));
        Arc::new(Self {
            header,
            words32: (0..au::HEAP_OFFSET / 4)
                .map(|_| AtomicU32::new(0))
                .collect(),
            words64: (0..au::HEAP_OFFSET / 8)
                .map(|_| AtomicU64::new(0))
                .collect(),
            heap: Mutex::new(vec![0; au::HEAP_MIN_BYTES as usize]),
        })
    }

    fn word(&self, off: usize) -> u32 {
        self.words32[off / 4].load(Ordering::Acquire)
    }

    fn slot_word(&self, slot: usize, field: usize) -> u32 {
        self.word(au::slot_offset(slot) + field)
    }

    fn published(&self) -> usize {
        (0..au::AU_SLOTS as usize)
            .filter(|&i| self.slot_word(i, offset_of!(AuSlot, state)) == au::PUBLISHED)
            .count()
    }
}

struct MemView(Arc<Mem>);

impl SectionView for MemView {
    fn atomic_u32(&self, off: usize) -> &AtomicU32 {
        &self.0.words32[off / 4]
    }

    fn atomic_u64(&self, off: usize) -> &AtomicU64 {
        &self.0.words64[off / 8]
    }

    fn read_bytes(&self, off: usize, dst: &mut [u8]) {
        dst.copy_from_slice(&self.0.header[off..off + dst.len()]);
    }

    fn copy_from_slice(&self, off: usize, src: &[u8]) {
        let at = off - au::HEAP_OFFSET;
        lock(&self.0.heap)[at..at + src.len()].copy_from_slice(src);
    }
}

/// An event handle as a plain word: `HANDLE` is not `Sync`, and the pool has to be.
type Event = usize;

fn event(manual_reset: bool) -> Event {
    // SAFETY: an unnamed event with default security; the call reads no memory of ours.
    let made = unsafe { CreateEventW(None, manual_reset, false, PCWSTR::null()) };
    made.expect("create event").0 as Event
}

fn raw(event: Event) -> RawHandle {
    event as *mut c_void
}

fn signal(event: Event) {
    // SAFETY: an event this test made and has not closed.
    unsafe { SetEvent(HANDLE(raw(event))) }.expect("signal event");
}

fn close(event: Event) {
    // SAFETY: an event this test made, closed once, after the loop waiting on it returned.
    unsafe { CloseHandle(HANDLE(raw(event))) }.expect("close event");
}

fn session(mem: &Arc<Mem>, wire_seq_base: u32) -> EncodeSession {
    let request = SetEncodeRequest {
        wire_seq_base,
        ..SetEncodeRequest::zeroed()
    };
    let bytes = au::section_bytes(au::HEAP_MIN_BYTES);
    let ready = raw(event(false));
    // SAFETY: `ready` is a live event made above and owned by nothing else: the section
    // closes it.
    let section = unsafe { AuSection::adopt(Box::new(MemView(mem.clone())), bytes, ready) };
    EncodeSession::new(request, section.expect("adopt section"), 1)
}

enum Step {
    Frame,
    /// Queued for the loop to drain before the next frame.
    Ctl(Ctl),
    /// A header cell stored, then an op queued, both before the same drain.
    CellThen(usize, u64, Ctl),
}

#[derive(Default)]
struct PoolState {
    script: VecDeque<Step>,
    taken: u64,
    owed: usize,
    /// Slots already read, where the host leaves them published.
    seen: u32,
    /// `(wire_seq, flags)` of each slot read, in publish order.
    aus: Vec<(u32, u32)>,
}

struct ScriptedPool<'a> {
    session: &'a EncodeSession,
    mem: Arc<Mem>,
    wake: Event,
    stop: Event,
    /// The host frees each slot it has read; `false` leaves them published.
    frees: bool,
    /// A stash to re-encode for a recovery ask.
    stash: bool,
    state: Mutex<PoolState>,
}

impl<'a> ScriptedPool<'a> {
    fn new(mem: &Arc<Mem>, session: &'a EncodeSession, script: Vec<Step>, frees: bool) -> Self {
        Self {
            session,
            mem: mem.clone(),
            wake: event(false),
            stop: event(true),
            frees,
            stash: false,
            state: Mutex::new(PoolState {
                script: script.into(),
                ..PoolState::default()
            }),
        }
    }
}

impl Drop for ScriptedPool<'_> {
    fn drop(&mut self) {
        close(self.wake);
        close(self.stop);
    }
}

impl FrameSource for ScriptedPool<'_> {
    fn set_live(&self, _live: bool) {}

    fn take_within(&self, _budget: usize) -> (Option<Slot>, u64) {
        let mut st = lock(&self.state);
        match st.script.pop_front() {
            Some(Step::Frame) => {
                st.taken += 1;
                st.owed += 1;
                (Some((0, 0, st.taken)), 0)
            }
            Some(Step::Ctl(op)) => {
                self.session.push_ctl(op);
                signal(self.wake);
                (None, 0)
            }
            Some(Step::CellThen(off, cell, op)) => {
                self.mem.words64[off / 8].store(cell, Ordering::Relaxed);
                self.session.push_ctl(op);
                signal(self.wake);
                (None, 0)
            }
            None => {
                if st.owed == 0 {
                    signal(self.stop);
                }
                (None, 0)
            }
        }
    }

    fn republish(&self) -> Option<Slot> {
        self.stash.then(|| {
            lock(&self.state).owed += 1;
            (0, 0, 0)
        })
    }

    fn cursor_pending(&self) -> bool {
        false
    }

    fn cursor_republish(&self) -> Option<Slot> {
        None
    }

    fn cursor_changed(&self) {}

    fn frame(&self, _slot: usize, pts_ns: u64) -> Result<CapturedFrame, Fail> {
        Ok(CapturedFrame {
            width: 16,
            height: 16,
            pts_ns,
            format: PixelFormat::Bgrx,
            payload: FramePayload::Pixelless,
            cursor: None,
            provenance: Default::default(),
        })
    }

    fn release(&self, _slot: usize) {
        let mut st = lock(&self.state);
        for i in 0..au::AU_SLOTS as usize {
            let fresh = st.seen & (1 << i) == 0;
            if fresh && self.session.section.slot_state(i).load(Ordering::Acquire) == au::PUBLISHED
            {
                let wire_seq = self.mem.slot_word(i, offset_of!(AuSlot, wire_seq));
                let flags = self.mem.slot_word(i, offset_of!(AuSlot, flags));
                st.aus.push((wire_seq, flags));
                if self.frees {
                    let state = self.session.section.slot_state(i);
                    state.store(au::FREE, Ordering::Release);
                } else {
                    st.seen |= 1 << i;
                }
            }
        }
        st.owed -= 1;
        if st.script.is_empty() && st.owed == 0 {
            signal(self.stop);
        }
    }

    fn event(&self) -> RawHandle {
        raw(self.wake)
    }

    fn queued(&self) -> usize {
        lock(&self.state).script.len()
    }

    fn drop_one(&self) -> u64 {
        0
    }
}

/// Run `script` to its end, or until the loop leaves on its own. Returns what the host read
/// and how many frames the loop took.
fn run(
    mem: &Arc<Mem>,
    session: &EncodeSession,
    enc: impl Encoder + 'static,
    script: Vec<Step>,
    frees: bool,
) -> (Vec<(u32, u32)>, u64) {
    drive(mem, session, enc, script, frees, true)
}

/// [`run`] on a thread that is `live`, or on one its successor detached.
fn drive(
    mem: &Arc<Mem>,
    session: &EncodeSession,
    enc: impl Encoder + 'static,
    script: Vec<Step>,
    frees: bool,
    live: bool,
) -> (Vec<(u32, u32)>, u64) {
    let pool = ScriptedPool::new(mem, session, script, frees);
    let live = AtomicBool::new(live);
    by_hand(enc, &pool, &live).run();
    let st = lock(&pool.state);
    (st.aus.clone(), st.taken)
}

/// A loop over `pool` that no thread runs: the test takes its steps.
fn by_hand<'a>(
    enc: impl Encoder + 'static,
    pool: &'a ScriptedPool<'a>,
    live: &'a AtomicBool,
) -> Drive<'a> {
    let rates = Rates::off_panel(1000, 1_000_000);
    let stop = raw(pool.stop);
    Drive::new(
        Box::new(enc),
        pool,
        pool.session,
        stop,
        live,
        rates,
        0,
        None,
    )
}

/// A [`FakeEncoder`] that logs its submits, polls, resets and widen asks as `s`, `p`, `r` and
/// `w`, and misbehaves as told.
struct Scripted {
    inner: FakeEncoder,
    log: Arc<Mutex<String>>,
    polls: u32,
    /// Whether the `n`th poll, from one, fails.
    bad_poll: fn(u32) -> bool,
    /// The poll whose access unit is larger than the heap.
    huge_poll: u32,
    /// Gives out no access unit until it is reset.
    silent: bool,
    at_submit: bool,
    full: bool,
    /// Has an idle engine to add, between two frames.
    widens: bool,
    /// Frames submitted whose access unit is not out.
    owed: u32,
}

fn scripted() -> (Scripted, Arc<Mutex<String>>) {
    let log = Arc::new(Mutex::new(String::new()));
    let enc = Scripted {
        inner: FakeEncoder::new(WAVE),
        log: log.clone(),
        polls: 0,
        bad_poll: |_| false,
        huge_poll: 0,
        silent: false,
        at_submit: false,
        full: false,
        widens: false,
        owed: 0,
    };
    (enc, log)
}

impl Encoder for Scripted {
    fn submit(&mut self, frame: &CapturedFrame) -> anyhow::Result<()> {
        self.inner.submit(frame)
    }

    fn submit_indexed(&mut self, frame: &CapturedFrame, wire_index: u32) -> anyhow::Result<()> {
        lock(&self.log).push('s');
        self.owed += 1;
        self.inner.submit_indexed(frame, wire_index)
    }

    fn widen(&mut self) -> Widened {
        lock(&self.log).push('w');
        match (self.widens, self.owed) {
            (false, _) => Widened::No,
            (true, 0) => Widened::Yes,
            (true, _) => Widened::NotYet,
        }
    }

    fn can_submit(&self) -> bool {
        !self.full
    }

    fn complete_at_submit(&self) -> bool {
        self.at_submit
    }

    fn request_keyframe(&mut self) {
        self.inner.request_keyframe();
    }

    fn poll(&mut self) -> anyhow::Result<Option<EncodedFrame>> {
        lock(&self.log).push('p');
        self.polls += 1;
        anyhow::ensure!(!(self.bad_poll)(self.polls), "scripted poll failure");
        if self.silent {
            return Ok(None);
        }
        let mut au = self.inner.poll()?;
        self.owed -= u32::from(au.is_some());
        if let Some(au) = &mut au
            && self.polls == self.huge_poll
        {
            au.data = vec![0; au::HEAP_MIN_BYTES as usize + 1];
        }
        Ok(au)
    }

    fn reset(&mut self) -> bool {
        lock(&self.log).push('r');
        self.silent = false;
        self.inner.reset()
    }

    fn flush(&mut self) -> anyhow::Result<()> {
        Ok(())
    }
}

/// A three-frame wave the driver owns, as NVENC's is.
const WAVE: RecoveryPolicy = RecoveryPolicy {
    cycle: Some(3),
    mid_wave: MidWave::Queue,
    abandons: false,
};
const WHOLE: u32 = au::AU_FIRST | au::AU_LAST;
const KEY: u32 = WHOLE | au::AU_KEYFRAME;
const POINT: u32 = WHOLE | au::AU_RECOVERY_POINT;
const CLOSE: u32 = POINT | au::AU_RECOVERY_CLOSE;

fn frames(n: usize) -> Vec<Step> {
    (0..n).map(|_| Step::Frame).collect()
}

/// A loss with no anchor starts a wave, and one reported while it runs spoils it: the first
/// close reaches the section unmarked, and the wave queued behind it carries both marks.
#[test]
fn a_loss_during_a_wave_is_published_as_a_queued_wave() {
    let mem = Mem::new();
    let session = session(&mem, 100);
    let mut script = frames(2);
    script.push(Step::Ctl(Ctl::InvalidateRefFrames(100, 101)));
    script.extend(frames(2));
    script.push(Step::Ctl(Ctl::InvalidateRefFrames(100, 103)));
    script.extend(frames(5));
    let (aus, taken) = run(&mem, &session, FakeEncoder::new(WAVE), script, true);
    assert_eq!(taken, 9);
    assert_eq!(
        aus,
        [
            (100, KEY),
            (101, WHOLE),
            (102, POINT),
            (103, WHOLE),
            (104, WHOLE),
            (105, POINT),
            (106, WHOLE),
            (107, CLOSE),
            (108, WHOLE),
        ]
    );
    assert_eq!(
        mem.word(offset_of!(AuHeader, encoder_state)),
        au::ENCODER_ENCODING
    );
}

/// A floor the host stores in the header cell reaches the encoder with no ctl queued: the
/// frames after the IDR reference the confirmed one. The session stamps that it reads the
/// cells before any thread runs.
#[test]
fn a_floor_in_the_header_cell_reaches_the_encoder() {
    let mem = Mem::new();
    let session = session(&mem, 100);
    assert_eq!(mem.word(offset_of!(AuHeader, reads_ack_cells)), 1);
    let floor = au::ack_cell(Some((100, 0)));
    mem.words64[offset_of!(AuHeader, reference_floor) / 8].store(floor, Ordering::Relaxed);
    let (aus, _) = run(&mem, &session, FakeEncoder::new(WAVE), frames(3), true);
    let acked = WHOLE | au::AU_RECOVERY_ANCHOR;
    assert_eq!(aus, [(100, KEY), (101, acked), (102, acked)]);
}

/// An RFI picks its anchor against the floor stored before it, as the ctl path ordered them.
/// This floor confirms none of the frames before the loss, so no anchor is left and a wave
/// starts. Read after the RFI, the same floor would leave 102 as the anchor.
#[test]
fn an_rfi_sees_the_floor_stored_before_it() {
    let mem = Mem::new();
    let session = session(&mem, 100);
    let mut script = frames(4);
    script.push(Step::CellThen(
        offset_of!(AuHeader, reference_floor),
        au::ack_cell(Some((110, 0))),
        Ctl::InvalidateRefFrames(103, 103),
    ));
    script.extend(frames(1));
    let (aus, _) = run(&mem, &session, FakeEncoder::new(WAVE), script, true);
    assert_eq!(aus.len(), 5);
    assert_eq!(
        aus[4],
        (104, POINT),
        "a wave, not an anchor the floor rules out"
    );
}

/// A detached thread back from its wedge owns nothing: it leaves at the loop top, and the op
/// queued meanwhile stays for the thread that replaced it.
#[test]
fn a_detached_thread_drains_no_mailbox() {
    let mem = Mem::new();
    let session = session(&mem, 100);
    session.push_ctl(Ctl::RequestKeyframe);
    let (aus, taken) = drive(
        &mem,
        &session,
        FakeEncoder::new(WAVE),
        frames(2),
        true,
        false,
    );
    assert!(aus.is_empty());
    assert_eq!(taken, 0);
    assert_eq!(
        session.take_ctl().len(),
        1,
        "the keyframe request is the successor's"
    );
}

/// A reset reopens at the rate and with the HDR metadata the host last set, not with the ones
/// the session was asked for.
#[test]
fn a_reset_reopens_with_what_was_last_applied() {
    let mem = Mem::new();
    let mut s = session(&mem, 0);
    s.request.bitrate_kbps = 16_000;
    assert_eq!(s.open_request().bitrate_kbps, 16_000, "nothing applied yet");
    s.section
        .store_u32(offset_of!(AuHeader, applied_bitrate_kbps), 93_262);
    assert_eq!(s.open_request().bitrate_kbps, 93_262);

    s.push_ctl(Ctl::SetHdrMeta([7; 28]));
    assert_eq!(s.open_request().hdr_meta, [7; 28]);
}

/// The host's reset: the thread stops, the session rebases, a fresh encoder starts. The old
/// slots are freed and the next stream opens with an IDR on the new base.
#[test]
fn a_reset_frees_the_slots_and_restamps_from_the_new_base() {
    let mem = Mem::new();
    let session = session(&mem, 100);
    let (aus, _) = run(&mem, &session, FakeEncoder::new(WAVE), frames(3), false);
    assert_eq!(aus, [(100, KEY), (101, WHOLE), (102, WHOLE)]);
    assert_eq!(mem.published(), 3);

    session.rebase(500);
    assert_eq!(mem.published(), 0);
    assert_eq!(mem.word(offset_of!(AuHeader, wire_seq_base)), 500);
    let (aus, _) = run(&mem, &session, FakeEncoder::new(WAVE), frames(2), false);
    assert_eq!(aus, [(500, KEY), (501, WHOLE)]);
}

/// A slot the host is still copying out across a reset keeps its bytes: the next stream's
/// first access unit lands past them, not at the heap's start.
#[test]
fn a_reset_places_past_a_slot_the_host_still_reads() {
    let mem = Mem::new();
    let session = session(&mem, 100);
    run(&mem, &session, FakeEncoder::new(WAVE), frames(3), false);
    let held = session.section.slot(0);
    assert_eq!(held.offset, au::HEAP_OFFSET as u32);
    let taken = session.section.slot_state(0).compare_exchange(
        au::PUBLISHED,
        au::READING,
        Ordering::AcqRel,
        Ordering::Acquire,
    );
    assert_eq!(taken, Ok(au::PUBLISHED));

    session.rebase(500);
    let (aus, _) = run(&mem, &session, FakeEncoder::new(WAVE), frames(2), false);
    assert_eq!(aus, [(500, KEY), (501, WHOLE)]);
    let idr = (0..au::AU_SLOTS as usize)
        .map(|i| session.section.slot(i))
        .find(|s| s.state == au::PUBLISHED && s.wire_seq == 500)
        .expect("the IDR's slot");
    println!("held {}..+{}, IDR at {}", held.offset, held.len, idr.offset);
    assert!(idr.offset >= held.offset + held.len, "IDR over held bytes");
}

/// A terminal submit error ends the thread on the first submit. Any other one resets the
/// backend and tries again, until [`MAX_RESETS`] in a row brought no access unit. Both leave the
/// encoder marked wedged.
#[test]
fn a_backend_no_reset_brings_back_ends_the_thread() {
    for (terminal, calls) in [(true, "s"), (false, "srsrsrsrs")] {
        let mem = Mem::new();
        let session = session(&mem, 100);
        let (mut enc, log) = scripted();
        (enc.inner.fail_submits, enc.inner.fail_terminal) = (u32::MAX, terminal);
        let (aus, _) = run(&mem, &session, enc, frames(20), true);
        assert_eq!(*lock(&log), calls, "terminal: {terminal}");
        assert!(aus.is_empty());
        assert_eq!(
            mem.word(offset_of!(AuHeader, encoder_state)),
            au::ENCODER_WEDGED
        );
    }
    assert_eq!("srsrsrsrs".matches('r').count(), MAX_RESETS as usize);
}

/// A failed poll resets the backend and the stream goes on in the same thread. The two frames in
/// flight keep their indexes, so the client sees 101 and 102 missing, and the next access unit
/// is an IDR.
#[test]
fn a_failed_poll_resets_in_place_and_spends_the_indexes() {
    let mem = Mem::new();
    let session = session(&mem, 100);
    let (mut enc, log) = scripted();
    enc.bad_poll = |n| n == 2;
    let (aus, _) = run(&mem, &session, enc, frames(5), true);
    assert_eq!(*lock(&log), "sspsprsspp");
    assert_eq!(aus, [(100, KEY), (103, KEY), (104, WHOLE)]);
    assert_eq!(
        mem.word(offset_of!(AuHeader, encoder_state)),
        au::ENCODER_ENCODING
    );
}

/// An access unit refills the budget: a backend that fails every second poll is reset more than
/// [`MAX_RESETS`] times and still encodes.
#[test]
fn an_access_unit_refills_the_reset_budget() {
    let mem = Mem::new();
    let session = session(&mem, 100);
    let (mut enc, log) = scripted();
    enc.bad_poll = |n| n % 2 == 0;
    let (aus, taken) = run(&mem, &session, enc, frames(30), true);
    assert_eq!(taken, 30);
    assert!(lock(&log).matches('r').count() > MAX_RESETS as usize);
    assert!(aus.len() >= 10, "{aus:?}");
}

/// A backend that owes an access unit for [`WEDGE_AFTER`] and reports no error is reset too.
#[test]
fn a_silent_backend_is_reset() {
    let mem = Mem::new();
    let session = session(&mem, 100);
    let pool = ScriptedPool::new(&mem, &session, frames(3), true);
    let live = AtomicBool::new(true);
    let (mut enc, log) = scripted();
    enc.silent = true;
    let mut drive = by_hand(enc, &pool, &live);
    let first = drive.take_next().expect("a frame");
    assert!(drive.submit_one(first));
    drive.owed_since = Instant::now().checked_sub(WEDGE_AFTER * 2);
    drive.run();
    drop(drive);
    assert_eq!(*lock(&log), "ssprsp");
    assert_eq!(lock(&pool.state).aus, [(102, KEY)]);
}

/// The first reset submits again at once and says OPEN. The next one without an access unit
/// between them says WEDGED through a pause, which the park's timer ends.
#[test]
fn a_second_reset_in_a_row_pauses() {
    let mem = Mem::new();
    let session = session(&mem, 100);
    let pool = ScriptedPool::new(&mem, &session, frames(1), true);
    let live = AtomicBool::new(true);
    let mut drive = by_hand(scripted().0, &pool, &live);
    let state = || mem.word(offset_of!(AuHeader, encoder_state));
    assert!(drive.repair("one"));
    assert_eq!((drive.reset_pause(), state()), (None, au::ENCODER_OPEN));
    assert!(drive.repair("two"));
    assert_eq!(state(), au::ENCODER_WEDGED);
    let due = drive.timer_due();
    assert!(
        due.is_some_and(|d| !d.is_zero() && d <= RESET_PAUSE),
        "{due:?}"
    );
    // A thread its side has let go of touches the backend no more.
    live.store(false, Ordering::Release);
    assert!(!drive.repair("detached"));
}

/// An access unit too large for the heap is dropped with its index. The one after it keeps the
/// index its encoder was given.
#[test]
fn a_dropped_access_unit_spends_its_index() {
    let mem = Mem::new();
    let session = session(&mem, 100);
    let (mut enc, _) = scripted();
    enc.huge_poll = 1;
    let (aus, _) = run(&mem, &session, enc, frames(4), true);
    assert_eq!(aus, [(101, WHOLE), (102, KEY), (103, WHOLE)]);
}

/// A finished access unit leaves before the next submit where that submit would block: on a
/// backend that encodes inside `submit`, or on one with no room. Every other backend is kept fed.
#[test]
fn a_submit_that_blocks_waits_for_the_publish() {
    for (at_submit, full, calls) in [
        (false, false, "sspp"),
        (true, false, "spsp"),
        (false, true, "spsp"),
    ] {
        let mem = Mem::new();
        let session = session(&mem, 100);
        let (mut enc, log) = scripted();
        (enc.at_submit, enc.full) = (at_submit, full);
        run(&mem, &session, enc, frames(2), true);
        assert_eq!(*lock(&log), calls, "at submit: {at_submit}, full: {full}");
    }
}

/// Access units that outlast the frame period, net of the rest, make the encoder's idle engine
/// due. An encoder with one gets no frame until its owed units are out and it took the engine.
/// One without is asked once and kept fed.
#[test]
fn a_slow_encoder_is_asked_for_its_idle_engine_between_frames() {
    for (widens, calls) in [(true, "sswpwpwsspp"), (false, "sswpspspp")] {
        let mem = Mem::new();
        let session = session(&mem, 100);
        let pool = ScriptedPool::new(&mem, &session, frames(4), true);
        let live = AtomicBool::new(true);
        let (mut enc, log) = scripted();
        enc.widens = widens;
        let mut drive = by_hand(enc, &pool, &live);
        for _ in 0..2 {
            let frame = drive.take_next().expect("a scripted frame");
            assert!(drive.submit_one(frame));
        }
        for _ in 0..drive.behind_line * 3 {
            drive.note_behind(true);
            drive.note_behind(false);
        }
        assert!(drive.widen == Ask::Idle, "as many on time as late");
        for _ in 0..drive.behind_line {
            drive.note_behind(true);
        }
        assert!(drive.widen == Ask::Due);
        drive.run();
        assert_eq!(*lock(&log), calls, "widens: {widens}");
    }
}

/// A frame taken for a recovery ask and then lost leaves the ask standing, whether the section
/// had no room or the backend refused the frame. A still desktop composes nothing to carry it.
#[test]
fn a_lost_frame_leaves_the_recovery_ask_standing() {
    for refused in [false, true] {
        let mem = Mem::new();
        let session = session(&mem, 100);
        let mut pool = ScriptedPool::new(&mem, &session, Vec::new(), true);
        pool.stash = true;
        let live = AtomicBool::new(true);
        let (mut enc, log) = scripted();
        enc.inner.fail_submits = u32::from(refused);
        if !refused {
            for i in 0..au::AU_SLOTS as usize {
                let state = session.section.slot_state(i);
                state.store(au::READING, Ordering::Release);
            }
        }
        let mut drive = by_hand(enc, &pool, &live);
        drive.want_republish = true;
        let ask = drive.take_next().expect("the stash");
        assert!(!drive.want_republish, "the frame carries the ask");
        assert!(drive.submit_one(ask));
        assert_eq!(*lock(&log), if refused { "s" } else { "" });
        assert!(drive.want_republish, "refused: {refused}");
    }
}

/// A panel at a multiple of the stream's rate hands the stream its fraction. A whole panel, or
/// one the stream does not divide, leaves the whole rate.
#[test]
fn a_stream_takes_its_fraction_from_the_panel() {
    for (fps, panel_mhz, fps_mhz) in [
        (60, 59_940, 59_940),
        (60, 119_880, 59_940),
        (120, 119_880, 119_880),
        (60, 60_000, 60_000),
        (60, 120_000, 60_000),
        (60, 143_856, 60_000),
        (120, 59_940, 120_000),
    ] {
        let rates = Rates::off_panel(fps, panel_mhz);
        assert_eq!(
            (rates.fps_mhz, rates.panel_mhz),
            (fps_mhz, panel_mhz),
            "{fps} {panel_mhz}"
        );
    }
}

/// A recovery ask re-encodes the stash at once. One more inside the window waits, stays owed,
/// and the timer wakes the loop when the window ends.
#[test]
fn a_recovery_storm_republishes_once_a_window() {
    let mem = Mem::new();
    let session = session(&mem, 100);
    let mut pool = ScriptedPool::new(&mem, &session, Vec::new(), true);
    pool.stash = true;
    let live = AtomicBool::new(true);
    let mut drive = by_hand(FakeEncoder::new(WAVE), &pool, &live);
    drive.want_republish = true;
    assert!(
        drive.take_next().is_some(),
        "the first ask re-encodes the stash"
    );
    drive.want_republish = true;
    assert!(drive.take_next().is_none(), "the second waits");
    assert!(drive.want_republish, "and stays owed");
    let due = drive.timer_due();
    assert!(
        due.is_some_and(|d| !d.is_zero() && d <= REPUBLISH_EVERY),
        "{due:?}"
    );
}
