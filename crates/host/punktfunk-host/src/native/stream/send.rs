//! The send thread: sealed access units out of the encode loop and onto the wire.
//!
//! [`send_loop`] owns the socket side — chunking under `send_pacing`, NACK resends, and the
//! 2 s [`SendStats`] sample. The encode loop hands it [`SendMsg`]s and never blocks on a
//! write. [`reconfig_allowed`], the mid-stream `Reconfigure` gate, lives here too.

use super::recovery::ResendRing;
use super::*;
use crate::native::bitrate::apply_fec_target;
use crate::session_status::unpack_mode;
use punktfunk_core::abr::record::Sent;

/// The AU-level fields of one encoded AU: the same on its whole-AU message and on every
/// chunk of a streamed one.
#[derive(Clone, Copy)]
pub(super) struct AuMeta {
    pub(super) capture_ns: u64,
    pub(super) flags: u32,
    /// [`super::state::Live::epoch`] when this AU was encoded.
    pub(super) epoch: u8,
    /// The video stream it rides ([`punktfunk_core::packet::screen_stream`]): 0 the first
    /// screen's, whose AUs alone the NACK ring, host timing and the perf window see.
    pub(super) stream: u8,
    /// Predicted at submit as `au_seq + inflight`; stamped on the wire so RFI stays 1:1 across rebuilds.
    pub(super) frame_index: u32,
    pub(super) encode_us: u32,
    /// Delivery→submit age (µs). 0 for repeats/tail. Wire pts anchors at the same delivery stamp.
    pub(super) queue_us: u32,
    /// `cap_us` = `try_latest`; `submit_us` = encode launch; `wait_us` = lock_bitstream.
    /// Synchronous backends (PyroWave) put the whole encode in `submit_us` — `wait_us` reads ~0.
    pub(super) cap_us: u32,
    pub(super) submit_us: u32,
    pub(super) wait_us: u32,
    /// What the headroom was shown of this AU, on its last chunk. `None`: it was shown nothing.
    pub(super) service_us: Option<u32>,
    /// The encoder still had the frame before when it took this one.
    pub(super) held: bool,
    /// The AU's average quantizer, on its last chunk ([`Sent::qp`]).
    pub(super) qp: Option<u8>,
    pub(super) repeat: bool,
    /// Trust this, not a re-read of `is_armed()`: a capture that arms mid-flight must not fold
    /// zeroed splits into the first window's percentiles.
    pub(super) was_measured: bool,
    /// The Windows driver encoded this AU; `queue_us`/`encode_us` are then its own stages.
    pub(super) driver: Option<crate::stats_recorder::DriverSample>,
}

/// One encoded AU handed to the send thread. Encode of N+1 overlaps transmit of N.
pub(super) struct FrameMsg {
    pub(super) data: Vec<u8>,
    pub(super) meta: AuMeta,
}

/// Whole AU, one slice-boundary chunk of a streamed AU (seal/pace while the encoder still
/// runs), a doorbell for the NACKs waiting in [`ResendAsks`], or the ask for a train after a
/// pause ([`super::train::again`]).
pub(super) enum SendMsg {
    Frame(FrameMsg),
    Chunk(ChunkMsg),
    Resend,
    Train,
}

/// The client's NACKs for the send thread, which sends them before its next message: one per
/// frame, the newest ask replacing an older one. Past the ring's `RESEND_FRAMES` frames the
/// oldest goes.
#[derive(Default)]
pub(super) struct ResendAsks(std::sync::Mutex<std::collections::VecDeque<(u32, Vec<u16>)>>);

impl ResendAsks {
    /// Queue frame `frame`'s ask. `true` when the queue was empty and the loop needs a ring.
    fn push(&self, frame: u32, shards: Vec<u16>) -> bool {
        let mut q = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let ring = q.is_empty();
        q.retain(|(f, _)| *f != frame);
        if q.len() >= super::recovery::RESEND_FRAMES {
            q.pop_front();
        }
        q.push_back((frame, shards));
        ring
    }

    fn take(&self) -> Option<(u32, Vec<u16>)> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).pop_front()
    }
}

/// The control task's NACK hook for the send thread `frame_tx` feeds, and the queue it fills
/// for that thread's [`send_loop`]. A ring that finds the channel full is dropped: the loop is
/// busy and drains the queue before its next message. `false` once the thread is gone.
pub(super) fn resend_hook(
    frame_tx: &Arc<std::sync::mpsc::SyncSender<SendMsg>>,
) -> (crate::native::wiring::ResendFn, Arc<ResendAsks>) {
    let asks = Arc::new(ResendAsks::default());
    let (tx, queue) = (Arc::downgrade(frame_tx), asks.clone());
    let hook: crate::native::wiring::ResendFn = Box::new(move |frame, shards| {
        let Some(tx) = tx.upgrade() else {
            return false;
        };
        if queue.push(frame, shards) {
            let _ = tx.try_send(SendMsg::Resend);
        }
        true
    });
    (hook, asks)
}

/// One encoder chunk of a streamed AU. Splits matter on `last`.
pub(super) struct ChunkMsg {
    pub(super) data: Vec<u8>,
    pub(super) first: bool,
    pub(super) last: bool,
    pub(super) meta: AuMeta,
}

impl ChunkMsg {
    /// A whole AU in one chunk goes out as a [`SendMsg::Frame`]: that sealer sends after one
    /// seal chunk and computes parity beside the paced data. The streamed one seals the
    /// whole chunk before its first packet.
    pub(super) fn into_msg(self) -> SendMsg {
        if self.first && self.last {
            SendMsg::Frame(FrameMsg {
                data: self.data,
                meta: self.meta,
            })
        } else {
            SendMsg::Chunk(self)
        }
    }
}

/// Open at `first`, seal+pace completed FEC blocks, close at `last`. `None` mid-AU. One
/// frame on the pacer from the first chunk to the last. A sealed chunk's buffer goes back to
/// `au_pool`.
fn handle_chunk(
    session: &mut Session,
    open: &mut Option<punktfunk_core::packet::StreamedAu>,
    c: ChunkMsg,
    slice_wire: bool,
    pacer: &mut crate::send_pacing::Pacer,
    ring: &mut ResendRing,
) -> Result<Option<(AuMeta, PaceStat)>> {
    let m = c.meta;
    if c.first {
        // USER_FLAG_SLICE_STREAM only toward a client that negotiated streamed AUs AND multi-slice.
        let flags = m.flags
            | if slice_wire {
                punktfunk_core::packet::USER_FLAG_SLICE_STREAM
            } else {
                0
            }
            | if m.repeat {
                punktfunk_core::packet::USER_FLAG_REPEAT
            } else {
                0
            };
        *open = Some(
            session
                .begin_streamed_frame_at(m.capture_ns, flags, m.frame_index)
                .map_err(|e| anyhow!("begin_streamed_frame: {e:?}"))?,
        );
        pacer.begin(0);
        let (pace_kbps, bitrate_kbps) = pacer.rates_kbps();
        session.note_rates(pace_kbps, bitrate_kbps);
        session.drain_plaintext(|_| {});
        ring.begin(m.frame_index);
    }
    let Some(au) = open.as_mut() else {
        return Err(anyhow!(
            "streamed chunk without an open AU (encode-loop bug)"
        ));
    };
    // Chunked poll returns per-slice; the AU's flag gates whether the sealer cuts a block there.
    let wires = session
        .seal_streamed_chunk(au, &c.data, true)
        .map_err(|e| anyhow!("seal_streamed_chunk: {e:?}"))?;
    // Sealed: the bytes are in the wires, so the buffer goes back for the encoder's next AU.
    pf_encode::au_pool::give(c.data);
    session.drain_plaintext(|p| ring.note(p));
    if !wires.is_empty() {
        pace_sealed(session, wires, pacer)?;
    }
    if !c.last {
        return Ok(None);
    }
    let au = open.take().expect("checked above");
    let tail = session
        .seal_streamed_finish(au)
        .map_err(|e| anyhow!("seal_streamed_finish: {e:?}"))?;
    session.drain_plaintext(|p| ring.note(p));
    pace_sealed(session, tail, pacer)?;
    let (stat, sock_ns) = pacer.finish();
    session.note_sock_ns(sock_ns);
    Ok(Some((m, stat)))
}

/// One 2 s window of per-AU send timings, read by the perf line and the stats recorder.
#[derive(Default)]
struct PerfWindow {
    encode_us: Vec<u32>,
    pace_us: Vec<u32>,
    /// Capture → fully sent; probes excluded.
    host_us: Vec<u32>,
    cap_us: Vec<u32>,
    submit_us: Vec<u32>,
    wait_us: Vec<u32>,
    queue_us: Vec<u32>,
    driver: crate::stats_recorder::DriverStages,
    paced: u64,
    immediate: u64,
    new: u64,
    repeats: u64,
}

impl PerfWindow {
    fn record(&mut self, m: &AuMeta, stat: &PaceStat, host_us: Option<u32>) {
        self.encode_us.push(m.encode_us);
        self.pace_us.push(stat.spread_us);
        self.host_us.extend(host_us);
        if m.was_measured {
            match m.driver {
                Some(d) => self.driver.note(d),
                None => {
                    self.cap_us.push(m.cap_us);
                    self.submit_us.push(m.submit_us);
                    if !m.repeat {
                        self.queue_us.push(m.queue_us);
                    }
                }
            }
            self.wait_us.push(m.wait_us);
        }
        if m.repeat {
            self.repeats += 1;
        } else {
            self.new += 1;
        }
        if stat.paced {
            self.paced += 1;
        } else {
            self.immediate += 1;
        }
    }

    /// The recorder's stages: the driver path's own, then the copy and the send; else the
    /// host's.
    fn stages(&mut self) -> Vec<crate::stats_recorder::StageTiming> {
        use crate::stats_recorder::stage;
        match self.driver.stages() {
            Some(mut s) => {
                s.extend([
                    stage("copy", &mut self.wait_us),
                    stage("send", &mut self.pace_us),
                ]);
                s
            }
            None => vec![
                stage("queue", &mut self.queue_us),
                stage("capture", &mut self.cap_us),
                stage("submit", &mut self.submit_us),
                stage("encode", &mut self.wait_us),
                stage("send", &mut self.pace_us),
            ],
        }
    }

    /// Capture → sent `(p50, p99)`; `None` when no AU went out.
    fn host(&mut self) -> Option<(f32, f32)> {
        (!self.host_us.is_empty()).then(|| {
            (
                percentile(&mut self.host_us, 0.50) as f32,
                percentile(&mut self.host_us, 0.99) as f32,
            )
        })
    }
}

/// 0xCF, stamped against the same capture anchor the wire pts carries. On the driver, queue
/// is its pool wait and encode its encode; the client's residual is hand-off, copy and seal.
/// `ready_us` is Sunshine's span, `0` on a repeat.
fn send_host_timing(
    tc: &crate::native::link::SessionLink,
    m: &AuMeta,
    stat: &PaceStat,
    host_us: u32,
    ready_us: u32,
) {
    let t = punktfunk_core::quic::HostTiming {
        pts_ns: m.capture_ns,
        host_us,
        stages: Some(punktfunk_core::quic::HostStages {
            queue_us: m.queue_us,
            encode_us: m.encode_us,
            pace_us: stat.spread_us,
        }),
        ready_us: Some(ready_us),
    };
    let _ = tc.send_datagram(punktfunk_core::quic::encode_host_timing_datagram(&t));
}

/// Inputs the send thread needs for the 2 s web-console sample.
pub(super) struct SendStats {
    pub(super) rec: Arc<StatsRecorder>,
    /// Packed w:16|h:16|hz:16. Capture thread updates it on a mid-stream mode switch.
    pub(super) mode: Arc<AtomicU64>,
    pub(super) codec: &'static str,
    pub(super) client: String,
    pub(super) plane: crate::events::Plane,
    pub(super) bitrate_kbps: Arc<AtomicU32>,
    /// The link rate the client reports (kbps); `0` = no report yet.
    pub(super) link_kbps: Arc<AtomicU32>,
    /// Both ends' ports: the floor under a silent client and the hard ceiling.
    pub(super) ports: crate::send_pacing::Ports,
    /// An explicit-rate PyroWave stream: its pinned rate says nothing about the link, so the
    /// link the client proved is a hard ceiling too ([`crate::send_pacing::pinned_wall`]).
    pub(super) link_paced: bool,
    /// [`crate::native::wiring::SessionShared::refuted`]: once raised, the pacer caps an
    /// unmeasured link.
    pub(super) refuted: Arc<crate::send_pacing::Refutation>,
    /// The shape the client asked for (`Shape as u8`). `PUNKTFUNK_DELIVERY` overrides it.
    pub(super) shape: Arc<std::sync::atomic::AtomicU8>,
    pub(super) bringup: Arc<crate::bringup::Trace>,
    /// Data-socket clone for the kernel-queue probe behind the `wire egress` line.
    pub(super) wire_sock: Option<std::net::UdpSocket>,
    /// Frames the Windows driver dropped at its pool, session-cumulative. Written by the
    /// encode thread from the driver's telemetry; stays 0 off the driver.
    pub(super) driver_dropped: Arc<AtomicU64>,
    /// The encode loop's `keyframe_left`, stamped when a keyframe's last packet leaves.
    pub(super) keyframe_left: Arc<std::sync::Mutex<Option<std::time::Instant>>>,
    /// Sealed wire bytes go here after every turn of the loop; the control task diffs them into
    /// the per-minute `link health` line's `egress_mbps` and the shared-path share window.
    pub(super) counters: Arc<crate::session_status::SessionCounters>,
    /// Gets the first screen's frames: how each left and what it waited for.
    pub(super) record: Option<crate::native::abr::Recorder>,
    /// The pace the host's rule decided, where it decides.
    pub(super) decided: Option<Arc<crate::native::abr::Decided>>,
}

/// Whether this session may accept a mid-stream `Reconfigure`.
///
/// Off on a display whose mode is fixed ([`mode_is_fixed`](crate::native::caps::mode_is_fixed)),
/// a per-client-mode identity (the mode is part of the slot key, so a resize is a different
/// display), and a `shared` display, a monitor mirror
/// (`design/per-monitor-portal-capture.md`), whose mode belongs to someone else. The client
/// scales. A `mode_conflict: join` session is asked at each switch instead.
pub(crate) fn reconfig_allowed(mode_fixed: bool, per_client_mode: bool, shared: bool) -> bool {
    !mode_fixed && !per_client_mode && !shared
}

/// The send loop's idle tick: with no AU in hand it still revisits `stop`, the FEC target and
/// the 2 s stats window. The encode loop's hand-off re-reads its flags on the same tick.
const IDLE_TICK: std::time::Duration = std::time::Duration::from_millis(50);

/// How long after a frame the packet that follows it leaves. By then the frame's last packets
/// are on the air: a packet queued with them rides in their radio frame and is held with them.
const FOLLOW_AFTER: std::time::Duration = std::time::Duration::from_micros(400);

/// 40 idle ticks. A paced AU is a few ms and the final probe report one more; past this the
/// socket write is stuck, and the thread is left to it rather than holding the session's end.
pub(super) const SEND_JOIN_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// The send thread and a strong sender to it; the session's screen set holds the others.
/// A client's NACK reaches the thread through a weak sender, so dropping them all ends the
/// loop; the drop then waits for the thread, so a summary built after it holds every counter
/// the thread writes.
pub(super) struct SendThread {
    tx: Option<Arc<std::sync::mpsc::SyncSender<SendMsg>>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl SendThread {
    pub(super) fn new(
        tx: Arc<std::sync::mpsc::SyncSender<SendMsg>>,
        thread: std::thread::JoinHandle<()>,
    ) -> Self {
        SendThread {
            tx: Some(tx),
            thread: Some(thread),
        }
    }

    /// Queue `msg`, waiting while the queue is full and asking `give_up` every idle tick.
    /// `false` once the thread is gone or `give_up` says so: either way the AU is dropped
    /// and the caller is leaving. A full queue is retried every millisecond: a slot frees
    /// after one paced send, so the wait past it is under a millisecond.
    pub(super) fn send(&self, msg: SendMsg, mut give_up: impl FnMut() -> bool) -> bool {
        use std::sync::mpsc::TrySendError;
        const FULL_RETRY: std::time::Duration = std::time::Duration::from_millis(1);
        let Some(tx) = self.tx.as_ref() else {
            return false;
        };
        let mut msg = msg;
        let mut asked = std::time::Instant::now();
        loop {
            match tx.try_send(msg) {
                Ok(()) => return true,
                Err(TrySendError::Disconnected(_)) => return false,
                Err(TrySendError::Full(back)) => {
                    if asked.elapsed() >= IDLE_TICK {
                        if give_up() {
                            return false;
                        }
                        asked = std::time::Instant::now();
                    }
                    msg = back;
                    std::thread::sleep(FULL_RETRY);
                }
            }
        }
    }

    /// Close the channel and wait for the thread, at most [`SEND_JOIN_GRACE`]. A second call
    /// does nothing.
    pub(super) fn join(&mut self) {
        self.join_within(SEND_JOIN_GRACE);
    }

    fn join_within(&mut self, grace: std::time::Duration) {
        drop(self.tx.take());
        let Some(thread) = self.thread.take() else {
            return;
        };
        let deadline = std::time::Instant::now() + grace;
        while !thread.is_finished() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        if thread.is_finished() {
            let _ = thread.join();
        } else {
            tracing::warn!(
                grace_s = grace.as_secs(),
                "send thread still running after its channel closed — detaching it"
            );
        }
    }
}

impl Drop for SendThread {
    fn drop(&mut self) {
        self.join();
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn send_loop(
    session: Session,
    frame_rx: std::sync::mpsc::Receiver<SendMsg>,
    asks: Arc<ResendAsks>,
    probe_rx: std::sync::mpsc::Receiver<ProbeShaped>,
    probe_result_tx: tokio::sync::mpsc::UnboundedSender<ProbeResult>,
    stop: Arc<AtomicBool>,
    perf: bool,
    // Smoothed whole-AU paced-send µs. The split arbiter prices HEVC overlap from this; only this
    // thread sees a send.
    send_spread_us: Arc<AtomicU32>,
    wire_rekeys: Arc<AtomicU32>,
    slice_wire: bool,
    fec_target: Arc<AtomicU8>,
    // Applied between AUs only — a streamed AU's tiling is derived from the size it began with.
    shard_rx: std::sync::mpsc::Receiver<usize>,
    mut stats: SendStats,
    timing_conn: Option<crate::native::link::SessionLink>,
    probe_seq: bool,
) {
    let (_, _, hz) = unpack_mode(stats.mode.load(Ordering::Relaxed));
    crate::send_pacing::raise_send_thread(std::time::Duration::from_secs(1) / hz.max(1));
    // A large frame waits on the session's seal and parity lanes: they run at this priority.
    punktfunk_core::session::set_lane_boost(|| pf_frame::thread_qos::boost_thread_priority(false));
    let wire = WireLine::new(stats.wire_sock.take());
    let mut session = session;
    session.tap_plaintext(true);
    let mut lp = SendLoop {
        session,
        probe_rx,
        probe_result_tx,
        perf,
        send_spread_us,
        wire_rekeys,
        slice_wire,
        fec_target,
        shard_rx,
        timing_conn,
        probe_seq,
        pacer: crate::send_pacing::Pacer::new(stats.ports, crate::send_pacing::forced()),
        ring: ResendRing::default(),
        asks,
        link: None,
        streamed: None,
        deferred: std::collections::VecDeque::new(),
        burst: None,
        follow_due: None,
        waited: false,
        queued: false,
        perf_line: PerfLine::new(&stats),
        wire,
        stats,
    };
    apply_fec_target(&mut lp.session, &lp.fec_target);
    let (mut sending, mut behind_turn) = (false, false);
    loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        lp.service_probe();
        // Wake when the burst's next filler is due, so its rate holds while video shares the
        // loop. Mid-AU it cannot be pumped, so the idle tick stands.
        let wait = match lp.burst.as_ref() {
            Some(b) if lp.streamed.is_none() => b.next_due().min(IDLE_TICK),
            _ => IDLE_TICK,
        };
        let wait = lp.follow_due.map_or(wait, |due| {
            wait.min(due.saturating_duration_since(std::time::Instant::now()))
        });
        // A message already here after a pass that sent one came meanwhile. The host is not late
        // with it where a frame since the queue was last empty waited for another session's.
        let ready = frame_rx.try_recv();
        behind_turn = ready.is_ok() && (behind_turn || lp.pacer.turn_waited());
        lp.waited = std::mem::take(&mut sending) && ready.is_ok() && !behind_turn;
        match ready.or_else(|_| frame_rx.recv_timeout(wait)) {
            Ok(send_msg) => {
                sending = true;
                if !lp.step(send_msg) || !lp.drain_deferred() {
                    break;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
        lp.follow();
        lp.housekeeping();
    }
    // Stop, teardown, or a dead channel mid-burst: report what went out, leave nothing armed.
    if let Some(b) = lp.burst {
        let _ = lp.probe_result_tx.send(b.finish());
    }
}

/// The send thread's state across AUs: the session, the pacing inputs, the open streamed AU,
/// the live probe burst and the two periodic log lines.
struct SendLoop {
    session: Session,
    probe_rx: std::sync::mpsc::Receiver<ProbeShaped>,
    probe_result_tx: tokio::sync::mpsc::UnboundedSender<ProbeResult>,
    perf: bool,
    send_spread_us: Arc<AtomicU32>,
    wire_rekeys: Arc<AtomicU32>,
    slice_wire: bool,
    fec_target: Arc<AtomicU8>,
    shard_rx: std::sync::mpsc::Receiver<usize>,
    stats: SendStats,
    timing_conn: Option<crate::native::link::SessionLink>,
    probe_seq: bool,
    pacer: crate::send_pacing::Pacer,
    /// The last frames' plaintext, for a client's NACK.
    ring: ResendRing,
    asks: Arc<ResendAsks>,
    /// The `L` last paced at, logged when it moves.
    link: Option<crate::send_pacing::LinkRate>,
    streamed: Option<punktfunk_core::packet::StreamedAu>,
    /// Further screens' frames that came while a streamed AU was open: the pacer holds one
    /// frame from its first chunk to its last.
    deferred: std::collections::VecDeque<FrameMsg>,
    burst: Option<ProbeBurst>,
    /// When the packet that follows the last frame is due, for a client that holds frame ends.
    follow_due: Option<std::time::Instant>,
    /// The message in hand waited in the channel behind the one before it.
    waited: bool,
    /// The frame in hand did, its first message.
    queued: bool,
    perf_line: PerfLine,
    wire: WireLine,
}

/// Further-screen frames held behind one open streamed AU. A tail that never comes (an encode
/// error, a rebuild of the first screen) must not grow this, or replay seconds of stale frames.
const DEFERRED_MAX: usize = 8;

/// Hold `f` until the open streamed AU closes, dropping the oldest past [`DEFERRED_MAX`]: a
/// further screen is never resent, and its client asks a keyframe for what it lost. `true`
/// when one was dropped.
fn defer(deferred: &mut std::collections::VecDeque<FrameMsg>, f: FrameMsg) -> bool {
    let dropped = deferred.len() >= DEFERRED_MAX && deferred.pop_front().is_some();
    deferred.push_back(f);
    dropped
}

impl SendLoop {
    /// Send what [`Self::deferred`] holds once no streamed AU is open. `false` when a send
    /// failed and the stream ends.
    fn drain_deferred(&mut self) -> bool {
        while self.streamed.is_none() {
            let Some(f) = self.deferred.pop_front() else {
                break;
            };
            if !self.step(SendMsg::Frame(f)) {
                return false;
            }
        }
        true
    }

    /// Between AUs: the probe burst's next filler, or a new burst the client asked for.
    fn service_probe(&mut self) {
        // Never mid-AU: a burst spliced between streamed chunks would push the tail past its deadline.
        if self.streamed.is_none() {
            service_burst(
                &mut self.session,
                &mut self.burst,
                &self.probe_rx,
                &self.probe_result_tx,
                self.probe_seq,
            );
        }
    }

    /// After every turn: egress for the governor, the FEC target and a pending shard re-key
    /// for the next AU, then the two periodic lines.
    fn housekeeping(&mut self) {
        // The share window closes on a client delivery report, one per 750 ms
        // report window. A counter published on a 2 s clock gives that window
        // nothing twice and then 2 s of bytes, which reads as a path refusing
        // everything it was offered ([`crate::session_status::share_for`]).
        let sent = self.session.stats();
        let link = &self.stats.counters.link;
        link.publish_egress_bytes(sent.bytes_sent);
        link.publish_send_dropped(sent.packets_send_dropped);
        apply_fec_target(&mut self.session, &self.fec_target);
        if self.streamed.is_none() {
            let mut want_shard = None;
            while let Ok(s) = self.shard_rx.try_recv() {
                want_shard = Some(s);
            }
            if let Some(s) = want_shard {
                match self.session.set_shard_payload(s) {
                    Ok(()) => {
                        self.wire_rekeys.fetch_add(1, Ordering::Relaxed);
                        tracing::info!(shard_payload = s, "wire shard payload re-keyed");
                    }
                    Err(e) => tracing::warn!(shard_payload = s, error = ?e,
                        "shard re-key refused by session validation"),
                }
            }
        }
        self.wire.maybe_log(&self.session);
        self.perf_line.maybe_log(
            &mut self.session,
            &self.stats,
            self.timing_conn.as_ref(),
            self.perf,
        );
    }

    /// `R` for the next AU from the live bitrate, the client's link report, a pinned wall and
    /// the session's refutation, logged when `L` moves and once, with its evidence, when the
    /// refutation caps it. Where the host's rule decides, its pace is `R` and the rest says
    /// nothing.
    fn pace_next(&mut self) {
        use crate::send_pacing as sp;
        let stats = &self.stats;
        let bitrate_kbps = stats.bitrate_kbps.load(Ordering::Relaxed);
        let reported = stats.link_kbps.load(Ordering::Relaxed);
        let shape = sp::Shape::from_u8(stats.shape.load(Ordering::Relaxed));
        if let Some(decided) = &stats.decided {
            let wake = shape == sp::Shape::Wake;
            self.pacer.decide(bitrate_kbps, decided.pace_kbps(), wake);
            self.pacer.share(decided.turns());
            return;
        }
        let wall = sp::pinned_wall(stats.link_paced, reported, bitrate_kbps);
        // Bound one frame's spread to ~2 intervals so a big IDR cannot back the channel
        // up into the encode loop. hz 0 = not yet known → the absolute ceiling alone.
        let (_, _, hz) = unpack_mode(stats.mode.load(Ordering::Relaxed));
        let max_spread = if hz > 0 {
            std::time::Duration::from_secs_f64(2.0 / hz as f64)
        } else {
            sp::MAX_PACE_SPREAD
        };
        let evidence = stats.refuted.evidence();
        if evidence.is_some() {
            self.pacer.refute();
        }
        let rate = self
            .pacer
            .update(bitrate_kbps, reported, wall, shape, max_spread);
        let link = self.pacer.link();
        let was = self.link.replace(link);
        if was == Some(link) {
            return;
        }
        if link.refuted && !was.is_some_and(|l| l.refuted) {
            tracing::info!(
                evidence = evidence.map_or("", sp::Evidence::name),
                bitrate_kbps,
                cap_kbps = sp::cap_bps(bitrate_kbps, &link, wall) / 1_000,
                "unmeasured link capped at 1.5× the bitrate — the client cannot drain the stream"
            );
        }
        tracing::info!(
            link_kbps = link.kbps,
            source = ?link.source,
            hard_kbps = link.hard_kbps,
            wall_kbps = wall.unwrap_or(0),
            refuted = link.refuted,
            rate_kbps = rate / 1_000,
            "pacing at the link rate"
        );
    }

    /// Sends the packet that follows the last frame, once it is due. A frame that left since
    /// set a new time: its own packets followed.
    fn follow(&mut self) {
        if self
            .follow_due
            .is_some_and(|due| due <= std::time::Instant::now())
        {
            self.follow_due = None;
            self.session.follow_frame();
        }
    }

    /// One message off the encode loop, after the NACKs waiting: pace it out, account for it and
    /// hand its AU buffer back to `au_pool`. `false` when a send failed and the stream ends.
    /// Taking it up is where Sunshine stamps its host latency: before seal, FEC and pacing.
    fn step(&mut self, send_msg: SendMsg) -> bool {
        while let Some((frame, shards)) = self.asks.take() {
            self.resend(frame, &shards);
        }
        let send_msg = match send_msg {
            SendMsg::Resend => return true,
            SendMsg::Train => {
                let (record, decided) = (&self.stats.record, &self.stats.decided);
                super::train::send(&mut self.session, record.as_ref(), decided.as_deref());
                return true;
            }
            SendMsg::Frame(f) if f.meta.stream != 0 && self.streamed.is_some() => {
                if defer(&mut self.deferred, f) {
                    tracing::debug!(
                        held = DEFERRED_MAX,
                        "a further screen's frame dropped behind an open streamed AU"
                    );
                }
                return true;
            }
            other => other,
        };
        let taken_ns = now_ns();
        self.pace_next();
        // A new epoch and stream take effect at the AU that carries them, never mid-AU.
        let opens = match &send_msg {
            SendMsg::Frame(f) => Some(f.meta),
            SendMsg::Chunk(c) if c.first => Some(c.meta),
            SendMsg::Chunk(_) | SendMsg::Resend | SendMsg::Train => None,
        };
        if let Some(m) = opens {
            self.queued = self.waited;
            self.session.set_epoch(m.epoch);
            self.session.set_stream(m.stream);
            // A streamed AU whose tail never came is forfeit; its sentinels are already out.
            if self.streamed.take().is_some() {
                tracing::warn!("streamed AU abandoned mid-flight — client ages it out");
            }
        }
        let outcome = match send_msg {
            SendMsg::Frame(FrameMsg { data, meta: m }) => {
                let sent = paced_submit(
                    &mut self.session,
                    &data,
                    m.capture_ns,
                    // HOST_CAP2_REPEAT_MARK makes the bit's absence mean "new content".
                    m.flags
                        | if m.repeat {
                            punktfunk_core::packet::USER_FLAG_REPEAT
                        } else {
                            0
                        },
                    m.frame_index,
                    &mut self.pacer,
                    // A further screen's frames are not NACKed: its lane asks for a keyframe.
                    (m.stream == 0).then_some(&mut self.ring),
                );
                // Sent: the buffer goes back for the encoder's next AU.
                pf_encode::au_pool::give(data);
                sent.map(|stat| Some((m, stat)))
            }
            SendMsg::Chunk(c) => handle_chunk(
                &mut self.session,
                &mut self.streamed,
                c,
                self.slice_wire,
                &mut self.pacer,
                &mut self.ring,
            ),
            SendMsg::Resend | SendMsg::Train => Ok(None),
        };
        match outcome {
            Ok(None) => {}
            Ok(Some((m, stat))) => {
                let held = self.stats.decided.as_ref().is_some_and(|d| d.tails_held());
                self.follow_due = held.then(|| std::time::Instant::now() + FOLLOW_AFTER);
                self.sent(&m, &stat, taken_ns)
            }
            Err(e) => {
                tracing::error!(error = %format!("{e:#}"), "send failed — stopping stream");
                return false;
            }
        }
        true
    }

    /// A client's NACK: the packets it names, resealed from the ring and sent at once,
    /// outside the clock. A frame the ring no longer holds is left to the client's RFI.
    fn resend(&mut self, frame: u32, shards: &[u16]) {
        let Some((plain, age_ms)) = self.ring.pick(frame, shards) else {
            tracing::debug!(frame, "nack for a frame no longer held");
            return;
        };
        let sealed: Vec<Vec<u8>> = plain
            .iter()
            .filter_map(|p| self.session.reseal(p).ok())
            .collect();
        let refs: Vec<&[u8]> = sealed.iter().map(Vec::as_slice).collect();
        match self.session.send_sealed(&refs) {
            Ok(sent) => {
                self.stats.counters.link.note_resent(sent as u32);
                tracing::info!(frame, ?shards, age_ms, sent, "nack");
            }
            Err(e) => tracing::warn!(frame, error = ?e, "nack resend"),
        }
    }

    /// The facts of a frame that left, into the session's record.
    fn record(&self, m: &AuMeta, stat: &PaceStat) {
        let Some(record) = &self.stats.record else {
            return;
        };
        let encode_wait_us = crate::native::abr::encode_wait(m.queue_us, m.repeat, m.driver);
        let held = m.service_us.filter(|_| m.held);
        let own = (m.service_us, held.map(|us| us.max(m.encode_us)));
        let (encode_us, encode_stay_us) = crate::native::abr::encode_times(own, m.repeat, m.driver);
        let (pace_kbps, target_kbps) = self.pacer.rates_kbps();
        let sent = Sent {
            index: m.frame_index,
            key: m.flags & u32::from(FLAG_SOF) != 0,
            repeat: m.repeat,
            queued: self.queued,
            parity_pct: self.session.fec_percent(),
            pace_kbps,
            target_kbps,
            encode_us,
            encode_stay_us,
            encode_wait_us,
            qp: m.qp,
            ..Sent::default()
        };
        record.sent(&stat.hand_off, sent);
    }

    /// An AU is on the wire: the bring-up mark, its record, host timing, the spread EWMA, the windows and a
    /// keyframe's departure, each the first screen's alone. `taken_ns`: when the send thread took
    /// up its last message.
    fn sent(&mut self, m: &AuMeta, stat: &PaceStat, taken_ns: u64) {
        if m.stream != 0 {
            return;
        }
        if m.flags & u32::from(FLAG_SOF) != 0 {
            *self
                .stats
                .keyframe_left
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(std::time::Instant::now());
        }
        let probe = m.flags & FLAG_PROBE as u32 != 0;
        if !probe {
            self.stats.bringup.finish("first_packet");
            self.record(m, stat);
        }
        let host_us = (now_ns().saturating_sub(m.capture_ns) / 1000).min(u32::MAX as u64) as u32;
        if let Some(tc) = self.timing_conn.as_ref().filter(|_| !probe) {
            let ready_us = if m.repeat {
                0
            } else {
                (taken_ns.saturating_sub(m.capture_ns) / 1000).clamp(1, u64::from(u32::MAX)) as u32
            };
            send_host_timing(tc, m, stat, host_us, ready_us);
        }
        // EWMA (3:1): a single AU's spread must not flip the split-arbiter verdict.
        let prev = self.send_spread_us.load(Ordering::Relaxed);
        let next = if prev == 0 {
            stat.spread_us
        } else {
            ((prev as u64 * 3 + stat.spread_us as u64) / 4) as u32
        };
        self.send_spread_us.store(next, Ordering::Relaxed);
        if self.perf || self.stats.rec.is_armed() {
            self.perf_line
                .win
                .record(m, stat, (!probe).then_some(host_us));
            self.wire.probe.sample();
        }
    }
}

/// The 30 s `wire egress` line: the layer under this thread. Always on: a stall there leaves
/// every other line clean.
struct WireLine {
    probe: crate::net_health::WireProbe,
    last: std::time::Instant,
    sent: u64,
    dropped: u64,
}

impl WireLine {
    fn new(sock: Option<std::net::UdpSocket>) -> Self {
        WireLine {
            probe: crate::net_health::WireProbe::new(sock),
            last: std::time::Instant::now(),
            sent: 0,
            dropped: 0,
        }
    }

    fn maybe_log(&mut self, session: &Session) {
        if self.last.elapsed() < std::time::Duration::from_secs(30) {
            return;
        }
        let s = session.stats();
        let w = self.probe.window();
        tracing::info!(
            sent = s.packets_sent - self.sent,
            send_dropped = s.packets_send_dropped - self.dropped,
            outq_max_kb = w.outq_max_kb,
            tx_dropped = w.tx_dropped,
            tx_errors = w.tx_errors,
            carrier_changes = w.carrier_changes,
            udp_sndbuf_errors = w.udp_sndbuf_errors,
            iface = self.probe.iface.as_deref().unwrap_or("?"),
            "wire egress"
        );
        self.sent = s.packets_sent;
        self.dropped = s.packets_send_dropped;
        self.last = std::time::Instant::now();
    }
}

/// The 2 s window: the `PUNKTFUNK_PERF` line and the stats recorder's sample.
struct PerfLine {
    win: PerfWindow,
    last: std::time::Instant,
    last_bytes: u64,
    last_send_dropped: u64,
    last_driver_dropped: u64,
    sid: Option<(u64, u32)>,
}

impl PerfLine {
    fn new(stats: &SendStats) -> Self {
        PerfLine {
            win: PerfWindow::default(),
            last: std::time::Instant::now(),
            last_bytes: 0,
            last_send_dropped: 0,
            last_driver_dropped: stats.driver_dropped.load(Ordering::Relaxed),
            sid: None,
        }
    }

    fn maybe_log(
        &mut self,
        session: &mut Session,
        stats: &SendStats,
        timing_conn: Option<&crate::native::link::SessionLink>,
        perf: bool,
    ) {
        if self.last.elapsed() < std::time::Duration::from_secs(2) {
            return;
        }
        let win = &mut self.win;
        let s = session.stats();
        let secs = self.last.elapsed().as_secs_f64();
        let tx_mbps = (s.bytes_sent - self.last_bytes) as f64 * 8.0 / secs / 1_000_000.0;
        // One window of seal timing feeds both the perf line and the recorder. It runs only
        // while one of them reads it.
        let seal_perf = session.take_seal_perf();
        session.set_seal_perf(perf || stats.rec.is_armed());
        if perf {
            let sp = seal_perf.unwrap_or_default();
            tracing::info!(
                tx_mbps = format!("{tx_mbps:.0}"),
                send_dropped = s.packets_send_dropped - self.last_send_dropped,
                send_dropped_total = s.packets_send_dropped,
                encode_us_p50 = percentile(&mut win.encode_us, 0.50),
                encode_us_p99 = percentile(&mut win.encode_us, 0.99),
                pace_us_p50 = percentile(&mut win.pace_us, 0.50),
                pace_us_p99 = percentile(&mut win.pace_us, 0.99),
                pace_us_max = win.pace_us.last().copied().unwrap_or(0),
                immediate_frames = win.immediate,
                paced_frames = win.paced,
                window_ms = format!("{:.0}", secs * 1000.0),
                fec_ms = format!("{:.2}", sp.fec_ns as f64 / 1e6),
                seal_ms = format!("{:.2}", sp.seal_ns as f64 / 1e6),
                sock_ms = format!("{:.2}", sp.sock_ns as f64 / 1e6),
                fec_ns_pp = sp.fec_ns.checked_div(sp.packets).unwrap_or(0),
                seal_ns_pp = sp.seal_ns.checked_div(sp.packets).unwrap_or(0),
                sock_ns_pp = sp.sock_ns.checked_div(sp.packets).unwrap_or(0),
                sealed_pkts = sp.packets,
                "perf"
            );
        }
        let driver_dropped = stats.driver_dropped.load(Ordering::Relaxed);
        if stats.rec.is_armed() {
            let session_id = stats.rec.session_id(&mut self.sid, || {
                let (w, h, hz) = unpack_mode(stats.mode.load(Ordering::Relaxed));
                stats.rec.register_session(
                    stats.plane.as_str(),
                    w,
                    h,
                    hz,
                    stats.codec,
                    &stats.client,
                )
            });
            let stages = win.stages();
            let host = win.host();
            let (fec_us, seal_us, sock_us) = match seal_perf.filter(|p| p.frames > 0) {
                Some(p) => {
                    let per_frame = |ns: u64| Some(ns as f32 / p.frames as f32 / 1000.0);
                    (
                        per_frame(p.fec_ns),
                        per_frame(p.seal_ns),
                        per_frame(p.sock_ns),
                    )
                }
                None => (None, None, None),
            };
            let sample = crate::stats_recorder::StatsSample {
                t_ms: 0,
                session_id,
                stages,
                fec_us,
                seal_us,
                sock_us,
                fps: (win.new as f64 / secs) as f32,
                repeat_fps: (win.repeats as f64 / secs) as f32,
                mbps: tx_mbps as f32,
                bitrate_kbps: stats.bitrate_kbps.load(Ordering::Relaxed),
                frames_dropped: win
                    .driver
                    .active()
                    .then(|| driver_dropped.saturating_sub(self.last_driver_dropped) as u32),
                packets_dropped: None,
                send_dropped: Some(
                    s.packets_send_dropped
                        .saturating_sub(self.last_send_dropped) as u32,
                ),
                fec_recovered: None,
                host_p50_us: host.map(|h| h.0),
                host_p99_us: host.map(|h| h.1),
                rtt_us: timing_conn.map(|c| c.rtt().as_micros().min(u128::from(u32::MAX)) as u32),
            };
            stats.rec.push_sample(session_id, sample);
        }
        self.last_driver_dropped = driver_dropped;
        self.win = PerfWindow::default();
        self.last = std::time::Instant::now();
        self.last_bytes = s.bytes_sent;
        self.last_send_dropped = s.packets_send_dropped;
    }
}

#[cfg(test)]
mod tests {
    use super::{
        send_loop, AuMeta, ChunkMsg, FrameMsg, PaceStat, PerfWindow, SendMsg, SendStats, SendThread,
    };
    use punktfunk_core::transport::Transport;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
    use std::sync::Arc;

    /// Dropping the handle closes the channel and waits for the thread, so nothing of the
    /// session runs on past the drop.
    #[test]
    fn dropping_the_handle_joins_the_thread() {
        let (tx, rx) = std::sync::mpsc::sync_channel::<SendMsg>(1);
        let ended = Arc::new(AtomicBool::new(false));
        let thread = std::thread::spawn({
            let ended = ended.clone();
            move || {
                while rx.recv().is_ok() {}
                ended.store(true, Ordering::SeqCst);
            }
        });
        drop(SendThread::new(Arc::new(tx), thread));
        assert!(ended.load(Ordering::SeqCst));
    }

    /// A thread that never comes back is left to its stuck write once the grace is spent:
    /// the session's end waits that long and no longer.
    #[test]
    fn a_stuck_thread_is_detached_after_the_grace() {
        let (tx, _rx) = std::sync::mpsc::sync_channel::<SendMsg>(1);
        let (hold_tx, hold_rx) = std::sync::mpsc::channel::<()>();
        let thread = std::thread::spawn(move || {
            let _ = hold_rx.recv();
        });
        let mut send = SendThread::new(Arc::new(tx), thread);
        let started = std::time::Instant::now();
        send.join_within(std::time::Duration::from_millis(50));
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
        assert!(!send.send(SendMsg::Resend, || false));
        drop(send);
        drop(hold_tx);
    }

    /// A full queue holds the caller only until `give_up` says so, asked once per idle tick,
    /// so a stopped loop is never held by a sender that stopped taking.
    #[test]
    fn a_blocked_send_gives_up_when_asked() {
        let (tx, _rx) = std::sync::mpsc::sync_channel::<SendMsg>(1);
        let (hold_tx, hold_rx) = std::sync::mpsc::channel::<()>();
        let thread = std::thread::spawn(move || {
            let _ = hold_rx.recv();
        });
        let send = SendThread::new(Arc::new(tx), thread);
        assert!(
            send.send(SendMsg::Resend, || false),
            "the first fills the queue"
        );
        let started = std::time::Instant::now();
        let mut asked = 0;
        assert!(!send.send(SendMsg::Resend, || {
            asked += 1;
            asked >= 3
        }));
        assert_eq!(asked, 3, "asked once per tick, not spun");
        assert!(started.elapsed() >= std::time::Duration::from_millis(100));
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
        drop(hold_tx);
    }

    type Spawned = (
        Arc<std::sync::mpsc::SyncSender<SendMsg>>,
        crate::native::wiring::ResendFn,
        Arc<AtomicBool>,
        Arc<crate::session_status::SessionCounters>,
        std::thread::JoinHandle<()>,
    );

    /// A send thread on `transport` at 20 Mbit/s in `shape`, its link refuted or not: its
    /// frame channel, its NACK hook, its stop flag, the counters it reports into and the thread.
    fn spawn_loop(
        transport: Box<dyn Transport>,
        shape: crate::send_pacing::Shape,
        refuted: bool,
    ) -> Spawned {
        spawn_recorded(transport, shape, refuted, None, None)
    }

    /// [`spawn_loop`] with a record to write to and the rule's decisions to act on.
    fn spawn_recorded(
        transport: Box<dyn Transport>,
        shape: crate::send_pacing::Shape,
        refuted: bool,
        record: Option<crate::native::abr::Recorder>,
        decided: Option<Arc<crate::native::abr::Decided>>,
    ) -> Spawned {
        use punktfunk_core::config::{Config, FecConfig, FecScheme, Role};
        let cfg = Config {
            role: Role::Host,
            fec: FecConfig {
                scheme: FecScheme::Gf16,
                fec_percent: 25,
                max_data_per_block: 32,
            },
            shard_payload: 1024,
            max_frame_bytes: 1 << 20,
            loopback_drop_period: 0,
        };
        let media = punktfunk_core::session::MediaV2 {
            clock_origin_ns: 0,
            keys: None,
            clock: None,
            clear_placement: false,
        };
        let session = punktfunk_core::session::Session::new(cfg, media, transport).unwrap();
        let (frame_tx, frame_rx) = std::sync::mpsc::sync_channel(3);
        let frame_tx = Arc::new(frame_tx);
        let (hook, asks) = super::resend_hook(&frame_tx);
        let (_, probe_rx) = std::sync::mpsc::channel();
        let (probe_result_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, shard_rx) = std::sync::mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let counters = Arc::new(crate::session_status::SessionCounters::default());
        let stats = SendStats {
            rec: crate::stats_recorder::StatsRecorder::new(
                std::env::temp_dir().join("pf-send-test"),
            ),
            mode: Arc::new(AtomicU64::new(0)),
            codec: "test",
            client: "test".into(),
            plane: crate::events::Plane::Native,
            bitrate_kbps: Arc::new(AtomicU32::new(20_000)),
            link_kbps: Arc::new(AtomicU32::new(0)),
            ports: Default::default(),
            link_paced: false,
            refuted: {
                let r = crate::send_pacing::Refutation::default();
                if refuted {
                    r.raise(crate::send_pacing::Evidence::DeadWindows);
                }
                Arc::new(r)
            },
            shape: Arc::new(AtomicU8::new(shape as u8)),
            bringup: crate::bringup::Trace::start("test", Arc::new(AtomicU32::new(0))),
            wire_sock: None,
            driver_dropped: Arc::new(AtomicU64::new(0)),
            keyframe_left: Default::default(),
            counters: counters.clone(),
            record,
            decided,
        };
        let thread = std::thread::spawn({
            let stop = stop.clone();
            move || {
                send_loop(
                    session,
                    frame_rx,
                    asks,
                    probe_rx,
                    probe_result_tx,
                    stop,
                    false,
                    Arc::new(AtomicU32::new(0)),
                    Arc::new(AtomicU32::new(0)),
                    false,
                    Arc::new(AtomicU8::new(25)),
                    shard_rx,
                    stats,
                    None,
                    true,
                )
            }
        });
        (frame_tx, hook, stop, counters, thread)
    }

    /// One whole 8 KiB AU as frame `index`.
    fn frame(index: u32) -> SendMsg {
        SendMsg::Frame(FrameMsg {
            data: vec![3u8; 8 * 1024],
            meta: AuMeta {
                capture_ns: 0,
                epoch: 0,
                stream: 0,
                flags: 0,
                frame_index: index,
                encode_us: 0,
                queue_us: 0,
                cap_us: 0,
                submit_us: 0,
                wait_us: 0,
                service_us: None,
                held: false,
                qp: None,
                repeat: false,
                was_measured: false,
                driver: None,
            },
        })
    }

    /// An AU handed over as one chunk takes the whole-AU sealer: all 40 data shards, then
    /// the parity. The streamed sealer sends block 0's parity after its 32 data shards.
    #[test]
    fn a_whole_au_in_one_chunk_sends_its_data_first() {
        let (host_tp, client_tp) = punktfunk_core::transport::loopback_pair(0, 0);
        let (frame_tx, _, stop, _, thread) =
            spawn_loop(Box::new(host_tp), crate::send_pacing::Shape::Auto, false);
        let SendMsg::Frame(f) = frame(5) else {
            unreachable!()
        };
        let chunk = ChunkMsg {
            data: vec![3u8; 40 * 1024],
            first: true,
            last: true,
            meta: f.meta,
        };
        frame_tx.send(chunk.into_msg()).unwrap();
        let mut got = Vec::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while got.len() < 50 && std::time::Instant::now() < deadline {
            match client_tp.recv().unwrap() {
                Some(p) => got.push(p),
                None => std::thread::sleep(std::time::Duration::from_millis(1)),
            }
        }
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        drop(frame_tx);
        thread.join().unwrap();
        // 32 + 8 data shards, 8 + 2 parity.
        assert_eq!(got.len(), 50);
        let is_data =
            |p: &[u8]| u16::from_le_bytes([p[22], p[23]]) < u16::from_le_bytes([p[24], p[25]]);
        assert!(got[..40].iter().all(|p| is_data(p)));
    }

    /// A refuted link is capped: a 400 KiB frame of a 20 Mbit/s stream leaves at 30 Mbit/s,
    /// over 100 ms, where the floor's 720 Mbit/s takes a few.
    #[test]
    fn a_refuted_link_paces_at_the_cap() {
        use std::time::{Duration, Instant};
        let spread = |refuted: bool| {
            let (host_tp, client_tp) = punktfunk_core::transport::loopback_pair(0, 0);
            let (frame_tx, _, stop, _, thread) =
                spawn_loop(Box::new(host_tp), crate::send_pacing::Shape::Auto, refuted);
            let SendMsg::Frame(mut f) = frame(3) else {
                unreachable!()
            };
            f.data = vec![3u8; 400 * 1024];
            frame_tx.send(SendMsg::Frame(f)).unwrap();
            let start = Instant::now();
            let (mut first, mut last) = (None, start);
            while first.is_none() && start.elapsed() < Duration::from_secs(2)
                || last.elapsed() < Duration::from_millis(200)
            {
                match client_tp.recv().unwrap() {
                    Some(_) => {
                        last = Instant::now();
                        first.get_or_insert(last);
                    }
                    None => std::thread::sleep(Duration::from_millis(1)),
                }
            }
            stop.store(true, std::sync::atomic::Ordering::SeqCst);
            drop(frame_tx);
            thread.join().unwrap();
            last - first.expect("the frame arrived")
        };
        let capped = spread(true);
        assert!(capped >= Duration::from_millis(100), "{capped:?}");
        let floor = spread(false);
        assert!(floor < Duration::from_millis(100), "{floor:?}");
    }

    /// The record holds each frame of the first screen as it left: the bytes and packets the
    /// client gets, whether it waited for the frame before it, a run for each slice.
    #[test]
    fn each_frame_leaves_its_facts() {
        use super::{Sent, FLAG_SOF};
        use std::time::Duration;
        let (host_tp, client_tp) = punktfunk_core::transport::loopback_pair(0, 0);
        let (record, sent) = crate::native::abr::for_test();
        let shape = crate::send_pacing::Shape::Auto;
        let (frame_tx, _, stop, _, thread) =
            spawn_recorded(Box::new(host_tp), shape, true, Some(record), None);
        let meta = |index, stream, flags| match frame(index) {
            SendMsg::Frame(f) => AuMeta {
                stream,
                flags,
                encode_us: 2_900,
                service_us: Some(900),
                held: true,
                qp: Some(14),
                queue_us: 30,
                ..f.meta
            },
            _ => unreachable!(),
        };
        let data = vec![3u8; 60 * 1024];
        let whole = |meta| {
            let data = data.clone();
            frame_tx
                .send(SendMsg::Frame(FrameMsg { data, meta }))
                .unwrap()
        };
        // Capped at 30 Mbit/s the first takes 20 ms, so the second waits for it.
        whole(meta(4, 0, u32::from(FLAG_SOF)));
        whole(meta(5, 0, 0));
        whole(meta(5, 1, 0));
        std::thread::sleep(Duration::from_millis(400));
        for first in [true, false] {
            let chunk = ChunkMsg {
                data: data.clone(),
                first,
                last: !first,
                // Known once the encoder is done with the frame.
                meta: AuMeta {
                    qp: (!first).then_some(14),
                    ..meta(6, 0, 0)
                },
            };
            frame_tx.send(SendMsg::Chunk(chunk)).unwrap();
            std::thread::sleep(Duration::from_millis(60));
        }
        let (mut packets, mut bytes) = (0, 0);
        let mut quiet = std::time::Instant::now();
        while quiet.elapsed() < Duration::from_millis(200) {
            match client_tp.recv().unwrap() {
                Some(p) => {
                    (packets, bytes) = (packets + 1, bytes + p.len() as u64);
                    quiet = std::time::Instant::now();
                }
                None => std::thread::sleep(Duration::from_millis(1)),
            }
        }
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        drop(frame_tx);
        thread.join().unwrap();
        let sent = sent();
        let of = |f: fn(&Sent) -> (u32, bool, bool)| sent.iter().map(f).collect::<Vec<_>>();
        let want = [(4, true, false), (5, false, true), (6, false, false)];
        assert_eq!(of(|s| (s.index, s.key, s.queued)), want);
        assert!(sent.iter().all(|s| s.encode_us == Some(900)
            && s.encode_stay_us == Some(2_900)
            && s.encode_wait_us == Some(30)
            && s.qp == Some(14)
            && s.refused == 0
            && s.parity_pct == 25
            && s.target_kbps == 20_000
            && s.pace_kbps == 30_000));
        let first_screen: (u32, u64) = sent
            .iter()
            .fold((0, 0), |n, s| (n.0 + s.packets, n.1 + s.bytes()));
        // The further screen's frame has no entry, and the size of frame 5.
        let further = (sent[1].packets, sent[1].bytes());
        assert_eq!(
            (packets, bytes),
            (first_screen.0 + further.0, first_screen.1 + further.1)
        );
        assert!(sent[2].runs.len() >= 2, "{:?}", sent[2]);
    }

    /// A frame waits for the other session's turn. The host is not late with the frames that queue
    /// behind it.
    #[test]
    fn a_frame_waits_for_another_sessions_turn() {
        use std::time::Duration;
        let (host_tp, client_tp) = punktfunk_core::transport::loopback_pair(0, 0);
        let (record, sent) = crate::native::abr::for_test();
        let decided = Arc::new(crate::native::abr::Decided::default());
        decided.set(20_000, 30_000);
        let other = crate::native::abr::Decided::default();
        decided.share_with([&other].into_iter());
        let (turns, _) = decided.turns().expect("the path is shared");
        turns.take(std::time::Instant::now(), Duration::from_millis(150));
        let shape = crate::send_pacing::Shape::Auto;
        let (record, decided) = (Some(record), Some(decided));
        let (frame_tx, _, stop, _, thread) =
            spawn_recorded(Box::new(host_tp), shape, false, record, decided);
        for index in 4..7 {
            frame_tx.send(frame(index)).unwrap();
        }
        std::thread::sleep(Duration::from_millis(50));
        assert!(client_tp.recv().unwrap().is_none(), "the other's turn");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while client_tp.recv().unwrap().is_none() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        std::thread::sleep(Duration::from_millis(400));
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        drop(frame_tx);
        thread.join().unwrap();
        let queued: Vec<_> = sent().iter().map(|s| (s.index, s.queued)).collect();
        assert_eq!(queued, [(4, false), (5, false), (6, false)]);
    }

    /// A client's NACK on the send thread: the frame went out whole, then the shards the
    /// client names leave again under fresh packet numbers, outside the clock, and the
    /// host's link line counts them. A frame the ring never held sends nothing.
    #[test]
    fn a_resend_sends_the_named_shards_again() {
        let (host_tp, client_tp) = punktfunk_core::transport::loopback_pair(0, 0);
        let (frame_tx, nack, stop, counters, thread) =
            spawn_loop(Box::new(host_tp), crate::send_pacing::Shape::Auto, false);
        frame_tx.send(frame(7)).unwrap();
        let mut got = Vec::new();
        let mut take = |n: usize| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while got.len() < n && std::time::Instant::now() < deadline {
                match client_tp.recv().unwrap() {
                    Some(p) => got.push(p),
                    None => std::thread::sleep(std::time::Duration::from_millis(1)),
                }
            }
        };
        take(10);
        assert!(nack(7, vec![1, 9]) && nack(99, vec![0]));
        take(12);
        std::thread::sleep(std::time::Duration::from_millis(50));
        while let Some(p) = client_tp.recv().unwrap() {
            got.push(p);
        }
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        drop(frame_tx);
        thread.join().unwrap();
        // 8 data + 2 parity, then data shard 1 and parity shard 1 again.
        assert_eq!(got.len(), 12);
        let shard = |p: &[u8]| u16::from_le_bytes([p[22], p[23]]);
        assert_eq!((shard(&got[10]), shard(&got[11])), (1, 9));
        assert_ne!(&got[10][1..5], &got[1][1..5], "a fresh packet number");
        let mut m = crate::link_health::LinkMinute::default();
        counters.link.take(&mut m);
        assert_eq!(m.resend_pkts, 2);
    }

    /// A NACK asked while three frames wait behind the one on the pacer leaves right after that
    /// frame's last packet, before the next frame is taken, and a full channel drops nothing.
    /// The resent packets are the frame's own under fresh packet numbers. The ask queue keeps
    /// the newest ask per frame and the ring's three frames at most.
    #[test]
    fn a_resend_goes_ahead_of_the_queued_frames() {
        use std::time::{Duration, Instant};
        let asks = super::ResendAsks::default();
        assert!(asks.push(1, vec![0]), "the first ask rings");
        for f in [2, 3, 1, 4] {
            assert!(!asks.push(f, vec![f as u16]));
        }
        let held: Vec<_> = std::iter::from_fn(|| asks.take()).collect();
        assert_eq!(held, [(3, vec![3]), (1, vec![1]), (4, vec![4])]);

        // A refuted link paces each 100 KiB frame over about 30 ms.
        let (host_tp, client_tp) = punktfunk_core::transport::loopback_pair(0, 0);
        let (frame_tx, nack, stop, _, thread) =
            spawn_loop(Box::new(host_tp), crate::send_pacing::Shape::Auto, true);
        for i in 7..=10 {
            let SendMsg::Frame(mut f) = frame(i) else {
                unreachable!()
            };
            f.data = vec![3u8; 100 * 1024];
            frame_tx.send(SendMsg::Frame(f)).unwrap();
        }
        let mut got: Vec<(Instant, Vec<u8>)> = Vec::new();
        let (mut asked, mut quiet) = (None, Instant::now());
        while quiet.elapsed() < Duration::from_millis(200) {
            if !got.is_empty() && asked.is_none() {
                // Frame 7 is on the pacer and 8, 9, 10 fill the channel, where a NACK would
                // queue behind them if it fit.
                let ring = frame_tx.try_send(SendMsg::Resend);
                assert!(matches!(ring, Err(std::sync::mpsc::TrySendError::Full(_))));
                asked = Some(Instant::now());
                assert!(nack(7, vec![1, 9]), "a full channel drops no NACK");
            }
            match client_tp.recv().unwrap() {
                Some(p) => {
                    quiet = Instant::now();
                    got.push((quiet, p));
                }
                None => std::thread::sleep(Duration::from_micros(100)),
            }
        }
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        drop(frame_tx);
        thread.join().unwrap();
        let asked = asked.unwrap();
        let index = |p: &[u8]| u32::from_le_bytes(p[8..12].try_into().unwrap());
        let frames: Vec<u32> = got.iter().map(|(_, p)| index(p)).collect();
        let n = frames.iter().filter(|&&f| f == 10).count();
        assert!(n > 100, "{n} packets a frame");
        assert!(frames[..n].iter().all(|&f| f == 7), "frame 7 whole first");
        assert_eq!(frames[n..n + 2], [7, 7], "then its resend");
        assert!(frames[n + 2..].is_sorted() && frames.len() == 4 * n + 2);
        for (_, p) in &got[n..n + 2] {
            let (_, own) = got[..n].iter().find(|(_, o)| o[5..] == p[5..]).unwrap();
            assert_eq!(p[0], own[0]);
            assert_ne!(p[1..5], own[1..5], "a fresh packet number");
        }
        let now = got[n].0 - asked;
        let behind = got.last().unwrap().0 - asked;
        println!("nack asked into a full channel: resent after {now:?}, frames 8-10 done after {behind:?}");
        assert!(got[n + 1].0 <= got[n + 2].0 && now < behind);
    }

    /// A further screen's frame sent while a streamed AU is open leaves after that AU's last
    /// packet, on its own stream, and stays out of the NACK ring.
    #[test]
    fn a_further_screens_frame_waits_out_an_open_streamed_au() {
        // Bounded while it waits: the oldest goes first.
        let mut held = std::collections::VecDeque::new();
        let au = |n: u32| match frame(n) {
            SendMsg::Frame(f) => f,
            _ => unreachable!(),
        };
        for n in 0..super::DEFERRED_MAX as u32 {
            assert!(!super::defer(&mut held, au(n)));
        }
        assert!(
            super::defer(&mut held, au(99)),
            "past the bound nothing was dropped"
        );
        assert_eq!(held.len(), super::DEFERRED_MAX);
        assert_eq!(held.back().map(|f| f.meta.frame_index), Some(99));

        let (host_tp, client_tp) = punktfunk_core::transport::loopback_pair(0, 0);
        let (frame_tx, nack, stop, _, thread) =
            spawn_loop(Box::new(host_tp), crate::send_pacing::Shape::Auto, false);
        let meta = |stream| match frame(1) {
            SendMsg::Frame(f) => AuMeta { stream, ..f.meta },
            _ => unreachable!(),
        };
        let chunk = |first, last| {
            SendMsg::Chunk(ChunkMsg {
                data: vec![5u8; 4 * 1024],
                first,
                last,
                meta: meta(0),
            })
        };
        frame_tx.send(chunk(true, false)).unwrap();
        frame_tx
            .send(SendMsg::Frame(FrameMsg {
                data: vec![7u8; 2048],
                meta: meta(2),
            }))
            .unwrap();
        frame_tx.send(chunk(false, true)).unwrap();
        let mut tags = Vec::new();
        let mut until_quiet = || {
            let mut quiet = std::time::Instant::now();
            while quiet.elapsed() < std::time::Duration::from_millis(200) {
                match client_tp.recv().unwrap() {
                    Some(p) => {
                        tags.push(p[0]);
                        quiet = std::time::Instant::now();
                    }
                    None => std::thread::sleep(std::time::Duration::from_millis(1)),
                }
            }
        };
        until_quiet();
        // Frame 1 of both screens is out; the NACK names the first screen's.
        assert!(nack(1, vec![0]));
        until_quiet();
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        drop(frame_tx);
        thread.join().unwrap();
        let first = tags
            .iter()
            .position(|&t| t == 2)
            .expect("the screen's frame went out");
        let last = tags.iter().rposition(|&t| t == 2).unwrap();
        assert!(
            first > 0 && tags[..first].iter().all(|&t| t == 0),
            "{tags:?}"
        );
        assert!(tags[first..=last].iter().all(|&t| t == 2), "{tags:?}");
        assert_eq!(
            tags[last + 1..],
            [0],
            "the resend is the first screen's shard"
        );
    }

    /// A host AU feeds the host stages and a driver AU the driver's. A repeat never counts
    /// toward the queue stage, and a probe never toward capture → sent.
    #[test]
    fn a_perf_window_files_each_au_under_its_own_stages() {
        let meta = AuMeta {
            capture_ns: 0,
            epoch: 0,
            stream: 0,
            flags: 0,
            frame_index: 0,
            encode_us: 900,
            queue_us: 300,
            cap_us: 100,
            submit_us: 200,
            wait_us: 400,
            service_us: None,
            held: false,
            qp: None,
            repeat: false,
            was_measured: true,
            driver: None,
        };
        let stat = PaceStat {
            spread_us: 50,
            paced: true,
            hand_off: Default::default(),
        };
        let names = |w: &mut PerfWindow| -> Vec<String> {
            w.stages().into_iter().map(|s| s.name).collect()
        };
        let mut w = PerfWindow::default();
        w.record(&meta, &stat, Some(1_000));
        let repeat = AuMeta {
            repeat: true,
            queue_us: 9_999,
            ..meta
        };
        w.record(
            &repeat,
            &PaceStat {
                paced: false,
                ..stat
            },
            None,
        );
        let unmeasured = AuMeta {
            was_measured: false,
            ..meta
        };
        w.record(&unmeasured, &stat, Some(2_000));
        assert_eq!((w.new, w.repeats, w.paced, w.immediate), (2, 1, 2, 1));
        assert_eq!(
            (w.queue_us.len(), w.cap_us.len(), w.encode_us.len()),
            (1, 2, 3)
        );
        assert_eq!(w.host_us, [1_000, 2_000]);
        assert_eq!(
            names(&mut w),
            ["queue", "capture", "submit", "encode", "send"]
        );

        let mut d = PerfWindow::default();
        let lump = crate::stats_recorder::DriverSample::Lump(Some(700));
        d.record(
            &AuMeta {
                driver: Some(lump),
                ..meta
            },
            &stat,
            None,
        );
        assert!(d.cap_us.is_empty() && d.host().is_none());
        assert_eq!(names(&mut d), ["driver", "copy", "send"]);
    }
}
