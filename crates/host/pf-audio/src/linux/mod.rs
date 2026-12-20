//! PipeWire desktop-audio capture through a host-owned virtual sink.
//!
//! Default (`PUNKTFUNK_STREAM_SINK` unset): create a `support.null-audio-sink`
//! adapter and capture its monitor. That node is a **driver** (`timerfd` in the
//! daemon data loop), so the capture group owns its clock. A stream node is a
//! follower; PipeWire would schedule the group on any running driver on the box.
//!
//! `=stream`: the capture stream itself is the `Audio/Sink`. Same routing, but
//! the group borrows a driver. Escape hatch.
//!
//! `=0`: follow the default sink's monitor. Coupled to hardware-default churn.
//! Both sink modes advertise the session channel count, so a game can produce
//! 5.1/7.1 when local hardware is stereo.
//!
//! An isolated session captures the [`HeldSink`] its apps are pinned to, in every mode. Its
//! own desktop sink is the default and plays into the held sink. Where the mode would follow
//! the box's output, the host plays the held sink instead and the default is left alone.
//!
//! `!Send` MainLoop/Stream live on a dedicated thread; interleaved `f32` leaves
//! over a bounded channel (drop, never block the loop). Drop quits the loop
//! and takes down the sinks the capturer made, without leaking a consumer (a wedged
//! link head-blocks the daemon). The held sink outlives it.

mod held_sink;
mod host_bridge;
mod mic;
mod monitor_rate;
mod pad_card_volume;
pub mod pad_sink;
mod playing_apps;
pub(crate) use held_sink::HeldSink;
pub use playing_apps::playing_apps;
pub mod pad_usb;
mod pw_oneshot;
mod pw_setup;
mod stream_sink;

pub(super) fn claim_default_mic() {
    stream_sink::SOURCE.claim(stream_sink::MIC_NAME);
}

pub(super) fn release_default_mic() {
    stream_sink::SOURCE.release(stream_sink::MIC_NAME);
}

pub(super) fn restore_defaults() {
    stream_sink::SINK.release_all();
    stream_sink::SOURCE.release_all();
    host_bridge::release_all_pins();
}

pub(super) fn heal_defaults() {
    stream_sink::SINK.heal();
    stream_sink::SOURCE.heal();
}

use super::{AudioCapturer, VirtualMic, SAMPLE_RATE};
use anyhow::{anyhow, Context, Result};
use punktfunk_core::audio::{spa_channel_order, spa_positions};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::Duration;

struct Terminate;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CaptureMode {
    /// Host-created `support.null-audio-sink` — a driver of its own group — plus its monitor. Default.
    NullSink,
    /// Capture stream is the `Audio/Sink`; the group borrows a driver. Escape hatch.
    StreamSink,
    /// Tap the default sink's monitor; no host-owned sink.
    Monitor,
}

impl CaptureMode {
    fn owns_sink(self) -> bool {
        !matches!(self, CaptureMode::Monitor)
    }

    fn as_str(self) -> &'static str {
        match self {
            CaptureMode::NullSink => "null-sink",
            CaptureMode::StreamSink => "stream-sink",
            CaptureMode::Monitor => "monitor",
        }
    }
}

/// Whether a shared session's capture owns a sink. Monitor mode (`PUNKTFUNK_STREAM_SINK=0`)
/// makes none. An isolated session holds one in every mode.
pub fn sink_capture_active() -> bool {
    capture_mode().owns_sink()
}

fn capture_mode() -> CaptureMode {
    if crate::capture_policy::session_keeps_default()
        || pf_host_config::config().audio_output_mode.keeps_default()
    {
        // `CLIENT_CAP_KEEP_HOST_AUDIO` or `audio.output_mode = follow_default`:
        // follow the operator's default sink, no default-sink claim. Wins over
        // `PUNKTFUNK_STREAM_SINK` — "don't touch my devices" is the more
        // restrictive promise.
        return CaptureMode::Monitor;
    }
    capture_mode_from(std::env::var("PUNKTFUNK_STREAM_SINK").ok().as_deref())
}

/// What an open read from the audio settings. A parked capturer serves the next session only
/// while this still holds: a keep-host session must not inherit a sink claim.
#[derive(Debug, PartialEq)]
struct OpenPolicy {
    mode: CaptureMode,
    output: pf_host_config::AudioOutputMode,
    voice: pf_host_config::VoiceChatRoute,
    voice_apps: Vec<String>,
}

impl OpenPolicy {
    fn now() -> OpenPolicy {
        let cfg = pf_host_config::config();
        OpenPolicy {
            mode: capture_mode(),
            output: cfg.audio_output_mode,
            voice: cfg.audio_voice_chat,
            voice_apps: cfg.audio_voice_apps.clone(),
        }
    }
}

/// Env grammar without process-global mutation, so the three modes are testable.
/// Unrecognised values (and unset) are NullSink: a typo must not kill audio.
fn capture_mode_from(value: Option<&str>) -> CaptureMode {
    match value.map(str::trim) {
        Some("0" | "false" | "no" | "off") => CaptureMode::Monitor,
        Some("stream") => CaptureMode::StreamSink,
        _ => CaptureMode::NullSink,
    }
}

#[derive(Debug, Clone)]
struct CaptureNodes {
    mode: CaptureMode,
    /// `Audio/Sink` `node.name` in both sink modes; the [`stream_sink`] claim
    /// target. StreamSink: this IS the capture stream. NullSink: the adapter
    /// whose monitor [`capture`](Self::capture) taps.
    sink: Option<String>,
    /// Capture stream `node.name`. Same as [`sink`](Self::sink) only in StreamSink.
    capture: String,
    /// Monitor mode: the sink whose monitor to tap. `None` taps the default sink.
    target: Option<String>,
    /// `sink` is an isolated session's [`HeldSink`], which this capturer does not make.
    held: Option<Held>,
    /// A desktop sink this capturer makes and links into the held sink.
    desktop: Option<String>,
}

/// An isolated session's capture of its held sink.
#[derive(Debug, Clone, Copy)]
struct Held {
    /// The rate the sink was made at, which the graph runs at.
    rate_hz: u32,
    plan: IsolatedPlan,
}

/// What an isolated session's capture does beside reading its held sink.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct IsolatedPlan {
    /// The host plays the held sink, folded to its output's channels.
    playthrough: bool,
    /// A desktop sink is the box's default while the session streams, and plays into the held
    /// sink. Nothing is pinned to it, so its release moves only the desktop's apps.
    desktop: bool,
}

/// The plan for an isolated session. The host plays its sound on the session's own ask,
/// `keeps_host`, the operator's setting or monitor mode in `env`, never on another session's ask.
/// The box's default is shared, so its claim yields to any of them, as `box_mode` says.
fn isolated_plan(
    keeps_host: bool,
    output: pf_host_config::AudioOutputMode,
    env: CaptureMode,
    box_mode: CaptureMode,
) -> IsolatedPlan {
    let follows_output = keeps_host || output.keeps_default() || env == CaptureMode::Monitor;
    IsolatedPlan {
        playthrough: follows_output || output.prefers_host_hardware(),
        desktop: !follows_output && box_mode != CaptureMode::Monitor,
    }
}

/// Whether the host bridge plays `sink` on the host output, and pins voice apps there. The
/// operator's settings decide for a shared sink; an isolated session's plan has read them.
fn bridge_jobs(
    mode: CaptureMode,
    held: Option<IsolatedPlan>,
    output: pf_host_config::AudioOutputMode,
    voice: pf_host_config::VoiceChatRoute,
) -> (bool, bool) {
    let voice_host = voice == pf_host_config::VoiceChatRoute::Host;
    match held {
        Some(plan) => (plan.playthrough, plan.desktop && voice_host),
        None => (
            mode == CaptureMode::NullSink && output.prefers_host_hardware(),
            mode.owns_sink() && voice_host,
        ),
    }
}

/// Where a capturer's sink comes from.
enum SinkFrom<'a> {
    /// The capturer makes it, under this name or a unique one, and takes it down.
    Own(Option<&'a str>),
    /// An isolated session's, held past this capturer.
    Held(&'a HeldSink, IsolatedPlan),
    /// Another session's.
    Tap(&'a str),
}

/// Linux capture-rate answer for the hi-res gate (`design/hi-res-audio.md`).
///
/// Both sink modes declare the `Audio/Sink` format (`audio.rate` on the
/// adapter, or the stream's negotiated format), so the rate we claim is the
/// rate we get — [`Declared`](super::CaptureRate::Declared), no probe.
///
/// Monitor mode (`PUNKTFUNK_STREAM_SINK=0`) captures through PipeWire's
/// resampler, which reports a clean rate whatever the node upstream really
/// runs at. The answer comes from the monitored node via
/// [`monitor_rate::monitored_sink_rate`], as an
/// [`Engine`](super::CaptureRate::Engine) rate.
///
/// Unreadable (suspended, missing key, timeout) is
/// [`Unknown`](super::CaptureRate::Unknown) and declines. A wrong guess would
/// advertise 96 kHz while carrying interpolated 48 kHz with both ends
/// auditing clean — so this never guesses: no graph-default, no `EnumFormat`
/// (capability, not fact), no fallback to the rate we asked for.
pub(super) fn probe_capture_rate() -> super::CaptureRate {
    if capture_mode().owns_sink() {
        return super::CaptureRate::Declared;
    }
    match monitor_rate::monitored_sink_rate() {
        Ok(rate_hz) => {
            tracing::debug!(
                rate_hz,
                "hi-res capture-rate probe: the sink this host would monitor runs at this rate"
            );
            super::CaptureRate::Engine(rate_hz)
        }
        Err(e) => {
            tracing::debug!(
                reason = %format!("{e:#}"),
                "hi-res capture-rate probe: the monitored sink's own rate is not readable — \
                 declining hi-res (PUNKTFUNK_STREAM_SINK=0 captures through PipeWire's resampler, \
                 so the rate our own stream reports proves nothing)"
            );
            super::CaptureRate::Unknown
        }
    }
}

pub struct PwAudioCapturer {
    chunks: Receiver<Vec<f32>>,
    channels: u32,
    quit: pipewire::channel::Sender<Terminate>,
    /// After every claim: the operator's output for the thread's [`host_bridge`].
    host: pipewire::channel::Sender<Option<String>>,
    sink_name: Option<String>,
    /// The sink this capturer holds the default claim on.
    claimed: Option<String>,
    /// Shared with the PipeWire thread so drop counting can tell "encode fell
    /// behind" from "nobody is reading". A parked capturer outlives its
    /// session after [`idle`](AudioCapturer::idle); without this, a full hand-off
    /// channel reports 100 % drop with no stream. Distinct from `claimed`.
    active: Arc<AtomicBool>,
    /// Graph-negotiated rate, written by the format callback, read by
    /// [`AudioCapturer::sample_rate`]. Seeded with the ask. In monitor mode
    /// this is the resampled stream, not the node upstream — the hi-res gate
    /// reads that from [`monitor_rate`], not here.
    negotiated_rate: Arc<AtomicU32>,
    /// Settings this capturer opened under; see [`AudioCapturer::reusable`].
    policy: OpenPolicy,
    /// Chunks back to the capture callback for reuse ([`AudioCapturer::recycle`]).
    spares: std::sync::mpsc::SyncSender<Vec<f32>>,
    /// What the capture callback has to log ([`CapNote`]).
    notes: Receiver<CapNote>,
}

/// Chunks the capturer holds for the capture callback to refill. A few cover the chunks in
/// flight; past that a returned chunk is freed on the capturer's thread.
const SPARE_CHUNKS: usize = 8;

impl PwAudioCapturer {
    pub fn open(channels: u32, rate_hz: u32) -> Result<PwAudioCapturer> {
        Self::open_named(channels, rate_hz, None, false)
    }

    /// [`open`](Self::open) with a caller-chosen sink `node.name`. It must keep
    /// the `punktfunk-speaker` prefix (the claim's staleness rule matches on
    /// it). Ignored in monitor mode.
    ///
    /// `tap` taps that sink's monitor without minting it: the sink belongs to
    /// the session this one joined. The tap still claims a shared sink, so the
    /// owner's release cannot restore the default while this session reads it.
    pub fn open_named(
        channels: u32,
        rate_hz: u32,
        sink_override: Option<&str>,
        tap: bool,
    ) -> Result<PwAudioCapturer> {
        let sink = match sink_override {
            Some(name) if tap => SinkFrom::Tap(name),
            name => SinkFrom::Own(name),
        };
        Self::open_from(channels, rate_hz, sink, OpenPolicy::now())
    }

    /// Start the capture thread on `sink` under `policy`, then claim the default for a shared one.
    fn open_from(
        channels: u32,
        rate_hz: u32,
        sink: SinkFrom<'_>,
        policy: OpenPolicy,
    ) -> Result<PwAudioCapturer> {
        anyhow::ensure!(
            matches!(channels, 1 | 2 | 6 | 8),
            "unsupported audio channel count {channels} (want 2, 6 or 8)"
        );
        anyhow::ensure!(rate_hz > 0, "audio capture rate must be positive");
        let (mode, name, target, held) = match sink {
            SinkFrom::Own(name) => (policy.mode, name, None, None),
            SinkFrom::Held(sink, plan) => {
                let held = Held {
                    rate_hz: sink.rate_hz,
                    plan,
                };
                (CaptureMode::NullSink, Some(sink.name()), None, Some(held))
            }
            SinkFrom::Tap(name) => (CaptureMode::Monitor, None, Some(name.to_string()), None),
        };
        // Unique per capturer: overlapping instances must not alias, and a
        // fresh name gets unity WirePlumber volume, not the previous run's.
        // One sequence for both names so tap and sink log as one capturer.
        let seq = {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            SEQ.fetch_add(1, Ordering::Relaxed)
        };
        let pid = std::process::id();
        let unique = format!("{}-{pid}-{seq}", stream_sink::SINK_NAME_PREFIX);
        let desktop = held.filter(|h| h.plan.desktop).map(|_| unique.clone());
        let sink_node = name.map(str::to_string).unwrap_or(unique);
        let nodes = CaptureNodes {
            mode,
            // StreamSink: the capture stream IS the sink, so it wears that name.
            // Otherwise a tap name that cannot match the speaker-prefix
            // crash-staleness rule or the graph-driver diagnostic.
            capture: match mode {
                CaptureMode::StreamSink => sink_node.clone(),
                _ => format!("punktfunk-audio-{pid}-{seq}"),
            },
            sink: mode.owns_sink().then_some(sink_node),
            target,
            held,
            desktop,
        };
        let (tx, rx) = sync_channel::<Vec<f32>>(64);
        let (spares, spares_rx) = sync_channel::<Vec<f32>>(SPARE_CHUNKS);
        let (notes_tx, notes) = sync_channel::<CapNote>(8);
        let ends = CapEnds {
            tx,
            spares: spares_rx,
            notes: notes_tx,
        };
        let (quit_tx, quit_rx) = pipewire::channel::channel::<Terminate>();
        let (host_tx, host_rx) = pipewire::channel::channel::<Option<String>>();
        let sink_name = nodes.sink.clone().or_else(|| nodes.target.clone());
        // An isolated session claims its desktop sink, never the held one: apps are pinned to
        // that, and WirePlumber moves a stream off its target when the target stops being the
        // default.
        let claim = match (&nodes.desktop, &sink_name) {
            (Some(desktop), _) => Some(desktop.clone()),
            (None, Some(name)) if !crate::isolated::is_isolated_sink(name) => Some(name.clone()),
            _ => None,
        };
        // Opens at session start, so the consumer is live from the first chunk.
        let active = Arc::new(AtomicBool::new(true));
        let thread_active = Arc::clone(&active);
        let negotiated_rate = Arc::new(AtomicU32::new(rate_hz));
        let thread_rate = Arc::clone(&negotiated_rate);
        // Stream-sink: the sink node exists before the default is claimed below. The thread
        // keeps no handle: it exits on Terminate.
        crate::ready::spawn_ready(
            "punktfunk-pw-audio",
            Duration::from_secs(5),
            move |ready| {
                if let Err(e) = pw_thread(
                    ends,
                    quit_rx,
                    host_rx,
                    channels,
                    rate_hz,
                    nodes,
                    ready,
                    thread_active,
                    thread_rate,
                ) {
                    tracing::error!(error = %format!("{e:#}"), "pipewire audio thread failed");
                }
            },
            |_detached| {
                // It may still come up; it must not outlive this error with a live sink.
                let _ = quit_tx.send(Terminate);
                anyhow!("pipewire audio init timed out")
            },
        )?;
        // Routing claim starts with the session; release is `idle()` or Drop.
        if sink_name.is_some() {
            match &claim {
                Some(name) => stream_sink::claim(name),
                None => stream_sink::note_host(),
            }
            let _ = host_tx.send(stream_sink::host_sink());
        }
        Ok(PwAudioCapturer {
            chunks: rx,
            channels,
            quit: quit_tx,
            host: host_tx,
            sink_name,
            claimed: claim,
            active,
            negotiated_rate,
            policy,
            spares,
            notes,
        })
    }

    /// Logs what the capture callback reported since the last chunk.
    fn log_notes(&self) {
        while let Ok(note) = self.notes.try_recv() {
            note.log();
        }
    }
}

impl Drop for PwAudioCapturer {
    fn drop(&mut self) {
        // Receiver dies with us; remaining producer pushes must not count as
        // encode-thread-behind.
        self.active.store(false, Ordering::Relaxed);
        if let Some(name) = self.claimed.take() {
            stream_sink::release(&name);
        }
        // Failed send means the thread already exited — nothing to tear down.
        let _ = self.quit.send(Terminate);
    }
}

impl AudioCapturer for PwAudioCapturer {
    fn next_chunk(&mut self) -> Result<Vec<f32>> {
        self.next_chunk_within(Duration::from_secs(5))
    }

    fn next_chunk_within(&mut self, budget: Duration) -> Result<Vec<f32>> {
        self.log_notes();
        match self.chunks.recv_timeout(budget) {
            Ok(c) => Ok(c),
            // Quiet sink is not a failure — empty chunk keeps the capturer alive.
            // Only a dead capture thread is Err (caller reopens).
            Err(RecvTimeoutError::Timeout) => Ok(Vec::new()),
            Err(RecvTimeoutError::Disconnected) => Err(anyhow!("pipewire audio thread ended")),
        }
    }

    /// The callback clears and refills it. An empty `Vec` from a timeout holds nothing to
    /// reuse.
    fn recycle(&mut self, chunk: Vec<f32>) {
        if chunk.capacity() > 0 {
            let _ = self.spares.try_send(chunk);
        }
    }

    fn channels(&self) -> u32 {
        self.channels
    }

    fn sink_name(&self) -> Option<&str> {
        self.sink_name.as_deref()
    }

    fn sample_rate(&self) -> u32 {
        self.negotiated_rate.load(Ordering::Relaxed)
    }

    fn reusable(&self) -> bool {
        self.policy == OpenPolicy::now()
    }

    fn drain(&mut self) {
        while let Ok(chunk) = self.chunks.try_recv() {
            self.recycle(chunk);
        }
        // A parked capturer's notes are about no session.
        while self.notes.try_recv().is_ok() {}
        // After the backlog drain, so the producer never counts a drop against
        // a channel this call is still emptying.
        self.active.store(true, Ordering::Relaxed);
    }

    fn idle(&mut self) {
        // Parked: channel fills and stays full; those drops are nobody's fault.
        self.active.store(false, Ordering::Relaxed);
        if let Some(name) = self.claimed.take() {
            stream_sink::release(&name);
        }
        // No session to route for: pins and playthrough links come down.
        let _ = self.host.send(None);
    }
}

/// [`spa_channel_order`] as `audio.position` (`"[ FL FR ]"`) — the null-sink
/// adapter is configured by properties, not a format pod. [`spa_positions`] is
/// the pod view of the same list.
fn spa_position_names(channels: u32) -> String {
    let names: Vec<&str> = spa_channel_order(channels as u8)
        .iter()
        .map(|(_, n)| *n)
        .collect();
    format!("[ {} ]", names.join(" "))
}

/// Property set of the host-owned `support.null-audio-sink`.
///
/// Returns `(key, value)` pairs so the tests below can pin each invariant:
///
/// * `factory.name` + no `object.linger`: pipewire-pulse `module-null-sink`;
///   lifetime is this connection — a crash leaves no ghost sink.
/// * `audio.rate`/`channels`/`position`: session format.
/// * **`node.force-rate` = `audio.rate`**: the group's clock runs at the session rate, making
///   [`probe_capture_rate`]'s `Declared` honest. Unforced it runs at 48 kHz (stock
///   `allowed-rates`) or an app's rate, and the quantum below, in clock frames, stretches.
/// * **`node.force-quantum`, not `node.latency`**: a driver's quantum is the
///   smallest follower `node.latency`, then rounded down to a power of two.
///   A 240-frame (5 ms) ask is served as 128 on stock Linux. This key skips
///   that rounding and, driving only its own group, forces nothing else.
/// * `priority.session = 50`: an unclaimed sink must not win automatic default
///   election; routing is the [`stream_sink`] claim.
/// * **No `priority.driver`**: never elected to clock someone else's group.
/// * `session.suspend-timeout-seconds = 0`: suspend/resume is a hole in a
///   live stream (Wine churns its device at launch).
/// * `monitor.*`: pipewire-pulse defaults, so the volume slider still works.
fn null_sink_props(name: &str, channels: u32, rate_hz: u32) -> Vec<(&'static str, String)> {
    vec![
        ("factory.name", "support.null-audio-sink".to_string()),
        ("node.name", name.to_string()),
        ("node.description", "Punktfunk Stream Speaker".to_string()),
        ("media.class", "Audio/Sink".to_string()),
        ("node.virtual", "true".to_string()),
        ("audio.rate", rate_hz.to_string()),
        ("audio.channels", channels.to_string()),
        ("audio.position", spa_position_names(channels)),
        ("priority.session", "50".to_string()),
        ("session.suspend-timeout-seconds", "0".to_string()),
        ("node.force-rate", rate_hz.to_string()),
        (
            "node.force-quantum",
            capture_quantum_frames(rate_hz).to_string(),
        ),
        ("monitor.channel-volumes", "true".to_string()),
        ("monitor.passthrough", "true".to_string()),
    ]
}

/// Graph quantum every punktfunk PipeWire stream asks for, in frames:
/// 240 @ 48 kHz = 5 ms, one protocol audio frame. Named so the `NODE_LATENCY`
/// ask and the honoured-or-not check cannot drift.
const CAPTURE_QUANTUM_FRAMES: u32 = 240;

/// [`CAPTURE_QUANTUM_FRAMES`] at `rate_hz` — the same 5 ms of wall time.
/// A 96 kHz session (`design/hi-res-audio.md`) asking for a flat 240 frames
/// would halve the quantum to 2.5 ms. Virtual mic and pad sinks stay 48 kHz
/// and keep the constant.
fn capture_quantum_frames(rate_hz: u32) -> u32 {
    // `max(1)` guards a nonsense rate from a zero-frame ask.
    ((CAPTURE_QUANTUM_FRAMES as u64 * rate_hz as u64 / SAMPLE_RATE as u64) as u32).max(1)
}

/// Graph quantum while an app in `host_bridge::POW2_QUANTUM_APPS` plays, in frames at
/// 48 kHz. pipewire-pulse asks a client for audio once its `minreq` is missing: 256 frames
/// for an SDL2 stream of 1024-frame buffers. At [`CAPTURE_QUANTUM_FRAMES`] that is 480
/// frames every other cycle; at 256 it is every cycle, the rhythm a 128-frame card gives.
const POW2_QUANTUM_FRAMES: u32 = 256;

/// [`POW2_QUANTUM_FRAMES`] at `rate_hz`: the same 5.3 ms.
fn pow2_quantum_frames(rate_hz: u32) -> u32 {
    ((POW2_QUANTUM_FRAMES as u64 * rate_hz as u64 / SAMPLE_RATE as u64) as u32).max(1)
}

/// Carry `frames` as this stream's `node.force-quantum`; `0` clears it. The newest forced
/// value in a driver group wins, so this overrides the null sink's own while it is set.
fn force_stream_quantum(stream: &pipewire::stream::Stream, frames: u32) {
    let mut props = pipewire::properties::PropertiesBox::new();
    props.insert("node.force-quantum", frames.to_string());
    // SAFETY: `stream` and `props` are live across the call, and this runs on the loop
    // thread that owns the stream. PipeWire copies the dict.
    unsafe {
        pipewire::sys::pw_stream_update_properties(stream.as_raw_ptr(), props.dict().as_raw_ptr());
    }
}

/// Consecutive callbacks that must agree on a new buffer size before it
/// replaces the one gaps are scored against. Three rejects a boundary
/// artefact and still adopts a genuine re-plan within ~15 ms.
const QUANTUM_CONFIRM: u8 = 3;

/// Holds a folded mix at full scale: a downmix adds channels up, and a loud one passes it. A mix
/// that stays below full scale is not touched.
struct PeakLimit {
    gain: f32,
}

impl Default for PeakLimit {
    fn default() -> Self {
        PeakLimit { gain: 1.0 }
    }
}

impl PeakLimit {
    /// The gain falls at once on a peak and comes back by 1.0 a second, slow enough that it does
    /// not follow a bass note's own wave.
    fn hold(&mut self, samples: &mut [f32], channels: u32, rate_hz: u32) {
        let step = 1.0 / rate_hz.max(1) as f32;
        for frame in samples.chunks_mut(channels.max(1) as usize) {
            let peak = frame.iter().fold(0f32, |p, s| p.max(s.abs()));
            self.gain = (self.gain + step).min(1.0);
            if peak * self.gain > 1.0 {
                self.gain = 1.0 / peak;
            }
            if self.gain < 1.0 {
                for s in frame {
                    *s = (*s * self.gain).clamp(-1.0, 1.0);
                }
            }
        }
    }
}

/// Confirms a new capture quantum only once it holds for [`QUANTUM_CONFIRM`] callbacks, so
/// one short buffer can't move the gap threshold. Per open, not process-wide: a host runs
/// for days, and every capture reports its own quantum.
#[derive(Default)]
struct QuantumTracker {
    /// Frames per callback, `0` until confirmed.
    frames: usize,
    /// A size seen but not yet believed, with its consecutive count.
    candidate: Option<(usize, u8)>,
}

impl QuantumTracker {
    /// One callback of `frames`. `Some(was)` when `frames` is newly confirmed; `was` is `0`
    /// for the first.
    fn observe(&mut self, frames: usize) -> Option<usize> {
        if frames > 0 && frames != self.frames {
            let streak = match self.candidate {
                Some((f, c)) if f == frames => c.saturating_add(1),
                _ => 1,
            };
            if streak < QUANTUM_CONFIRM {
                self.candidate = Some((frames, streak));
                return None;
            }
            self.candidate = None;
            return Some(std::mem::replace(&mut self.frames, frames));
        }
        if frames == self.frames {
            self.candidate = None;
        }
        None
    }
}

/// The capture stream's data-thread state: only `process` touches it. In the sink modes that
/// is libpipewire's realtime data thread, while `state_changed` and `param_changed` run on
/// the main loop, so those two reach it through [`CapEvents`] and never take `ud`.
struct CapUd {
    ends: CapEnds,
    /// A chunk a full channel bounced back, refilled next instead of freed here.
    spare: Option<Vec<f32>>,
    channels: u32,
    stats: crate::capture_policy::CaptureStats,
    last_stats: std::time::Instant,
    quantum_frames: QuantumTracker,
    /// Set where the capture folds a wider sink down.
    limit: Option<PeakLimit>,
    reported_sched: bool,
    /// Last callback time, so cadence can be scored. Cleared across a state transition — a
    /// deliberate Paused span is not one hole. Not in `stats`: stats reset every window.
    last_cb: Option<std::time::Instant>,
    /// Negotiated quantum; a gap is measured against this. Seeded with the ask; corrected
    /// on first data. A 1024-frame clamp is the deal we got, not a fault.
    quantum: Duration,
    active: Arc<AtomicBool>,
    events: Arc<CapEvents>,
    /// The `events.epoch` this thread last acted on.
    seen_epoch: u32,
    /// Denominator for every frames↔time conversion. At 96 kHz a hardcoded 48 000 would
    /// report every quantum as twice as long. `param_changed` stores the grant.
    negotiated_rate: Arc<AtomicU32>,
}

/// The capture callback's ends of its channels to the [`PwAudioCapturer`].
struct CapEnds {
    /// Filled chunks.
    tx: std::sync::mpsc::SyncSender<Vec<f32>>,
    /// Chunks the capturer is done with, to refill.
    spares: Receiver<Vec<f32>>,
    /// Lines for the capturer's thread to log.
    notes: std::sync::mpsc::SyncSender<CapNote>,
}

/// What the capture callback has to say, logged by the thread that reads the chunks: on the
/// realtime data thread nothing formats or writes a log line. A full channel drops the note.
enum CapNote {
    /// The scheduling of the thread that runs the callback, once per open.
    Sched {
        policy: &'static str,
        rt_priority: i32,
        nice: i32,
    },
    /// The quantum at first data (`was` 0), or after the graph re-planned it; `want` is the ask.
    Quantum {
        was: usize,
        frames: usize,
        want: usize,
        rate_hz: u32,
    },
    /// A finished vitals window, its length and the rate it was captured at.
    Vitals(crate::capture_policy::CaptureStats, Duration, u32),
}

impl CapNote {
    fn log(&self) {
        match *self {
            CapNote::Sched {
                policy,
                rt_priority,
                nice,
            } => tracing::info!(
                policy,
                rt_priority,
                nice,
                "audio capture callback scheduling"
            ),
            CapNote::Quantum {
                was,
                frames,
                want,
                rate_hz,
            } => {
                let negotiated_ms = format!("{:.1}", frames as f32 * 1000.0 / rate_hz as f32);
                if was != 0 {
                    // Moves the gap threshold under a reader comparing windows.
                    tracing::info!(
                        previous_frames = was,
                        negotiated_frames = frames,
                        negotiated_ms,
                        "the audio graph re-planned our quantum mid-stream"
                    );
                } else if frames > want {
                    // Asked vs granted. Stock `pipewire.conf` (1.4, 1.6) raises
                    // `default.clock.min-quantum` to 1024 in a VM (`cpu.vm.name` set), so a 5 ms
                    // ask becomes 21.3 ms.
                    tracing::warn!(
                        requested_frames = want,
                        negotiated_frames = frames,
                        negotiated_ms,
                        "the audio graph refused our low-latency quantum — capture \
                         arrives in bursts this size, and the client must buffer at \
                         least that much to play them smoothly. On a VM this is \
                         PipeWire's `default.clock.min-quantum = 1024` rule; check \
                         `pw-metadata -n settings`"
                    );
                } else {
                    tracing::info!(
                        requested_frames = want,
                        negotiated_frames = frames,
                        "audio capture quantum negotiated"
                    );
                }
            }
            CapNote::Vitals(ref window, elapsed, rate_hz) => {
                window.log_window(elapsed, rate_hz, None)
            }
        }
    }
}

/// What the main-loop callbacks hand the data thread. Atomics only: the data thread takes
/// no lock.
#[derive(Default)]
struct CapEvents {
    /// Bumped on every state change; the data thread drops its cadence stamp when it moves.
    epoch: AtomicU32,
    /// Spans away from `Streaming` that ended since the data thread last looked, and their µs.
    pauses: AtomicU64,
    paused_us: AtomicU64,
    /// The quantum this stream forces right now, `0` for none: what a first callback is
    /// judged against instead of the ask.
    forced_frames: AtomicU32,
}

/// The main-loop half of the capture stream, owned by `state_changed` and `param_changed`.
struct CapWatch {
    events: Arc<CapEvents>,
    negotiated_rate: Arc<AtomicU32>,
    /// Current format, so a resume to the same one is not a real change.
    negotiated: Option<(pipewire::spa::param::audio::AudioFormat, u32, u32)>,
    /// When the stream last left `Streaming`, so the span is charged to the window it
    /// stretched. `None` while streaming.
    paused_since: Option<std::time::Instant>,
}

impl CapUd {
    fn new(
        ends: CapEnds,
        channels: u32,
        rate_hz: u32,
        active: Arc<AtomicBool>,
        negotiated_rate: Arc<AtomicU32>,
        events: Arc<CapEvents>,
    ) -> CapUd {
        CapUd {
            ends,
            spare: None,
            channels,
            stats: Default::default(),
            last_stats: std::time::Instant::now(),
            quantum_frames: QuantumTracker::default(),
            limit: None,
            reported_sched: false,
            last_cb: None,
            quantum: Duration::from_micros(
                capture_quantum_frames(rate_hz) as u64 * 1_000_000 / rate_hz as u64,
            ),
            active,
            events,
            seen_epoch: 0,
            negotiated_rate,
        }
    }

    fn rate_hz(&self) -> u32 {
        self.negotiated_rate.load(Ordering::Relaxed)
    }

    /// Score a callback's arrival, before any early return: a callback that ran empty still
    /// ran, which is different from one that never ran. A state change since the last one
    /// drops the stamp, and a pause that ended is charged to the window flushed after it.
    fn on_callback(&mut self, now: std::time::Instant) {
        let epoch = self.events.epoch.load(Ordering::Acquire);
        if epoch != self.seen_epoch {
            self.seen_epoch = epoch;
            self.last_cb = None;
        }
        self.stats.pauses += self.events.pauses.swap(0, Ordering::Relaxed);
        self.stats.paused_us += self.events.paused_us.swap(0, Ordering::Relaxed);
        let since_last = self.last_cb.map(|t| now.duration_since(t));
        self.last_cb = Some(now);
        self.stats.observe_callback(since_last, self.quantum);
        if !self.reported_sched {
            self.reported_sched = true;
            // The thread that actually runs this callback, once per open. The mainloop
            // boost never reaches here.
            let (policy, rt_priority, nice) = pf_frame::thread_qos::current_thread_sched();
            self.note(CapNote::Sched {
                policy,
                rt_priority,
                nice,
            });
        }
    }

    fn note(&self, note: CapNote) {
        let _ = self.ends.notes.try_send(note);
    }

    /// One dequeued buffer, negotiated as F32LE interleaved. The graph re-plans its quantum
    /// when anything else asks for a different latency, so the size is tracked, not latched.
    /// Allocates nothing once the capturer's spare chunks have grown to the quantum.
    fn on_region(&mut self, region: &[u8]) {
        let frames = region.len() / 4 / (self.channels.max(1) as usize);
        if let Some(was) = self.quantum_frames.observe(frames) {
            self.note_quantum(was, frames);
        }
        let mut samples = (self.spare.take())
            .or_else(|| self.ends.spares.try_recv().ok())
            .unwrap_or_default();
        samples.clear();
        samples.extend(
            region
                .chunks_exact(4)
                .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])),
        );
        if let Some(limit) = &mut self.limit {
            let rate_hz = self.negotiated_rate.load(Ordering::Relaxed);
            limit.hold(&mut samples, self.channels, rate_hz);
        }
        self.stats.observe(&samples, self.channels);
        // Lossy and non-blocking. Count only while a session is reading: a full channel
        // under a live consumer is a click plus a permanent shift; under a parked capturer
        // it is nothing. The bounced chunk is kept, not freed here.
        if let Err(e) = self.ends.tx.try_send(samples) {
            if self.active.load(Ordering::Relaxed) {
                self.stats.dropped_chunks += 1;
            }
            let (std::sync::mpsc::TrySendError::Full(back)
            | std::sync::mpsc::TrySendError::Disconnected(back)) = e;
            self.spare = Some(back);
        }
        if let Some((window, elapsed)) = self.stats.take_window(&mut self.last_stats) {
            self.note(CapNote::Vitals(window, elapsed, self.rate_hz()));
        }
    }

    fn note_quantum(&mut self, was: usize, frames: usize) {
        let rate_hz = self.rate_hz().max(1);
        self.quantum = Duration::from_micros(frames as u64 * 1_000_000 / rate_hz as u64);
        let want = match self.events.forced_frames.load(Ordering::Relaxed) {
            0 => capture_quantum_frames(rate_hz),
            forced => forced,
        } as usize;
        self.note(CapNote::Quantum {
            was,
            frames,
            want,
            rate_hz,
        });
    }
}

impl CapWatch {
    fn new(events: Arc<CapEvents>, negotiated_rate: Arc<AtomicU32>) -> CapWatch {
        CapWatch {
            events,
            negotiated_rate,
            negotiated: None,
            paused_since: None,
        }
    }

    /// A state change. A Paused↔Streaming span is a gap in the stream existing, not in
    /// delivery: scoring it would bury the sub-10 ms holes. It is still reported, charged
    /// to the window flushed after the resume, since that window stretches by the span.
    fn on_state(&mut self, streaming: bool) {
        self.events.epoch.fetch_add(1, Ordering::Release);
        if streaming {
            if let Some(since) = self.paused_since.take() {
                self.events.pauses.fetch_add(1, Ordering::Relaxed);
                self.events
                    .paused_us
                    .fetch_add(since.elapsed().as_micros() as u64, Ordering::Relaxed);
            }
        } else {
            self.paused_since
                .get_or_insert_with(std::time::Instant::now);
        }
    }

    /// A negotiated `(format, rate, channels)`. The same one again is the graph resuming us,
    /// not a stream change. What is reported is what was granted, not asked
    /// (`design/hi-res-audio.md`).
    fn on_format(
        &mut self,
        now: (pipewire::spa::param::audio::AudioFormat, u32, u32),
        mode: CaptureMode,
    ) {
        if self.negotiated == Some(now) {
            tracing::debug!(
                format = ?now.0,
                rate = now.1,
                channels = now.2,
                "audio format renegotiated, unchanged (the graph resumed our sink)"
            );
            return;
        }
        self.negotiated = Some(now);
        // Rate `0` means the pod carried none: "unstated" is not a claim that it changed.
        if now.1 != 0 {
            self.negotiated_rate.store(now.1, Ordering::Relaxed);
        }
        // Sink modes: we own the sink, so this IS the format apps render into. Monitor mode:
        // PipeWire's resampler reports a clean rate whatever ran upstream; the node's own
        // rate is a registry lookup in `monitor_rate`.
        tracing::info!(
            format = ?now.0,
            rate = now.1,
            channels = now.2,
            mode = mode.as_str(),
            "audio format negotiated"
        );
    }
}

/// The null-sink mode's `support.null-audio-sink` adapter. The server answers
/// asynchronously: `bound` is the sink existing, `error` is no adapter factory. The
/// core-error listener ends the thread either way.
fn create_null_sink(
    core: &pipewire::core::CoreRc,
    name: &str,
    channels: u32,
    rate_hz: u32,
) -> Result<(pipewire::node::Node, pipewire::proxy::ProxyListener)> {
    use pipewire::proxy::ProxyT;
    let mut props = pipewire::properties::PropertiesBox::new();
    for (key, value) in null_sink_props(name, channels, rate_hz) {
        props.insert(key, value);
    }
    let node = core
        .create_object::<pipewire::node::Node>("adapter", &props)
        .context("create the punktfunk stream sink (support.null-audio-sink)")?;
    let listener = node
        .upcast_ref()
        .add_listener_local()
        .bound(|id| {
            tracing::debug!(node_id = id, "punktfunk stream sink registered");
        })
        .error(|_seq, res, message| {
            tracing::warn!(
                res,
                message,
                "the punktfunk stream sink was not created — no desktop audio \
                 capture until it is. Set PUNKTFUNK_STREAM_SINK=stream to capture \
                 through a stream instead (no created sink)"
            );
        })
        .register();
    Ok((node, listener))
}

/// `node.driver-id` names who clocks our group. Not in the registry announce set — needs a
/// bind + `info`. The daemon writes the key but flushes on the next info emission, so this
/// is last-known, not realtime.
struct GraphDriver {
    /// Our node, bound so its `info` — and `node.driver-id` — arrives.
    ours: Option<(pipewire::node::Node, pipewire::node::NodeListener)>,
    /// Last reported; log only on change.
    driver: Option<u32>,
}

/// Name the node clocking our capture group. `expected` is our own sink in null-sink mode,
/// the one right answer until playthrough links the host output; legacy topologies borrow
/// a driver by design, so the line names it without judging.
fn report_graph_driver(bridge: &host_bridge::HostBridge, expected: Option<&str>, id: u32) {
    let driver = bridge.node_name(id).unwrap_or("<unnamed>");
    match expected {
        Some(sink) if driver == sink => {
            tracing::info!(driver, driver_id = id, "audio capture graph driver")
        }
        Some(_) if bridge.is_host(driver) => tracing::info!(
            driver,
            driver_id = id,
            "audio capture graph driver (host playthrough — the \
             host output clocks the group)"
        ),
        Some(sink) => tracing::warn!(
            driver,
            driver_id = id,
            expected = sink,
            "our audio capture group is being clocked by another \
             node — every hole in this stream is that node's \
             scheduling, not ours. Something has linked our sink to \
             it (a loopback from its monitor is the usual cause, a \
             USB or USB-over-IP sound card another)"
        ),
        None => tracing::info!(
            driver,
            driver_id = id,
            "audio capture graph driver (borrowed — this topology \
             has none of its own)"
        ),
    }
}

/// The capture stream's properties per [`CaptureMode`]. `node_latency` is
/// `<quantum frames>/<rate>`, one string for every arm so they can't drift.
/// A capture with fewer channels than its sink is PipeWire's standard downmix. Not
/// `channelmix.normalize`: it divides by every channel the sink has, silent ones too, and takes
/// 11 dB off a stereo app in a 7.1 sink. [`PeakLimit`] holds a full mix below full scale.
fn capture_props(
    mode: CaptureMode,
    sink: Option<&str>,
    capture: &str,
    target: Option<&str>,
    node_latency: &str,
) -> Result<pipewire::properties::PropertiesBox> {
    use pipewire as pw;
    use pw::properties::properties;
    let mut p = match mode {
        // Monitor tap of the null sink, aimed by name so it can only be ours.
        CaptureMode::NullSink => {
            let name = sink.context("null-sink mode without a sink name")?;
            let mut p = properties! {
                *pw::keys::MEDIA_TYPE          => "Audio",
                *pw::keys::MEDIA_CATEGORY      => "Capture",
                *pw::keys::MEDIA_ROLE          => "Music",
                *pw::keys::STREAM_CAPTURE_SINK => "true",
                // A passive link does not make either end runnable. Parked,
                // nothing playing: the group is idle and the timer parks.
                // A game's (non-passive) link makes the sink runnable and
                // the graph walks that through the monitor to us.
                *pw::keys::NODE_PASSIVE        => "true",
                // Never fall back to a hardware monitor (wrong audio, and
                // briefly rejoining a hardware driver is this mode's defect).
                // These two are a pair: WirePlumber reads `dont-fallback`
                // alone as licence to destroy the stream; `linger` waits.
                "node.dont-fallback"           => "true",
                "node.linger"                  => "true",
            };
            p.insert(*pw::keys::NODE_NAME, capture);
            // WirePlumber matches this against `node.name`.
            p.insert("target.object", name);
            p
        }
        // This stream IS the sink. Apps play into it; process() gets the mix.
        CaptureMode::StreamSink => {
            let name = sink.context("stream-sink mode without a sink name")?;
            let mut p = properties! {
                *pw::keys::MEDIA_TYPE       => "Audio",
                *pw::keys::MEDIA_CLASS      => "Audio/Sink",
                *pw::keys::NODE_DESCRIPTION => "Punktfunk Stream Speaker",
                *pw::keys::NODE_VIRTUAL     => "true",
                // Low on purpose, like the mic. Parked sink must not win
                // auto default election; routing is the claim.
                "priority.session"          => "50",
                // Wine churns its device at launch; each suspend/resume is a
                // hole in a live stream. Not `node.always-process`: that
                // would keep the callback scheduled ~200/s between sessions.
                "session.suspend-timeout-seconds" => "0",
            };
            p.insert(*pw::keys::NODE_NAME, name);
            p
        }
        // Default-sink monitor (system output), not a microphone, unless a
        // `target` names another session's sink.
        CaptureMode::Monitor => {
            let mut p = properties! {
                *pw::keys::MEDIA_TYPE          => "Audio",
                *pw::keys::MEDIA_CATEGORY      => "Capture",
                *pw::keys::MEDIA_ROLE          => "Music",
                *pw::keys::STREAM_CAPTURE_SINK => "true",
            };
            p.insert(*pw::keys::NODE_NAME, capture);
            if let Some(t) = target {
                p.insert("target.object", t);
            }
            p
        }
    };
    // ~5 ms quantum, one protocol frame, at the session rate.
    p.insert(*pw::keys::NODE_LATENCY, node_latency);
    Ok(p)
}

/// The desktop-audio capture thread: the PipeWire mainloop that wires the sink, the
/// graph-driver watch, the host bridge and the capture stream, then runs until quit.
/// Setup errors reach the opener through `ready`.
#[allow(clippy::too_many_arguments)]
fn pw_thread(
    ends: CapEnds,
    quit_rx: pipewire::channel::Receiver<Terminate>,
    host_rx: pipewire::channel::Receiver<Option<String>>,
    channels: u32,
    rate_hz: u32,
    nodes: CaptureNodes,
    ready: std::sync::mpsc::SyncSender<Result<()>>,
    active: Arc<AtomicBool>,
    negotiated_rate: Arc<AtomicU32>,
) -> Result<()> {
    use pipewire as pw;
    use pw::spa;
    use spa::param::audio::AudioInfoRaw;
    use spa::pod::Pod;
    use std::cell::RefCell;
    use std::rc::Rc;
    let CaptureNodes {
        mode,
        sink: sink_name,
        capture: capture_name,
        target,
        held,
        desktop,
    } = nodes;
    // The graph runs at the sink's rate, which a held sink keeps from an earlier session.
    let clock_hz = held.map_or(rate_hz, |h| h.rate_hz);
    // Boosts THIS mainloop thread, not the capture callback. `RT_PROCESS`
    // runs `process()` on libpipewire's data loop (`SCHED_RR`). Kept: this
    // thread still dispatches state/format, and IS the capture thread in
    // monitor mode. The callback reports its own scheduling on first entry.
    pf_frame::thread_qos::boost_thread_priority(true);

    // Setup errors funnel through the ready handshake.
    let result = (|| -> Result<()> {
        let (mainloop, core) = pw_setup::pw_connect("pw audio")?;

        // What the operator hears: playthrough links and voice-chat pins once
        // the claim reports the host output. Also names nodes for the driver line.
        let cfg = pf_host_config::config();
        let plan = held.map(|h| h.plan);
        let (playthrough, voice) =
            bridge_jobs(mode, plan, cfg.audio_output_mode, cfg.audio_voice_chat);
        let mut bridge =
            host_bridge::HostBridge::new(sink_name.as_deref().unwrap_or(""), playthrough, voice);
        // An isolated session's sinks: the desktop's, playing into the held sink, and the fold
        // the host plays it through. Both end with this connection.
        if let Some(name) = &desktop {
            let sink = host_bridge::MadeSink::new(&core, name, channels.max(2), clock_hz)?;
            bridge.desktop = Some(sink);
        }
        if held.is_some() && playthrough {
            let name = format!("{capture_name}-fold");
            bridge.fold = Some(host_bridge::MadeSink::new(&core, &name, 8, clock_hz)?);
        }
        let bridge = Rc::new(RefCell::new(bridge));
        // Quit flushes the bridge's undo first: a pin left behind would keep a
        // voice app off the default after the session.
        let quit_seq: Rc<RefCell<Option<spa::utils::result::AsyncSeq>>> =
            Rc::new(RefCell::new(None));
        let _quit_guard = quit_rx.attach(mainloop.loop_(), {
            let mainloop = mainloop.clone();
            let bridge = bridge.clone();
            let core = core.clone();
            let quit_seq = quit_seq.clone();
            move |_| {
                if bridge.borrow_mut().clear(&core) {
                    if let Ok(seq) = core.sync(0) {
                        *quit_seq.borrow_mut() = Some(seq);
                        return;
                    }
                }
                mainloop.quit();
            }
        });
        let _host_guard = host_rx.attach(mainloop.loop_(), {
            let bridge = bridge.clone();
            let core = core.clone();
            move |host| {
                let mut b = bridge.borrow_mut();
                // Parked (`idle`): nothing to route to until the next claim.
                if host.is_none() {
                    b.clear(&core);
                }
                b.set_host(host);
                b.sync(&core);
            }
        });

        // Core error ends this thread so the chunk channel disconnects and
        // `next_chunk` returns Err (reopen-with-backoff). Without it, a daemon
        // restart leaves `next_chunk` returning quiet-sink empties forever.
        let _core_listener = core
            .add_listener_local()
            .done({
                let mainloop = mainloop.clone();
                let quit_seq = quit_seq.clone();
                move |id, seq| {
                    if id == pw::core::PW_ID_CORE && *quit_seq.borrow() == Some(seq) {
                        mainloop.quit();
                    }
                }
            })
            .error({
                let mainloop = mainloop.clone();
                let bridge = bridge.clone();
                move |id, _seq, res, message| {
                    // A refused playthrough link is that link's failure, not the capture's.
                    if bridge.try_borrow().is_ok_and(|b| b.owns_proxy(id)) {
                        tracing::warn!(id, res, message, "host bridge object refused");
                        return;
                    }
                    tracing::warn!(id, res, message, "pipewire core error — audio capture ends");
                    mainloop.quit();
                }
            })
            .register();

        // Null-sink mode: a real `support.null-audio-sink` adapter (a driver
        // with its own `timerfd`). Created before the capture stream so
        // `target.object` resolves; no `object.linger`, so it dies with this
        // connection. A held sink is already there, on its owner's.
        let _sink_node = match mode {
            CaptureMode::NullSink if held.is_none() => Some(create_null_sink(
                &core,
                sink_name
                    .as_deref()
                    .context("null-sink mode without a sink name")?,
                channels,
                rate_hz,
            )?),
            _ => None,
        };
        // `<quantum frames>/<rate>` — both halves move so the ask stays 5 ms
        // at 48 kHz and 96 kHz. Formatted once so the property arms cannot drift.
        let node_latency = format!("{}/{}", capture_quantum_frames(rate_hz), rate_hz);
        // Null-sink has exactly one right answer (ours), or the host output
        // once playthrough links it. Legacy topologies borrow a driver by
        // design, so the line names it without judging.
        let expected_driver = match mode {
            CaptureMode::NullSink => sink_name.clone(),
            _ => None,
        };
        let watch = Rc::new(RefCell::new(GraphDriver {
            ours: None,
            driver: None,
        }));
        let props = capture_props(
            mode,
            sink_name.as_deref(),
            &capture_name,
            target.as_deref(),
            &node_latency,
        )?;
        // Both read another connection's sink, which may be wider than this capture.
        let folds = channels < 8 && (held.is_some() || target.is_some());
        // Rc, not Box: the registry callbacks below re-plan this stream's quantum.
        let stream = pw::stream::StreamRc::new(core.clone(), "punktfunk-audio", props)
            .context("pw audio Stream")?;
        let events = Arc::new(CapEvents::default());

        // Null-sink mode forces the group's quantum, so only there can this stream move it.
        // Runs after every registry change; writes only when the answer changes.
        let sync_quantum = Rc::new({
            let bridge = bridge.clone();
            let stream = stream.clone();
            let events = events.clone();
            let held = std::cell::Cell::new(false);
            move || {
                let want = mode == CaptureMode::NullSink && bridge.borrow().wants_pow2_quantum();
                if held.replace(want) == want {
                    return;
                }
                // Forced in frames of the graph's clock, received in frames of this stream's.
                let at = |hz| if want { pow2_quantum_frames(hz) } else { 0 };
                let frames = at(clock_hz);
                events.forced_frames.store(at(rate_hz), Ordering::Relaxed);
                force_stream_quantum(&stream, frames);
                tracing::info!(
                    forced_frames = frames,
                    "audio capture quantum follows a playing app (0 = the sink's own)"
                );
            }
        });

        let registry = core.get_registry_rc().context("pw audio registry")?;
        let _registry_listener = registry
            .add_listener_local()
            .global({
                let watch = watch.clone();
                let bridge = bridge.clone();
                let core = core.clone();
                let registry = registry.clone();
                let capture_name = capture_name.clone();
                let sync_quantum = sync_quantum.clone();
                move |global| {
                    {
                        let mut b = bridge.borrow_mut();
                        b.on_global(global, &registry);
                        b.sync(&core);
                    }
                    sync_quantum();
                    if global.type_ != pw::types::ObjectType::Node {
                        return;
                    }
                    let Some(props) = global.props else { return };
                    let Some(name) = props.get("node.name") else {
                        return;
                    };
                    if name != capture_name.as_str() || watch.borrow().ours.is_some() {
                        return;
                    }
                    let Ok(node) = registry.bind::<pw::node::Node, _>(global) else {
                        return;
                    };
                    let listener = node
                        .add_listener_local()
                        .info({
                            let watch = watch.clone();
                            let bridge = bridge.clone();
                            let expected = expected_driver.clone();
                            move |info| {
                                let Some(props) = info.props() else { return };
                                // Absent = between drivers (daemon drops the key).
                                // The next assignment reports itself.
                                let Some(id) = props
                                    .get("node.driver-id")
                                    .and_then(|v| v.parse::<u32>().ok())
                                else {
                                    return;
                                };
                                let mut w = watch.borrow_mut();
                                if w.driver == Some(id) {
                                    return;
                                }
                                w.driver = Some(id);
                                report_graph_driver(&bridge.borrow(), expected.as_deref(), id);
                            }
                        })
                        .register();
                    watch.borrow_mut().ours = Some((node, listener));
                }
            })
            .global_remove({
                let bridge = bridge.clone();
                let mainloop = mainloop.clone();
                let sink = sink_name.clone();
                move |id| {
                    // A held sink is not this connection's. WirePlumber 0.4 moves a capture whose
                    // target went to the default's monitor, so the capture ends and reopens.
                    let name = bridge.borrow().node_name(id).map(str::to_owned);
                    if held.is_some() && name.is_some() && name == sink {
                        tracing::info!("held stream sink gone — audio capture ends");
                        mainloop.quit();
                    }
                    bridge.borrow_mut().on_remove(id);
                    sync_quantum();
                }
            })
            .register();

        let mut ud = CapUd::new(
            ends,
            channels,
            rate_hz,
            active,
            negotiated_rate.clone(),
            events.clone(),
        );
        ud.limit = folds.then(PeakLimit::default);
        // `state_changed` and `param_changed` run on this thread while `process` may run on the
        // data thread: they share `CapEvents` with it and never touch `ud`.
        let watch = Rc::new(RefCell::new(CapWatch::new(events, negotiated_rate)));
        let _listener = stream
            .add_local_listener_with_user_data(ud)
            .state_changed({
                let mainloop = mainloop.clone();
                let watch = watch.clone();
                move |_s, _ud, old, new| {
                    tracing::debug!(?old, ?new, "pipewire audio stream state");
                    watch
                        .borrow_mut()
                        .on_state(matches!(new, pw::stream::StreamState::Streaming));
                    // Unrecoverable — exit so sessions reopen a fresh instance.
                    if matches!(new, pw::stream::StreamState::Error(_)) {
                        mainloop.quit();
                    }
                }
            })
            .param_changed(move |_stream, _ud, id, param| {
                let Some(param) = param else { return };
                if id != pw::spa::param::ParamType::Format.as_raw() {
                    return;
                }
                let mut info = AudioInfoRaw::default();
                if info.parse(param).is_ok() {
                    watch
                        .borrow_mut()
                        .on_format((info.format(), info.rate(), info.channels()), mode);
                }
            })
            .process(|stream, ud| {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    ud.on_callback(std::time::Instant::now());
                    let Some(mut buffer) = stream.dequeue_buffer() else {
                        ud.stats.missed_dequeues += 1;
                        return;
                    };
                    let datas = buffer.datas_mut();
                    if datas.is_empty() {
                        ud.stats.missed_dequeues += 1;
                        return;
                    }
                    let d = &mut datas[0];
                    let (offset, size) = {
                        let c = d.chunk();
                        (c.offset() as usize, c.size() as usize)
                    };
                    let Some(buf) = d.data() else {
                        ud.stats.missed_dequeues += 1;
                        return;
                    };
                    if offset > buf.len() {
                        ud.stats.missed_dequeues += 1;
                        return;
                    }
                    ud.on_region(&buf[offset..(offset + size).min(buf.len())]);
                }));
                if outcome.is_err() {
                    tracing::error!("panic in pipewire audio callback — chunk dropped");
                }
            })
            .register()
            .context("register audio stream listener")?;

        // Sink modes: the sink's advertised layout. Monitor mode: PipeWire's mixer remixes the
        // monitor and resamples the rate, so hi-res is proven in `monitor_rate`, not here.
        let values = pw_setup::f32_format_pod(rate_hz, channels, spa_positions(channels as u8))?;
        let mut params = [Pod::from_bytes(&values).context("audio pod from bytes")?];

        // Same reason as the mic: a synchronous node that joins its driver
        // group. Also puts the callback on a SCHED_RR data loop the mainloop
        // boost above can never reach.
        let mut flags = pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS;
        if mode.owns_sink() {
            flags |= pw::stream::StreamFlags::RT_PROCESS;
        }
        stream
            .connect(
                spa::utils::Direction::Input,
                None, // PW_ID_ANY — legacy: the default sink monitor
                flags,
                &mut params,
            )
            .context("pw audio stream connect")?;

        // Connect is async server-side; if the default-sink claim lands before
        // the node registers, WirePlumber keeps the configured value and elects
        // it when the node appears.
        tracing::info!(
            mode = mode.as_str(),
            sink = sink_name.as_deref().unwrap_or("<the default sink>"),
            capture = capture_name.as_str(),
            "desktop audio capture topology"
        );
        let _ = ready.send(Ok(()));
        mainloop.run();
        tracing::debug!("pipewire audio loop exited (capturer dropped)");
        Ok(())
    })();
    if let Err(e) = &result {
        let _ = ready.send(Err(anyhow!("{e:#}")));
    }
    result
}

// ---- the platform seam `lib.rs` calls through -----------------------------------------------

/// Open a live capturer for system output. Default: host-owned null sink claimed as
/// the default, advertising `channels` so apps can produce real surround.
/// `PUNKTFUNK_STREAM_SINK=0`: default-sink monitor, missing positions filled with
/// silence. `rate_hz` is a request; the grant is [`AudioCapturer::sample_rate`].
pub(super) fn open_audio_capture(channels: u32, rate_hz: u32) -> Result<Box<dyn AudioCapturer>> {
    PwAudioCapturer::open(channels, rate_hz).map(|c| Box::new(c) as Box<dyn AudioCapturer>)
}

/// [`open_audio_capture`] pinned to a sink `node.name` (`design/gamescope-multiuser.md`):
/// gamescope apps get `PULSE_SINK` and we capture that sink's monitor. `None` =
/// [`open_audio_capture`]. `tap`: the sink is another session's.
pub(super) fn open_audio_capture_named(
    channels: u32,
    rate_hz: u32,
    sink: Option<&str>,
    tap: bool,
) -> Result<Box<dyn AudioCapturer>> {
    PwAudioCapturer::open_named(channels, rate_hz, sink, tap)
        .map(|c| Box::new(c) as Box<dyn AudioCapturer>)
}

/// Capture an isolated session's held sink, in every [`CaptureMode`]: its apps play into it and
/// nowhere else. `keeps_host`: this session asked the host to go on playing.
pub(crate) fn open_isolated_capture(
    channels: u32,
    rate_hz: u32,
    held: &HeldSink,
    keeps_host: bool,
) -> Result<Box<dyn AudioCapturer>> {
    let policy = OpenPolicy::now();
    let env = capture_mode_from(std::env::var("PUNKTFUNK_STREAM_SINK").ok().as_deref());
    let plan = isolated_plan(keeps_host, policy.output, env, policy.mode);
    PwAudioCapturer::open_from(channels, rate_hz, SinkFrom::Held(held, plan), policy)
        .map(|c| Box::new(c) as Box<dyn AudioCapturer>)
}

/// Stream/null-sink mode can mint a per-session sink; monitor mode shares the default output.
pub(super) fn per_session_sink_possible() -> bool {
    sink_capture_active()
}

/// PipeWire `Audio/Source`, the shared `punktfunk-mic`.
pub(super) fn open_virtual_mic(channels: u32) -> Result<Box<dyn VirtualMic>> {
    open_virtual_mic_named(channels, None)
}

/// [`open_virtual_mic`] pinned to a source `node.name` (`design/gamescope-multiuser.md`:
/// `punktfunk-mic-{id}`, gamescope `PULSE_SOURCE`). `None` = shared `punktfunk-mic`.
pub(super) fn open_virtual_mic_named(
    channels: u32,
    source: Option<&str>,
) -> Result<Box<dyn VirtualMic>> {
    mic::PwMicSource::open_named(channels, source).map(|m| Box::new(m) as Box<dyn VirtualMic>)
}

/// No wiring pass on Linux.
pub(super) fn wiring_snapshot() -> Option<super::wiring_plan::Wiring> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Three spellings of `PUNKTFUNK_STREAM_SINK`; anything else is the default
    /// so a typo in a debug lever cannot be why a session has no audio.
    #[test]
    fn capture_mode_grammar() {
        assert_eq!(capture_mode_from(None), CaptureMode::NullSink);
        for off in ["0", "false", "no", "off", " off "] {
            assert_eq!(
                capture_mode_from(Some(off)),
                CaptureMode::Monitor,
                "{off:?} selects the legacy monitor follower"
            );
        }
        assert_eq!(capture_mode_from(Some("stream")), CaptureMode::StreamSink);
        assert_eq!(capture_mode_from(Some(" stream ")), CaptureMode::StreamSink);
        for junk in ["1", "yes", "null", "STREAM", ""] {
            assert_eq!(
                capture_mode_from(Some(junk)),
                CaptureMode::NullSink,
                "{junk:?} is not a mode and must fall to the default"
            );
        }
        assert!(CaptureMode::NullSink.owns_sink() && CaptureMode::StreamSink.owns_sink());
        assert!(!CaptureMode::Monitor.owns_sink());
    }

    /// These exact strings are what PipeWire parses.
    #[test]
    fn channel_map_names_parse() {
        assert_eq!(spa_position_names(1), "[ MONO ]");
        assert_eq!(spa_position_names(2), "[ FL FR ]");
        assert_eq!(spa_position_names(6), "[ FL FR FC LFE RL RR ]");
        assert_eq!(spa_position_names(8), "[ FL FR FC LFE RL RR SL SR ]");
    }

    /// A new buffer size moves the gap threshold only after `QUANTUM_CONFIRM` callbacks in a
    /// row; the confirmed size coming back resets a candidate.
    #[test]
    fn a_new_quantum_needs_three_callbacks_in_a_row() {
        let mut q = QuantumTracker::default();
        assert_eq!(q.observe(0), None, "an empty buffer is not a size");
        assert_eq!((q.observe(240), q.observe(240)), (None, None));
        assert_eq!(q.observe(240), Some(0), "first confirmation");
        assert_eq!(q.observe(1024), None);
        assert_eq!(q.observe(240), None, "the old size is back");
        assert_eq!((q.observe(1024), q.observe(1024)), (None, None));
        assert_eq!(q.observe(1024), Some(240), "re-planned");
    }

    /// A mix below full scale passes untouched. A louder one is held at full scale with its
    /// channels still in balance, and the level comes back within a second.
    #[test]
    fn a_loud_fold_is_held_at_full_scale() {
        let mut limit = PeakLimit::default();
        let quiet = [1.0, -0.5].repeat(480);
        let mut mix = quiet.clone();
        limit.hold(&mut mix, 2, 48_000);
        assert_eq!(mix, quiet);

        let mut loud = [3.0, -1.5].repeat(480);
        limit.hold(&mut loud, 2, 48_000);
        assert!(loud.iter().all(|s| s.abs() <= 1.0), "{loud:?}");
        assert!((loud[0] / loud[1] + 2.0).abs() < 1e-5);

        let mut after = quiet.repeat(100);
        limit.hold(&mut after, 2, 48_000);
        assert_eq!(after[after.len() - 960..], quiet);
    }

    /// Each mode's stream properties, read back from the dict PipeWire gets.
    #[test]
    fn capture_props_per_mode() {
        pipewire::init();
        let get = |mode, sink, target| {
            let p = capture_props(mode, sink, "punktfunk-capture-1", target, "240/48000").unwrap();
            let keys = [
                "node.name",
                "target.object",
                "node.latency",
                "node.passive",
                "media.class",
            ];
            keys.map(|k| p.get(k).map(str::to_owned))
        };
        let s = |v: &str| Some(v.to_owned());
        assert_eq!(
            get(CaptureMode::NullSink, Some("punktfunk-speaker-1"), None),
            [
                s("punktfunk-capture-1"),
                s("punktfunk-speaker-1"),
                s("240/48000"),
                s("true"),
                None
            ]
        );
        assert_eq!(
            get(CaptureMode::StreamSink, Some("punktfunk-speaker-1"), None),
            [
                s("punktfunk-speaker-1"),
                None,
                s("240/48000"),
                None,
                s("Audio/Sink")
            ]
        );
        assert_eq!(
            get(CaptureMode::Monitor, None, Some("punktfunk-speaker-2")),
            [
                s("punktfunk-capture-1"),
                s("punktfunk-speaker-2"),
                s("240/48000"),
                None,
                None
            ]
        );
        assert!(capture_props(CaptureMode::NullSink, None, "c", None, "240/48000").is_err());
    }

    /// Created-sink invariants. None fail loudly if they silently change.
    #[test]
    fn null_sink_props_hold_their_invariants() {
        let props = null_sink_props("punktfunk-speaker-42-0", 6, 48_000);
        let get = |k: &str| {
            props
                .iter()
                .find(|(key, _)| *key == k)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(get("factory.name"), Some("support.null-audio-sink"));
        assert_eq!(get("media.class"), Some("Audio/Sink"));
        assert_eq!(get("node.name"), Some("punktfunk-speaker-42-0"));
        assert!(
            get("node.name").is_some_and(|n| n.starts_with(stream_sink::SINK_NAME_PREFIX)),
            "the claim's staleness rule matches this prefix"
        );
        assert_eq!(get("audio.channels"), Some("6"));
        assert_eq!(get("audio.rate"), Some("48000"));
        assert_eq!(get("node.force-rate"), Some("48000"));
        assert_eq!(get("audio.position"), Some("[ FL FR FC LFE RL RR ]"));
        // The 5 ms ask, in the one form PipeWire will not round down to 128.
        assert_eq!(get("node.force-quantum"), Some("240"));
        assert_eq!(get("session.suspend-timeout-seconds"), Some("0"));
        assert_eq!(get("priority.session"), Some("50"));
        // A linger sink wedges routing on a node nothing owns; a driver
        // priority would clock other people's driver-less groups.
        assert_eq!(get("object.linger"), None);
        assert_eq!(get("priority.driver"), None);
        // The clock runs at the session rate and the quantum scales with it: 5 ms either way.
        let hi = null_sink_props("punktfunk-speaker-42-1", 2, 96_000);
        let hi_get = |k: &str| {
            hi.iter()
                .find(|(key, _)| *key == k)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(hi_get("audio.rate"), Some("96000"));
        assert_eq!(hi_get("node.force-rate"), Some("96000"));
        assert_eq!(hi_get("node.force-quantum"), Some("480"));
    }

    /// A chunk the capturer hands back carries the next quantum, and a chunk a full channel
    /// bounces stays on the callback for the next one: once warm, nothing is allocated there.
    #[test]
    fn the_capture_callback_refills_returned_chunks() {
        let (tx, chunks) = std::sync::mpsc::sync_channel(1);
        let (spares_tx, spares) = std::sync::mpsc::sync_channel(1);
        let (notes, notes_rx) = std::sync::mpsc::sync_channel(8);
        let mut ud = CapUd::new(
            CapEnds { tx, spares, notes },
            2,
            48_000,
            Arc::new(AtomicBool::new(true)),
            Arc::new(AtomicU32::new(48_000)),
            Arc::default(),
        );
        let region = [0u8; 4 * 2 * 240];
        ud.on_region(&region);
        let first = chunks.try_recv().expect("a chunk");
        let at = first.as_ptr();
        spares_tx.send(first).unwrap();
        ud.on_region(&region);
        let second = chunks.try_recv().expect("a chunk");
        assert_eq!(second.as_ptr(), at, "the returned chunk, refilled");
        ud.on_region(&region);
        ud.on_region(&region);
        let kept = ud.spare.as_ref().map(|c| c.as_ptr());
        assert!(kept.is_some(), "the bounced chunk stays");
        ud.on_region(&region);
        assert_eq!(ud.spare.as_ref().map(|c| c.as_ptr()), kept);
        assert!(
            matches!(
                notes_rx.try_recv(),
                Ok(CapNote::Quantum { frames: 240, .. })
            ),
            "the quantum is logged by the reader"
        );
    }

    /// The main loop only writes `CapEvents`; the data thread acts on it at its next callback:
    /// the stamp across a pause is dropped (no hole), the span is charged, the grant is read.
    #[test]
    fn a_pause_seen_on_the_main_loop_reaches_the_data_thread_without_a_hole() {
        let (tx, _rx) = std::sync::mpsc::sync_channel(1);
        let (_spares, spares) = std::sync::mpsc::sync_channel(1);
        let (notes, _notes) = std::sync::mpsc::sync_channel(1);
        let events = Arc::new(CapEvents::default());
        let rate = Arc::new(AtomicU32::new(48_000));
        let mut ud = CapUd::new(
            CapEnds { tx, spares, notes },
            2,
            48_000,
            Arc::new(AtomicBool::new(true)),
            rate.clone(),
            events.clone(),
        );
        let mut watch = CapWatch::new(events, rate);
        let t0 = std::time::Instant::now();
        ud.on_callback(t0);
        watch.on_state(false);
        std::thread::sleep(Duration::from_millis(5));
        watch.on_state(true);
        // 200 ms on: a hole, had the stamp survived the transition.
        ud.on_callback(t0 + Duration::from_millis(200));
        assert_eq!(ud.stats.gaps, 0);
        assert_eq!(ud.stats.pauses, 1);
        assert!(ud.stats.paused_us >= 5_000);
        // Taken once: the next callback charges nothing more, and scores cadence again.
        ud.on_callback(t0 + Duration::from_millis(400));
        assert_eq!(ud.stats.pauses, 1);
        assert_eq!(ud.stats.gaps, 1);
        watch.negotiated_rate.store(96_000, Ordering::Relaxed);
        assert_eq!(ud.rate_hz(), 96_000);
    }

    /// An isolated session's sound plays on the host on its own ask, the operator's setting or
    /// `PUNKTFUNK_STREAM_SINK=0`. Another session's ask only keeps the box's default.
    #[test]
    fn an_isolated_plan_reads_only_its_own_ask() {
        use pf_host_config::AudioOutputMode::{ClientOnly, FollowDefault, HostAndClient};
        let plan = |playthrough, desktop| IsolatedPlan {
            playthrough,
            desktop,
        };
        let (null, stream, monitor) = (
            CaptureMode::NullSink,
            CaptureMode::StreamSink,
            CaptureMode::Monitor,
        );
        assert_eq!(
            isolated_plan(false, ClientOnly, null, null),
            plan(false, true)
        );
        assert_eq!(
            isolated_plan(false, ClientOnly, stream, stream),
            plan(false, true)
        );
        assert_eq!(
            isolated_plan(true, ClientOnly, null, monitor),
            plan(true, false)
        );
        assert_eq!(
            isolated_plan(false, HostAndClient, null, null),
            plan(true, true)
        );
        assert_eq!(
            isolated_plan(false, FollowDefault, null, monitor),
            plan(true, false)
        );
        assert_eq!(
            isolated_plan(false, ClientOnly, monitor, monitor),
            plan(true, false)
        );
        let another_asked = isolated_plan(false, ClientOnly, null, monitor);
        assert_eq!(another_asked, plan(false, false));
    }

    /// The host bridge plays an isolated session's sink as its plan says, whatever the mode,
    /// and a shared sink as the operator's settings say.
    #[test]
    fn the_bridge_follows_an_isolated_plan() {
        use pf_host_config::{AudioOutputMode::*, VoiceChatRoute::*};
        let plan = IsolatedPlan {
            playthrough: true,
            desktop: true,
        };
        let null = CaptureMode::NullSink;
        assert_eq!(
            bridge_jobs(null, Some(plan), ClientOnly, Host),
            (true, true)
        );
        let quiet = IsolatedPlan {
            playthrough: false,
            desktop: false,
        };
        assert_eq!(
            bridge_jobs(null, Some(quiet), HostAndClient, Host),
            (false, false)
        );
        assert_eq!(
            bridge_jobs(null, None, HostAndClient, Stream),
            (true, false)
        );
        let monitor = CaptureMode::Monitor;
        assert_eq!(
            bridge_jobs(monitor, None, HostAndClient, Host),
            (false, false)
        );
    }

    #[test]
    fn pow2_quantum_scales_with_the_rate() {
        assert_eq!(pow2_quantum_frames(48_000), 256);
        assert_eq!(pow2_quantum_frames(96_000), 512);
    }

    /// The sink runs at 240 frames, at 256 while a stream named Ryujinx plays, at 240 after.
    #[test]
    #[ignore = "needs a PipeWire session with WirePlumber and pw-cat — run with --ignored"]
    fn quantum_follows_a_ryujinx_stream() {
        let _pw = crate::audio_test_lock();
        let mut cap = PwAudioCapturer::open(2, SAMPLE_RATE).unwrap();
        let sink = cap.sink_name().unwrap().to_owned();
        // Silence into the sink under an app name; the first player keeps the sink running.
        let play = |app: &str| {
            let props = format!("{{ application.name = \"{app}\" }}");
            std::process::Command::new("pw-cat")
                .args(["--playback", "--raw", "--format", "s16", "--rate", "48000"])
                .args([
                    "--channels",
                    "2",
                    "--target",
                    &sink,
                    "-P",
                    &props,
                    "/dev/zero",
                ])
                .spawn()
                .unwrap()
        };
        // Frames per callback once the graph has settled: the last chunk of two seconds.
        let settled = |cap: &mut PwAudioCapturer| {
            let until = std::time::Instant::now() + Duration::from_secs(2);
            let mut frames = 0;
            while std::time::Instant::now() < until {
                let chunk = cap.next_chunk_within(Duration::from_millis(100)).unwrap();
                if !chunk.is_empty() {
                    frames = chunk.len() / 2;
                }
            }
            frames
        };
        let mut other = play("some-game");
        let alone = settled(&mut cap);
        let mut ryujinx = play("Ryujinx");
        let with = settled(&mut cap);
        ryujinx.kill().unwrap();
        ryujinx.wait().unwrap();
        let after = settled(&mut cap);
        other.kill().unwrap();
        other.wait().unwrap();
        assert_eq!((alone, with, after), (240, 256, 240));
    }
}
