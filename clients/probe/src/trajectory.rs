//! `--trajectory`: a session on the shipped client pump, writing down every
//! report window.
//!
//! The rest of the probe drives the wire by hand. This path does not: it opens
//! a [`NativeClient`], which runs the same `DataPump` and `abr::Driver` the
//! desktop and TV clients run, and records what the controller decided. A
//! trajectory assembled here rather than read off the driver would measure the
//! recorder, and the glue between pump and controller is exactly what the link
//! simulator (`abr::sim`) cannot see.

use anyhow::{Context, Result};
use punktfunk_core::abr::metrics;
use punktfunk_core::abr::WindowRecord;
use punktfunk_core::client::{ConnectParams, NativeClient};
use punktfunk_core::quic::{Codec, CodecPreference};
use punktfunk_core::Mode;
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// What the shaped link is, for the metrics the client cannot measure from
/// inside the session.
#[derive(Clone, Copy, Debug, Default)]
pub struct Link {
    /// Rate this profile could hold if nothing went wrong. `0` = the best the
    /// session actually reached, which reads "time to 90 % of its own best".
    pub achievable_kbps: u32,
    /// The profile's shaped rate, for the bytes-over-capacity metric. `0` =
    /// unknown, and every byte offered in the first ten seconds counts as over.
    pub capacity_kbps: u32,
}

impl Link {
    /// `<achievable_kbps>[:<capacity_kbps>]`.
    pub fn parse(spec: &str) -> Option<Link> {
        let (a, c) = spec.split_once(':').unwrap_or((spec, "0"));
        Some(Link {
            achievable_kbps: a.parse().ok()?,
            capacity_kbps: c.parse().ok()?,
        })
    }
}

/// One ask per this, while the picture is held. `punktfunk-webos`
/// `KEYFRAME_REQUEST_MIN_INTERVAL`.
const KEYFRAME_REQUEST_MIN_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);
/// Resume without a clean re-anchor after this. `punktfunk-webos` `HOLD_GIVE_UP`:
/// a permanent freeze is worse than a broken picture.
const HOLD_GIVE_UP: std::time::Duration = std::time::Duration::from_secs(2);

/// The picture a real decoder cannot show, modelled on the shipped webOS client
/// (`src/session.rs`, the `holding` state).
///
/// A P-frame whose reference is gone is undecodable, so contiguous frame
/// indexes do not end a freeze — only a frame carrying the re-anchor does, or
/// [`HOLD_GIVE_UP`]. The rig has no decoder; without this it resumes the
/// instant indexes line up again and the burst's cost disappears from the
/// window the controller judges.
#[derive(Default)]
struct Hold {
    holding: bool,
    since: Option<std::time::Instant>,
    last_ask: Option<std::time::Instant>,
}

impl Hold {
    /// One arrived AU at `now`. Returns the freeze this frame ended, zero
    /// otherwise, and `true` in `ask` when a keyframe request is owed.
    fn step(
        &mut self,
        gap: bool,
        lost: bool,
        flags: u32,
        now: std::time::Instant,
    ) -> (std::time::Duration, bool) {
        if (gap || lost) && !self.holding {
            self.holding = true;
            self.since = Some(now);
        }
        let ask = self.holding
            && self
                .last_ask
                .is_none_or(|t| now.duration_since(t) >= KEYFRAME_REQUEST_MIN_INTERVAL);
        if ask {
            self.last_ask = Some(now);
        }
        let re_anchor = flags & u32::from(punktfunk_core::packet::FLAG_SOF) != 0
            || flags & punktfunk_core::packet::USER_FLAG_RECOVERY_ANCHOR != 0;
        let gave_up = self
            .since
            .is_some_and(|t| now.duration_since(t) >= HOLD_GIVE_UP);
        if !self.holding || re_anchor || gave_up {
            let was = self
                .since
                .map_or(std::time::Duration::ZERO, |t| now.duration_since(t));
            self.holding = false;
            self.since = None;
            return (was, ask);
        }
        (std::time::Duration::ZERO, ask)
    }

    /// [`Hold::step`] against the clock, sending what it asks for.
    fn on_frame(
        &mut self,
        client: &NativeClient,
        gap: bool,
        lost: bool,
        flags: u32,
    ) -> std::time::Duration {
        let (held, ask) = self.step(gap, lost, flags, std::time::Instant::now());
        if ask {
            let _ = client.request_keyframe();
        }
        held
    }
}

/// One window as a JSON object. Hand-written: one line of output does not earn
/// a serialization dependency.
fn window_json(w: &WindowRecord, held_ms: u64) -> String {
    let opt = |v: Option<i64>| v.map_or("null".to_string(), |v| v.to_string());
    format!(
        concat!(
            r#"{{"t_ms":{},"target_kbps":{},"request_kbps":{},"delivered_kbps":{},"#,
            r#""loss_ppm":{},"lost_frames":{},"owd_mean_us":{},"decode_mean_us":{},"#,
            r#""encode_mean_us":{},"delay_mean_us":{},"delay_rise_us":{},"delay_last_us":{},"#,
            r#""activity":"{:?}","keyframe_asks":{},"held_ms":{},"flushed":{},"#,
            r#""discarded":{},"#,
            r#""reason":"{:?}"}}"#
        ),
        w.t_ms,
        w.rate_kbps,
        w.request_kbps.map_or("null".to_string(), |k| k.to_string()),
        w.sample.actual_kbps,
        w.sample.loss_ppm,
        w.sample.dropped,
        opt(w.sample.owd_mean_us),
        opt(w.sample.decode_mean_us),
        opt(w.sample.encode_mean_us),
        // The lift bar and the drain's end compare the mean to a reference; the slope is the
        // next column.
        opt(w.sample.delay.map(|d| d.mean_us)),
        opt(w.sample.delay.map(|d| d.rise_us)),
        opt(w.sample.delay.map(|d| d.last_us)),
        w.sample.activity,
        w.sample.recovery_kf,
        held_ms,
        w.sample.flushed,
        w.discarded,
        w.reason,
    )
}

/// The bring-up ramp as JSON: one object per step, then what it came to.
///
/// Written before the window lines, because that is the order it happened in:
/// the ramp measures the link before a frame exists.
fn ramp_json(r: &punktfunk_core::abr::RampRecord) -> String {
    let mut out = String::new();
    for s in &r.steps {
        out.push_str(&format!(
            concat!(
                r#"{{"ramp_step":{},"t_ms":{},"repeat":{},"asked_kbps":{},"asked_bytes":{},"#,
                r#""host_bytes_sent":{},"offered_packets":{},"delivered_packets":{},"#,
                r#""delivered_bytes":{},"client_interval_ms":{},"host_duration_ms":{},"#,
                r#""send_dropped":{},"verdict":"{:?}"}}"#,
                "
"
            ),
            out.lines().count() + 1,
            s.t_ms,
            s.repeat,
            s.target_kbps,
            s.asked_bytes,
            s.host_bytes_sent,
            s.wire_packets_sent,
            s.delivered_packets,
            s.delivered_bytes,
            s.client_interval_ms,
            s.host_duration_ms,
            s.send_dropped,
            s.end,
        ));
    }
    out.push_str(&format!(
        concat!(
            r#"{{"ramp":"done","wall":{},"proven_kbps":{},"steps":{},"asked_bytes":{},"#,
            r#""took_ms":{},"opening_kbps":{}}}"#,
            "
"
        ),
        r.outcome.wall,
        r.outcome.proven_kbps,
        r.outcome.steps,
        r.outcome.asked_bytes,
        r.outcome.took_ms,
        r.opening_kbps,
    ));
    out
}

/// Score a finished run the way `abr/sim` scores a modelled one.
///
/// Two inputs the session cannot see are approximated and named here rather
/// than in the arithmetic: the path's own delay is the smallest window mean
/// observed, and the bytes offered in the first ten seconds are what the
/// session was running at over them — the host spends its budget, so the rate
/// it was told to run at is what it offered.
pub fn summary(
    name: &str,
    windows: &[WindowRecord],
    duration_ms: u64,
    link: Link,
) -> (metrics::Metrics, String) {
    let per: Vec<metrics::MetricWindow> = windows.iter().map(WindowRecord::metric).collect();
    let owd_ms: Vec<u32> = windows
        .iter()
        .filter_map(|w| w.sample.owd_mean_us)
        .map(|us| (us / 1_000).max(0) as u32)
        .collect();
    let base_delay_ms = owd_ms.iter().copied().min().unwrap_or(0);
    let achievable = if link.achievable_kbps > 0 {
        link.achievable_kbps
    } else {
        windows.iter().map(|w| w.rate_kbps).max().unwrap_or(0)
    };
    let offered_10s: u64 = windows
        .iter()
        .filter(|w| w.t_ms < 10_000)
        .map(|w| u64::from(w.rate_kbps) * 1_000 / 8 * 750 / 1_000)
        .sum();
    let capacity_10s = u64::from(link.capacity_kbps) * 1_000 / 8 * 10;
    let m = metrics::measure(&metrics::Run {
        sessions: &[&per],
        owd_ms: &owd_ms,
        base_delay_ms,
        duration_ms,
        achievable_kbps: achievable,
        offered_10s,
        capacity_10s,
        blip_at_ms: None,
    });
    (m, m.row(name))
}

/// Whether the negotiated session runs at a pin rather than under AIMD.
fn rate_pinned(requested_kbps: u32, codec: Codec) -> bool {
    requested_kbps > 0 || codec == Codec::PyroWave
}

/// How long the stream runs before `--send-file` starts its send.
pub const SEND_AFTER: std::time::Duration = std::time::Duration::from_secs(20);
/// The "before" column starts here, once the session's opening rate search is over.
pub const SETTLED_AFTER: std::time::Duration = std::time::Duration::from_secs(10);

/// The stream's numbers over one stretch of a `--send-file` run.
#[derive(Default)]
struct Stretch {
    secs: f64,
    frames: u64,
    /// Frames the session gave up on.
    lost: u64,
    /// Video shards parity rebuilt: packets the path lost.
    recovered: u64,
    /// Capture to received, per frame.
    latency_us: Vec<u64>,
    /// The connection's round trip, read at every frame pull. Input rides that connection,
    /// and a send can only add to its uplink half.
    rtt_us: Vec<u64>,
}

/// What moves beside the stream, twenty seconds in.
#[derive(Clone)]
pub enum Move {
    /// `--send-file`: send this file or folder to the host.
    Send(std::path::PathBuf),
    /// `--copy-file`: copy this file here, then run `read_with`, a shell command that
    /// prints the file from where the host shows it, as a file manager reads it on a paste.
    Copy {
        path: std::path::PathBuf,
        read_with: String,
    },
    /// `--pull-copied`: pull the first of the host's copied files to this place.
    Pull(std::path::PathBuf),
    /// `--move-nothing`: the same two stretches of the stream with nothing beside it. On a
    /// link the video fills, a row is read against this.
    Nothing,
}

/// The offer a `--copy-file` run makes.
const COPY_SEQ: u32 = 1;

/// Runs `command` in a shell and counts what it prints into `got`. The command prints the
/// copied file as it reads where the host shows it, once the host shows it.
fn read_shown(command: &str, got: &AtomicU64) -> std::io::Result<()> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let mut reader = Command::new("sh");
    let mut reader = reader
        .args(["-c", command])
        .stdout(Stdio::piped())
        .spawn()?;
    let mut out = reader.stdout.take().expect("piped");
    let mut piece = vec![0u8; 256 * 1024];
    loop {
        let n = out.read(&mut piece)?;
        if n == 0 {
            break;
        }
        got.fetch_add(n as u64, Ordering::Relaxed);
    }
    match reader.wait()? {
        status if status.success() => Ok(()),
        status => Err(std::io::Error::other(format!(
            "the reader ended with {status}"
        ))),
    }
}

/// A move beside the stream, and the stream before and during it.
struct SendTest {
    how: Move,
    /// The move's id and when it started.
    send: Option<(u32, std::time::Instant)>,
    /// How it ended, in words, and when.
    ended: Option<(String, std::time::Instant)>,
    /// The host's newest offer of copied files.
    host_copy: Option<u32>,
    /// A `--copy-file` run's reader: bytes read so far, and how the read ended.
    reader: Option<(Arc<AtomicU64>, std::thread::JoinHandle<String>)>,
    before: Stretch,
    during: Stretch,
    /// Bytes the host has taken so far.
    sent: u64,
    /// Whether [`SETTLED_AFTER`] has passed.
    settled: bool,
    /// The client's loss counters at the last frame: dropped frames, recovered shards.
    seen: (u64, u64),
}

impl SendTest {
    fn new(how: Move, client: &NativeClient) -> SendTest {
        if matches!(how, Move::Copy { .. } | Move::Pull(_)) {
            let _ = client.clip_control(true, punktfunk_core::quic::CLIP_FLAG_FILES);
        }
        SendTest {
            how,
            send: None,
            ended: None,
            host_copy: None,
            reader: None,
            before: Stretch::default(),
            during: Stretch::default(),
            sent: 0,
            settled: false,
            seen: (client.frames_dropped(), client.fec_recovered_shards()),
        }
    }

    /// The stretch the session is in: before the send, during it, or neither once it ended.
    fn stretch(&mut self) -> Option<&mut Stretch> {
        match (&self.send, &self.ended) {
            (None, _) => self.settled.then_some(&mut self.before),
            (Some(_), None) => Some(&mut self.during),
            (Some(_), Some(_)) => None,
        }
    }

    /// Starts the send when its time has come, and reads the send's events.
    fn tick(&mut self, client: &NativeClient, started: std::time::Instant) -> Result<()> {
        let now = std::time::Instant::now();
        self.settled = started.elapsed() >= SETTLED_AFTER;
        while let Ok(event) = client.next_clip(std::time::Duration::ZERO) {
            use punktfunk_core::clipboard::ClipEventCore::RemoteOffer;
            if let RemoteOffer { seq, kinds } = event {
                let files = |k: &punktfunk_core::quic::ClipKind| {
                    k.mime == punktfunk_core::quic::CLIP_MIME_FILES
                };
                self.host_copy = kinds.iter().any(files).then_some(seq);
            }
        }
        if self.send.is_none() && started.elapsed() >= SEND_AFTER {
            let send = self.start(client)?;
            self.before.secs = (SEND_AFTER - SETTLED_AFTER).as_secs_f64();
            self.send = Some((send, now));
        }
        while let Ok(event) = client.next_file_event(std::time::Duration::ZERO) {
            use punktfunk_core::files::FileEvent;
            match event {
                FileEvent::Progress { sent, .. } => self.sent = sent,
                FileEvent::Ended { report, .. } => {
                    let said = format!(
                        "{:?}, {} of {} files",
                        report.end, report.landed, report.files
                    );
                    self.ended = Some((said, now));
                }
                FileEvent::Pulling { got, .. } => self.sent = got,
                FileEvent::Pulled { end, .. } => self.ended = Some((format!("{end:?}"), now)),
                FileEvent::Dragged { .. } => {}
            }
        }
        if let Some((got, reader)) = self.reader.take_if(|(_, reader)| reader.is_finished()) {
            self.sent = got.load(Ordering::Relaxed);
            self.ended = Some((reader.join().unwrap_or_else(|_| "panicked".into()), now));
        } else if let Some((got, _)) = &self.reader {
            self.sent = got.load(Ordering::Relaxed);
        }
        let rtt = u64::from(client.rtt_us());
        if let Some(stretch) = self.stretch() {
            stretch.rtt_us.push(rtt);
        }
        Ok(())
    }

    /// Starts the move, and returns its id.
    fn start(&mut self, client: &NativeClient) -> Result<u32> {
        let closed = |e| anyhow::anyhow!("the session closed: {e:?}");
        match self.how.clone() {
            Move::Send(path) => client.send_files(vec![path]).map_err(|e| {
                let gate = client.file_gate();
                anyhow::anyhow!("the host takes no files (status {gate}): {e:?}")
            }),
            Move::Copy { path, read_with } => {
                client.clip_files(COPY_SEQ, vec![path]).map_err(closed)?;
                let kind = punktfunk_core::quic::ClipKind {
                    mime: punktfunk_core::quic::CLIP_MIME_FILES.to_string(),
                    size_hint: 0,
                };
                client.clip_offer(COPY_SEQ, vec![kind]).map_err(closed)?;
                let got = Arc::new(AtomicU64::new(0));
                let count = got.clone();
                let read = move || match read_shown(&read_with, &count) {
                    Ok(()) => "read to its end".to_string(),
                    Err(e) => format!("read stopped: {e}"),
                };
                self.reader = Some((got, std::thread::spawn(read)));
                Ok(0)
            }
            Move::Pull(dest) => {
                let seq = self.host_copy.context("the host offered no copied files")?;
                let listed = client.clip_files_list(seq, String::new());
                let listed = listed.blocking_recv().context("the list was dropped")??;
                let first = listed
                    .into_iter()
                    .next()
                    .context("the host's copy is empty")?;
                client
                    .clip_files_pull(seq, first.name, dest)
                    .map_err(closed)
            }
            Move::Nothing => Ok(0),
        }
    }

    /// One frame arrived, captured at `pts_ns` on the host's clock.
    fn frame(&mut self, client: &NativeClient, pts_ns: u64) {
        let now = (client.frames_dropped(), client.fec_recovered_shards());
        let (lost, recovered) = (now.0 - self.seen.0, now.1 - self.seen.1);
        self.seen = now;
        let wall = punktfunk_core::quic::wall_clock_ns();
        let latency = super::capture_latency_us(wall, client.clock_offset_now_ns(), pts_ns);
        if let Some(stretch) = self.stretch() {
            stretch.frames += 1;
            stretch.lost += lost;
            stretch.recovered += recovered;
            stretch.latency_us.extend(latency);
        }
    }

    /// Prints the two columns. A frame is late when it took one frame time longer than the
    /// median before the send.
    fn report(mut self, fps: u32, windows: &[WindowRecord], started: std::time::Instant) {
        let end = self.ended.as_ref().map(|(_, at)| *at);
        let secs = match (&self.send, &self.ended) {
            (Some((_, from)), Some((said, to))) => {
                println!("send: {said}");
                to.duration_since(*from).as_secs_f64()
            }
            (Some((_, from)), None) => {
                println!("send: still going when the session ended");
                from.elapsed().as_secs_f64()
            }
            (None, _) => return println!("send: never started"),
        };
        self.during.secs = secs;
        let (sent, mbit) = (self.sent, self.sent as f64 * 8.0 / 1e6 / secs.max(0.001));
        println!("send: {sent} bytes in {secs:.1} s, {mbit:.1} Mbit/s");
        let late_from =
            super::percentile(&mut self.before.latency_us, 0.5) + 1_000_000 / u64::from(fps.max(1));
        let ms = |us: u64| format!("{:.1}", us as f64 / 1000.0);
        let mut rows: Vec<(&str, [String; 2])> = Vec::new();
        let mut row = |name, f: &mut dyn FnMut(&mut Stretch) -> String| {
            rows.push((name, [f(&mut self.before), f(&mut self.during)]));
        };
        row("seconds", &mut |s| format!("{:.1}", s.secs));
        row("frames", &mut |s| s.frames.to_string());
        row("frames lost", &mut |s| s.lost.to_string());
        row("frames late", &mut |s| {
            let late = s.latency_us.iter().filter(|&&us| us > late_from);
            late.count().to_string()
        });
        row("shards recovered", &mut |s| s.recovered.to_string());
        // What the host delivered, per report window that closed in the stretch.
        let settled_ms = SETTLED_AFTER.as_millis() as u64;
        let from_ms = self.send.as_ref().map_or(u64::MAX, |(_, at)| {
            at.duration_since(started).as_millis() as u64
        });
        let to_ms = end.map_or(u64::MAX, |at| at.duration_since(started).as_millis() as u64);
        let mut stretch = 0;
        row("video kbit/s", &mut |_| {
            stretch += 1;
            let (from, to) = if stretch == 1 {
                (settled_ms, from_ms)
            } else {
                (from_ms, to_ms)
            };
            let kbps: Vec<u64> = windows
                .iter()
                .filter(|w| w.t_ms >= from && w.t_ms < to)
                .map(|w| u64::from(w.sample.actual_kbps))
                .collect();
            (kbps.iter().sum::<u64>() / kbps.len().max(1) as u64).to_string()
        });
        for (name, p) in [
            ("latency p50 ms", 0.5),
            ("latency p95 ms", 0.95),
            ("latency max ms", 1.0),
        ] {
            row(name, &mut |s| ms(super::percentile(&mut s.latency_us, p)));
        }
        for (name, p) in [
            ("round trip p50 ms", 0.5),
            ("round trip p95 ms", 0.95),
            ("round trip max ms", 1.0),
        ] {
            row(name, &mut |s| ms(super::percentile(&mut s.rtt_us, p)));
        }
        println!("{:<20}{:>10}{:>10}", "", "before", "during");
        for (name, [before, during]) in rows {
            println!("{name:<20}{before:>10}{during:>10}");
        }
    }
}

/// Stream for `seconds`, recording every closed window, then write the file.
///
/// `bitrate_kbps` is the embedder's rate: `0` is Automatic, and anything else is an
/// explicit pin. Negotiated PyroWave Automatic is pinned too; neither kind arms AIMD.
/// `preferred_codec` is `--codec`: PyroWave joins the advertised set only when asked for,
/// as in the hand-built Hello. `tap_test` also types `--tap-test`'s shortcuts ([`send_tap`]).
/// `launch` is `--launch`, and `video_caps` the colour formats the environment claims.
/// `moved` is `--send-file`, `--copy-file` or `--pull-copied`: a [`Move`] that starts
/// [`SEND_AFTER`] in, with the stream's numbers before and during it printed at the end.
#[allow(clippy::too_many_arguments)]
pub fn run(
    connect: &str,
    mode: Mode,
    pin: Option<[u8; 32]>,
    identity: Option<(String, String)>,
    client_name: &str,
    seconds: u64,
    path: &str,
    link: Link,
    profile: &str,
    decoder_hold: bool,
    tap_test: bool,
    bitrate_kbps: u32,
    preferred_codec: CodecPreference,
    launch: Option<String>,
    video_caps: u8,
    moved: Option<Move>,
) -> Result<()> {
    let (host, port) = connect
        .rsplit_once(':')
        .context("--connect wants HOST:PORT")?;
    let port: u16 = port.parse().context("--connect port")?;
    let client = NativeClient::connect(ConnectParams {
        bitrate_kbps,
        video_codecs: punktfunk_core::quic::CODEC_H264
            | punktfunk_core::quic::CODEC_HEVC
            | punktfunk_core::quic::CODEC_AV1
            | if preferred_codec == CodecPreference::Known(Codec::PyroWave) {
                punktfunk_core::quic::CODEC_PYROWAVE
            } else {
                0
            },
        preferred_codec,
        launch,
        video_caps,
        name: Some(client_name.to_string()),
        pin,
        identity,
        ..ConnectParams::new(host, port, mode, std::time::Duration::from_secs(15))
    })
    .map_err(|e| anyhow::anyhow!("connect to the host: {e:?}"))?;
    tracing::info!(
        start_kbps = client.current_bitrate_kbps(),
        pinned = rate_pinned(bitrate_kbps, client.codec),
        codec = client.codec.bit(),
        mode = ?client.mode(),
        "trajectory session open"
    );

    let started = std::time::Instant::now();
    let deadline = started + std::time::Duration::from_secs(seconds);
    let mut windows: Vec<WindowRecord> = Vec::new();
    let mut held: Vec<u64> = Vec::new();
    let mut frames = 0u64;
    let mut dropped = client.frames_dropped();
    let mut hold = Hold::default();
    let mut held_since_window = std::time::Duration::ZERO;
    let mut taps_sent = if tap_test { 0 } else { TAP_STEPS };
    let mut send_test = moved.map(|how| SendTest::new(how, &client));
    while std::time::Instant::now() < deadline && !client.is_session_ended() {
        if let Some(test) = &mut send_test {
            test.tick(&client, started)?;
        }
        let tap_at = std::time::Duration::from_millis(2000 + 400 * taps_sent);
        if taps_sent < TAP_STEPS && started.elapsed() >= tap_at {
            send_tap(&client, taps_sent);
            taps_sent += 1;
        }
        // Pull at the wire's pace: a client that lets the frame channel back up
        // makes the pump drop frames, which would read as a damaged link.
        if let Ok(f) = client.next_frame(std::time::Duration::from_millis(20)) {
            frames += 1;
            if let Some(test) = &mut send_test {
                test.frame(&client, f.pts_ns);
            }
            // What a decoder loop does with each AU: a forward gap asks for an
            // intra refresh or a keyframe. Those asks are half of what a report
            // window is judged on, so a recorder that skipped them would show a
            // damaged link as a clean one.
            let gap = client.note_frame_index(f.frame_index) > 0;
            let now_dropped = client.frames_dropped();
            let lost = now_dropped > dropped;
            dropped = now_dropped;
            if decoder_hold {
                held_since_window += hold.on_frame(&client, gap, lost, f.flags);
            } else if lost {
                // Backstop for an AU parity could not repair: infinite GOP
                // conceals a reference-missing frame, so nothing else asks.
                let _ = client.request_keyframe();
            }
        }
        let batch = client.take_abr_windows();
        if !batch.is_empty() {
            held.resize(held.len() + batch.len(), 0);
            // The drain runs every ≤20 ms and a window closes every 750 ms, so a
            // batch is one window in all but a stall; the held time goes to its
            // last member.
            if let Some(last) = held.last_mut() {
                *last = held_since_window.as_millis() as u64;
            }
            held_since_window = std::time::Duration::ZERO;
            windows.extend(batch);
        }
    }
    let tail = client.take_abr_windows();
    held.resize(held.len() + tail.len(), 0);
    windows.extend(tail);
    held.resize(windows.len(), 0);
    let duration_ms = started.elapsed().as_millis() as u64;

    let out = std::fs::File::create(path).with_context(|| format!("create {path}"))?;
    let ramp = client.abr_ramp();
    let row = write_trajectory(
        out,
        ramp.as_ref(),
        &windows,
        &held,
        profile,
        duration_ms,
        frames,
        link,
    )?;
    println!("{}", metrics::HEADER);
    println!("{row}");
    if let Some(test) = send_test {
        test.report(mode.refresh_hz, &windows, started);
    }
    Ok(())
}

/// `--tap-test` sends this many shortcuts, 400 ms apart: F10 and Shift+Tab, five times each.
const TAP_STEPS: u64 = 10;

/// `--tap-test`'s shortcut `step`: F10 when even, Shift+Tab when odd. Each release is a tap
/// release, so the client holds the keys down for a game that reads them once per frame.
fn send_tap(client: &NativeClient, step: u64) {
    use punktfunk_core::input::{InputEvent, InputKind};
    let (name, vks): (&str, &[u32]) = if step % 2 == 0 {
        ("F10", &[0x79])
    } else {
        ("Shift+Tab", &[0x10, 0x09])
    };
    let key = |kind, code| InputEvent {
        kind,
        _pad: [0; 3],
        code,
        x: 0,
        y: 0,
        flags: 0,
    };
    for &vk in vks {
        let _ = client.send_input(&key(InputKind::KeyDown, vk));
    }
    for &vk in vks.iter().rev() {
        let _ = client.send_input(&key(InputKind::KeyUp, vk).tap_release());
    }
    tracing::info!(round = step / 2 + 1, keys = name, "tap test: shortcut sent");
}

/// One JSON line per window, then the summary. Returns the summary's
/// [`metrics::HEADER`] row.
#[allow(clippy::too_many_arguments)]
fn write_trajectory(
    mut out: impl Write,
    ramp: Option<&punktfunk_core::abr::RampRecord>,
    windows: &[WindowRecord],
    held: &[u64],
    profile: &str,
    duration_ms: u64,
    frames: u64,
    link: Link,
) -> Result<String> {
    if let Some(r) = ramp {
        write!(out, "{}", ramp_json(r)).context("write the ramp")?;
    }
    for (w, held_ms) in windows.iter().zip(held.iter().chain(std::iter::repeat(&0))) {
        writeln!(out, "{}", window_json(w, *held_ms)).context("write a window")?;
    }
    let (m, row) = summary(profile, windows, duration_ms, link);
    writeln!(
        out,
        concat!(
            r#"{{"summary":"{}","windows":{},"frames":{},"duration_ms":{},"#,
            r#""under5_pct":{},"to90_s":{},"cuts_per_10min":{},"lost_per_10min":{},"#,
            r#""queue_p95_ms":{},"over_cap_kb_10s":{},"blip_recover_s":{},"#,
            r#""fairness_x1000":{},"decisions_fnv1a":"{:08x}"}}"#
        ),
        profile,
        windows.len(),
        frames,
        duration_ms,
        m.under5_pct,
        m.to90_s,
        m.cuts_per_10min,
        m.lost_per_10min,
        m.queue_p95_ms,
        m.over_cap_kb_10s,
        m.blip_recover_s,
        m.fairness_x1000,
        m.decisions_fnv1a,
    )
    .context("write the summary")?;
    Ok(row)
}

#[cfg(test)]
mod tests {
    use super::*;
    use punktfunk_core::abr::{Reason, WindowSample};

    fn rec(t_ms: u64, rate_kbps: u32, request_kbps: Option<u32>, dropped: u64) -> WindowRecord {
        let now = std::time::Instant::now();
        WindowRecord {
            t_ms,
            rate_kbps,
            request_kbps,
            sample: WindowSample {
                now,
                dropped,
                loss_ppm: 0,
                owd_mean_us: Some(12_000),
                delay: None,
                decode_mean_us: None,
                decoded: 0,
                encode_mean_us: None,
                actual_kbps: rate_kbps * 9 / 10,
                flushed: false,
                backlog: false,
                recovery_kf: 0,
                starved_kf: 0,
                activity: punktfunk_core::abr::WindowActivity::Active(30),
                head: 0,
                mid: 0,
                tail: 0,
                sock_drops: 0,
            },
            discarded: false,
            reason: Reason::Clean,
        }
    }

    /// `"key":value` out of one JSON line. The recorded file is the rig's
    /// output format, so a test that re-reads it proves the format too.
    fn field<'a>(line: &'a str, key: &str) -> &'a str {
        let at = line
            .find(&format!("\"{key}\":"))
            .unwrap_or_else(|| panic!("{key} missing from {line}"))
            + key.len()
            + 3;
        let rest = &line[at..];
        let end = rest.find([',', '}']).unwrap_or(rest.len());
        rest[..end].trim_matches('"')
    }

    /// The summary is what the window lines add up to. Written to a file,
    /// read back, re-scored from the lines alone: the two must agree, or the
    /// trajectory and its summary describe different sessions.
    #[test]
    fn a_recorded_files_summary_is_what_its_window_lines_add_up_to() {
        let mut ws: Vec<WindowRecord> = (0..8)
            .map(|i| rec(750 * (i + 1), if i < 4 { 4_000 } else { 18_000 }, None, 0))
            .collect();
        ws[2].request_kbps = Some(3_000);
        ws[2].sample.dropped = 5;
        let link = Link {
            achievable_kbps: 20_000,
            capacity_kbps: 0,
        };
        let path = std::env::temp_dir().join("pf-abr-rig-trajectory-test.jsonl");
        let file = std::fs::File::create(&path).expect("create the trajectory");
        write_trajectory(file, None, &ws, &[], "wan_wg_12", 6_000, 400, link).expect("write it");
        let text = std::fs::read_to_string(&path).expect("read it back");
        let _ = std::fs::remove_file(&path);

        let mut lines: Vec<&str> = text.lines().filter(|l| !l.contains("\"ramp")).collect();
        let summary_line = lines.pop().expect("the summary is the last line");
        let reread: Vec<metrics::MetricWindow> = lines
            .iter()
            .map(|l| metrics::MetricWindow {
                t_ms: field(l, "t_ms").parse().unwrap(),
                rate_kbps: field(l, "target_kbps").parse().unwrap(),
                request_kbps: field(l, "request_kbps").parse().ok(),
                dropped: field(l, "lost_frames").parse().unwrap(),
                discarded: field(l, "discarded") == "true",
            })
            .collect();
        let owd: Vec<u32> = lines
            .iter()
            .map(|l| field(l, "owd_mean_us").parse::<u32>().unwrap() / 1_000)
            .collect();
        let scored = metrics::measure(&metrics::Run {
            sessions: &[&reread],
            owd_ms: &owd,
            base_delay_ms: owd.iter().copied().min().unwrap_or(0),
            duration_ms: 6_000,
            achievable_kbps: 20_000,
            offered_10s: 0,
            capacity_10s: 0,
            blip_at_ms: None,
        });
        for (key, got) in [
            ("under5_pct", scored.under5_pct),
            ("to90_s", scored.to90_s),
            ("cuts_per_10min", scored.cuts_per_10min),
            ("lost_per_10min", scored.lost_per_10min),
            ("queue_p95_ms", scored.queue_p95_ms),
        ] {
            assert_eq!(
                field(summary_line, key),
                got.to_string(),
                "{key} in the summary against the window lines"
            );
        }
        // And the numbers are the ones this run actually produced: half the
        // windows under 5 Mbps, one cut, five lost frames, and 18 000 is 90 %
        // of 20 000 — reached by the window that closed at 3 750 ms.
        assert_eq!(scored.under5_pct, 50);
        assert_eq!(scored.to90_s, 3);
        assert_eq!(scored.cuts_per_10min, 100, "one cut in six seconds");
        assert_eq!(scored.lost_per_10min, 500);
        assert_eq!(scored.queue_p95_ms, 0, "a flat 12 ms owd is all base delay");
        assert_eq!(field(summary_line, "windows"), "8");
        assert_eq!(field(summary_line, "frames"), "400");
    }

    /// A window line carries the driver's own numbers, and the fields the rig
    /// reads back are where it left them.
    #[test]
    fn a_window_line_is_readable_json() {
        let mut w = rec(1_500, 9_800, Some(6_800), 2);
        w.discarded = true;
        w.reason = Reason::Owd;
        // The three delay columns are distinct numbers here: a recorder that
        // wired the slope into the mean would read the same either way.
        w.sample.delay = Some(punktfunk_core::abr::DelayTrend {
            samples: 30,
            mean_us: 41_000,
            rise_us: 7_000,
            last_us: 52_000,
        });
        let line = window_json(&w, 480);
        for want in [
            r#""t_ms":1500"#,
            r#""target_kbps":9800"#,
            r#""request_kbps":6800"#,
            r#""delivered_kbps":8820"#,
            r#""lost_frames":2"#,
            r#""owd_mean_us":12000"#,
            r#""decode_mean_us":null"#,
            r#""delay_mean_us":41000"#,
            r#""delay_rise_us":7000"#,
            r#""delay_last_us":52000"#,
            r#""discarded":true"#,
            r#""held_ms":480"#,
            r#""reason":"Owd""#,
        ] {
            assert!(line.contains(want), "{want} missing from {line}");
        }
    }

    /// A lost frame freezes the picture; the P-frames after it do not thaw it,
    /// however many arrive and however contiguous their indexes. Only a frame
    /// carrying the re-anchor does — and while frozen the client asks once per
    /// [`KEYFRAME_REQUEST_MIN_INTERVAL`], which is what the controller counts.
    #[test]
    fn a_held_picture_thaws_on_a_keyframe_and_not_on_p_frames() {
        const PIC: u32 = 0x1;
        const IDR: u32 = PIC | (punktfunk_core::packet::FLAG_SOF as u32);
        let t0 = std::time::Instant::now();
        let at = |ms: u64| t0 + std::time::Duration::from_millis(ms);
        let mut h = Hold::default();

        // Clean stream: nothing held, nothing asked.
        assert_eq!(
            h.step(false, false, PIC, at(0)),
            (std::time::Duration::ZERO, false)
        );
        // A lost frame freezes it and asks straight away.
        let (held, ask) = h.step(false, true, PIC, at(10));
        assert!(ask && held.is_zero(), "the loss freezes and asks");
        // Eight P-frames over 250 ms: still frozen, and the ask is throttled to
        // one per 100 ms rather than one per frame.
        let asks = (1..=8)
            .map(|i| h.step(false, false, PIC, at(10 + i * 30)))
            .filter(|(held, ask)| {
                assert!(held.is_zero(), "a P-frame does not thaw a broken reference");
                *ask
            })
            .count();
        assert_eq!(asks, 2, "one ask per 100 ms over 240 ms, not one per frame");
        // The keyframe thaws it, and reports the freeze it ended.
        let (held, _) = h.step(false, false, IDR, at(300));
        assert_eq!(held.as_millis(), 290);
        // Thawed: the next P-frame is ordinary again.
        assert_eq!(
            h.step(false, false, PIC, at(320)),
            (std::time::Duration::ZERO, false)
        );
    }

    /// A host that never answers must not freeze the picture for ever: the
    /// client gives up after [`HOLD_GIVE_UP`] and shows what it has.
    #[test]
    fn a_hold_nobody_answers_gives_up() {
        let t0 = std::time::Instant::now();
        let mut h = Hold::default();
        h.step(true, false, 0x1, t0);
        assert!(h.step(false, false, 0x1, t0 + HOLD_GIVE_UP / 2).0.is_zero());
        let (held, _) = h.step(false, false, 0x1, t0 + HOLD_GIVE_UP);
        assert_eq!(held, HOLD_GIVE_UP, "gave up and resumed on a P-frame");
    }

    /// Automatic inter-coded sessions are governed; explicit rates and an
    /// Automatic PyroWave negotiation are both pins.
    #[test]
    fn trajectory_names_both_kinds_of_pinned_session() {
        assert!(!rate_pinned(0, Codec::H265));
        assert!(rate_pinned(20_000, Codec::H265));
        assert!(rate_pinned(0, Codec::PyroWave));
    }

    #[test]
    fn a_link_spec_takes_one_or_two_numbers() {
        assert_eq!(
            Link::parse("12000:12500").map(|l| (l.achievable_kbps, l.capacity_kbps)),
            Some((12_000, 12_500))
        );
        assert_eq!(
            Link::parse("12000").map(|l| (l.achievable_kbps, l.capacity_kbps)),
            Some((12_000, 0))
        );
        assert!(Link::parse("fast").is_none());
    }
}
