//! The seams between the Switch's and PS5's shared program and whatever it runs on.
//!
//! Each of those clients implements them twice in its own crates, for the console and for a
//! developer box, and [`fake`] implements them for tests. The client's binary builds one
//! [`Platform`] and hands it to the run loop; nothing here names a console API, a Vulkan handle
//! or a file path outside [`Storage::data_dir`]. The contract tests in `tests/seams.rs` are the
//! spec.

pub mod fake;

use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::Arc;

use anyhow::Result;
use punktfunk_core::quic;
use punktfunk_core::quic::Codec;

use crate::core::caps::VideoCaps;
use crate::core::media::VideoSink;

/// Everything the application needs from below, built once by the binary.
pub struct Platform {
    pub display: Box<dyn Display>,
    pub video: Arc<dyn VideoDecoders>,
    pub audio: Arc<dyn AudioOut>,
    pub pads: Box<dyn Pads>,
    pub storage: Arc<dyn Storage>,
    pub lifecycle: Box<dyn Lifecycle>,
    /// A second log destination beside the file: the console's own log (nxlink's stdout, klog),
    /// stderr on a dev box.
    pub log: Option<Box<dyn Write + Send>>,
    pub device: DeviceInfo,
    pub title: Title,
}

/// What the client's binary knows of itself at build time: its names, version, shell and the
/// labels on its pads. The run loop reads every difference between the consoles from here or
/// from the traits, never from a console's name.
pub struct Title {
    /// The log files' name: `punktfunk-switch`, `punktfunk-ps5`.
    pub app: &'static str,
    /// The packaged version, for the data folder and the log files' names.
    pub version: &'static str,
    /// The version with the pins it was built from: About, the first log line and a test run.
    pub build: String,
    /// The console shell this client draws.
    pub shell: pf_console_ui::Platform,
    /// The shortcut set this client's pads run.
    pub shortcuts: pf_client_core::shortcuts::Client,
    /// The console's name in About and in a host's list of requests.
    pub name: &'static str,
    /// What the host's device list calls this console, before its firmware. Empty sends none.
    pub label: &'static str,
    /// The folder the title was installed to, searched before the data folder for `launch.json`
    /// and the test-run files. `None` where the data folder is the only one.
    pub install_dir: Option<std::path::PathBuf>,
    /// The third-party notices the client ships, deflated, for the Licences screen.
    pub notices: &'static [u8],
    /// The wire bits under the labels A, B, X and Y. A confirms and B backs.
    pub face: [u32; 4],
    /// The kinds this console's own pads are, which the dial's Controller type steps through
    /// after Automatic and before the shared order.
    pub own_pads: &'static [crate::core::model::GamepadType],
    /// Automatic bitrate's ceiling in Mbit/s: what this console's receive path takes. `None` is
    /// core's own.
    pub abr_max_mbps: Option<u32>,
    /// The capacity probe's burst in kbit/s. `None` is core's own, twice the stream's cap.
    pub abr_probe_kbps: Option<u32>,
}

/// What the logs and the About screen say about the machine.
#[derive(Clone, Debug, Default)]
pub struct DeviceInfo {
    /// `switch`, `ps5`, `host` or `fake`.
    pub platform: &'static str,
    pub model: String,
    pub firmware: String,
    /// The graphics driver and its pin (`NVK <mesa pin>`, `RADV <mesa> <patch set>`).
    pub gpu: String,
    /// How the UI layer draws: backend, size, and why it fell back to the CPU.
    pub ui: String,
    /// Launched as an applet (from the Switch's album), with a fraction of the title's memory.
    pub applet_mode: bool,
    /// The system's UI language as BCP-47 tags, most preferred first. Empty reads as English.
    pub languages: Vec<String>,
    /// The system's font files for what Geist lacks (Han, kana, Hangul), most fitting first.
    /// Empty where Skia has a font manager to ask, or where the faces come as bytes
    /// ([`Lifecycle::fallback_fonts`]).
    pub fonts: Vec<std::path::PathBuf>,
}

/// Refresh rate of the scan-out, in millihertz (60 000, 59 940, 119 880).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refresh(pub u32);

impl Refresh {
    pub fn hz(self) -> u32 {
        (self.0 + 500) / 1000
    }

    pub fn period_ns(self) -> u64 {
        1_000_000_000_000 / u64::from(self.0.max(1))
    }
}

/// How a stream picture sits in the output.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fit {
    /// Scaled to fit with bars; never cropped.
    #[default]
    Contain,
    /// Scaled to fill; the overflow is cropped.
    Cover,
    /// Stretched to the output.
    Stretch,
}

/// The console's operation mode; the stream mode follows it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OperationMode {
    Handheld,
    #[default]
    Docked,
}

/// The one output and its frame loop. Lives on the main thread: Skia is not `Send`.
pub trait Display {
    /// The swapchain extent (1280×720 handheld and 1920×1080 docked on the Switch, 3840×2160 on a
    /// PS5).
    fn size(&self) -> (u32, u32);

    /// The UI canvas [`Self::frame`] hands out; may be smaller than the output and scaled up.
    fn ui_size(&self) -> (u32, u32) {
        self.size()
    }

    fn refresh(&self) -> Refresh;

    /// Handheld or docked. A console that is never handheld, and a dev box, is docked.
    fn mode(&self) -> OperationMode {
        OperationMode::Docked
    }

    /// Draws one frame and presents it at the next vblank: the newest due stream picture
    /// (when [`Self::set_stream`] is on), then `ui` over it on a transparent layer while
    /// [`Self::set_ui_layer`] has it on. Blocks until the output takes a frame, so a loop that
    /// calls this every turn runs at the refresh rate.
    fn frame(&mut self, ui: &mut dyn FnMut(&skia_safe::Canvas)) -> Result<FrameReport>;

    /// Whether a stream picture waits to be shown, after at most `timeout`. A display with no
    /// picture queue answers at once, and its loop then presents every vblank.
    fn wait_picture(&self, _timeout: std::time::Duration) -> bool {
        true
    }

    /// Whether the stream layer shows. Off, the UI draws over black, the UI layer is on and a
    /// waiting picture is dropped.
    fn set_stream(&mut self, on: bool, fit: Fit);

    /// Whether [`Self::frame`] draws and blends the UI layer. A stream turns it off while its
    /// overlay is empty, which spares a full-screen clear, flush and blend each frame.
    fn set_ui_layer(&mut self, _on: bool) {}

    /// Whether [`Self::frame`] sharpens the stream picture as it draws it. A display with no
    /// sharpen pass ignores it.
    fn set_sharpen(&mut self, _on: bool) {}

    /// The last presented frame as tightly packed RGBA, for test-run bundles.
    fn read_back(&mut self) -> Result<Option<Rgba>>;
}

/// What one presented frame cost.
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameReport {
    /// A vblank went by with nothing new presented, or with a stream picture waiting that it
    /// could have shown.
    pub missed: bool,
    /// The stream picture shown this frame was new.
    pub new_picture: bool,
    /// Decode-complete to present, for the picture shown, when it was new.
    pub decode_to_present_us: Option<u32>,
    /// Decoded pictures dropped unseen since the last frame, passed over for a newer one: a
    /// display with one picture slot counts each one replaced there.
    pub replaced: u32,
    /// Decoded pictures dropped unseen since the last frame, pushed out of a full smoothing queue.
    pub overflow: u32,
    /// How long an earlier frame's composition ran on the GPU (the one whose slot this frame
    /// reused), where the GPU can time it.
    pub gpu_us: Option<u32>,
}

/// A read-back frame.
pub struct Rgba {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// The decode lanes. A sink opened here feeds the [`Display`]'s stream layer.
pub trait VideoDecoders: Send + Sync {
    /// What this device decodes; read once at startup into [`crate::core::caps`].
    fn caps(&self) -> VideoCaps;

    /// Opens the decoder for the negotiated stream.
    fn open(&self, spec: &StreamSpec) -> Result<Box<dyn VideoSink>>;

    /// The decoder [`Self::open`] picks for `codec`, as the stats overlay names it.
    fn lane_name(&self, codec: Codec) -> &'static str;

    /// Slices per H.264 or HEVC picture the decoder wants: it decodes them on several cores. The
    /// host cuts a picture only when asked. `0`, the default, takes whole pictures.
    fn slices(&self) -> u8 {
        0
    }

    /// The most pixels a second the decoder keeps up with in `codec`. A session asks for 60 Hz
    /// past it. `None`, the default, is no ceiling.
    fn max_pixel_rate(&self, _codec: Codec) -> Option<u64> {
        None
    }
}

/// What the handshake settled on, as a decoder needs it.
#[derive(Clone)]
pub struct StreamSpec {
    pub codec: Codec,
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u32,
    pub color: quic::ColorInfo,
    pub bit_depth: u8,
    pub chroma444: bool,
    /// Bytes per shard on the wire, which a chunk-aligned AU is cut into.
    pub shard_payload: usize,
    /// The smoothness budget in frames, `1..=3`; `0` is the latency intent (newest picture wins).
    pub smoothing: usize,
    /// The session's overlay figures: lanes note decode, the presenter notes display.
    pub hud: Arc<punktfunk_core::hud::Stats>,
    /// Where the presenter leaves each picture's capture-to-glass time for the audio's A/V
    /// sync measure.
    pub video_e2e: VideoE2e,
}

/// The video's capture-to-glass time in core's cells: the presenter writes it, the audio route
/// compares its own against it. `0` until a picture reaches the glass.
#[derive(Clone, Debug, Default)]
pub struct VideoE2e {
    e2e_ns: Arc<AtomicU64>,
    /// Host clock minus this one, kept current by core.
    clock_offset_ns: Arc<AtomicI64>,
}

/// A capture-to-glass time past this is a clock step, not a picture.
const E2E_SANE_NS: u64 = 10_000_000_000;

impl VideoE2e {
    pub fn new(e2e_ns: Arc<AtomicU64>, clock_offset_ns: Arc<AtomicI64>) -> Self {
        Self {
            e2e_ns,
            clock_offset_ns,
        }
    }

    /// A picture captured at host time `pts_ns` reached the glass at `displayed_ns`, this
    /// clock's realtime.
    pub fn note(&self, pts_ns: u64, displayed_ns: u64) {
        let offset = self.clock_offset_ns.load(Ordering::Relaxed);
        let e2e = i128::from(displayed_ns) + i128::from(offset) - i128::from(pts_ns);
        if let Ok(ns) = u64::try_from(e2e) {
            if ns > 0 && ns < E2E_SANE_NS {
                self.e2e_ns.store(ns, Ordering::Relaxed);
            }
        }
    }
}

/// The console's audio output. Opening a port is cheap; a session holds one.
pub trait AudioOut: Send + Sync {
    fn open(&self, channels: u8, rate: u32) -> Result<Box<dyn AudioPort>>;

    /// Pads here have voice coils a port can play on, so a session asks the host for haptics.
    fn haptics(&self) -> bool {
        false
    }

    /// A 48 kHz stereo port on the coils of the pad in `slot`: left and right actuator.
    fn open_haptics(&self, _slot: u8) -> Result<Box<dyn AudioPort>> {
        anyhow::bail!("no pad here has voice coils")
    }

    /// Pads here have a speaker a port can play on. The menu's cues use it, and a session asks
    /// the host for the sound a game plays there.
    fn speaker(&self) -> bool {
        false
    }

    /// A 48 kHz stereo port on the speaker of the pad in `slot`.
    fn open_speaker(&self, _slot: u8) -> Result<Box<dyn AudioPort>> {
        anyhow::bail!("no pad here has a speaker")
    }
}

/// One open output port. Interleaved f32 at the opened rate and width.
pub trait AudioPort: Send {
    /// Frames per [`Self::write`]; fixed for the port's life.
    fn grain_frames(&self) -> usize;

    /// Plays exactly one grain, blocking until the device takes it.
    fn write(&mut self, pcm: &[f32]) -> Result<()>;

    /// Frames handed to the device and not yet played, which the next grain queues behind.
    fn queued_frames(&self) -> usize {
        0
    }

    /// How much louder than the host sends it a stream plays now; 1.0 is unchanged. Read before
    /// every grain, so a console that docks mid-stream answers for the output it moved to. The
    /// menu's own sounds play without it.
    fn stream_gain(&self) -> f32 {
        1.0
    }
}

/// Pads a platform reports at once: each [`PadSample::slot`] is below this.
pub const PAD_SLOTS: usize = 4;

/// One pad's state at one instant, already in punktfunk's wire vocabulary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PadSample {
    /// Stable slot, below [`PAD_SLOTS`]: one per signed-in user.
    pub slot: u8,
    pub kind: PadKind,
    /// `punktfunk_core::input::gamepad::BTN_*` bits.
    pub buttons: u32,
    /// Sticks in the wire's range and sign (+y is up).
    pub lx: i16,
    pub ly: i16,
    pub rx: i16,
    pub ry: i16,
    pub lt: u8,
    pub rt: u8,
    /// Fingers on the pad's touchpad, in the pad's own order.
    pub touch: [Option<PadTouch>; 2],
    /// Motion a pad reports with its sample. `None` from a pad with no sensors, while the shell
    /// holds the pad, and where the platform reads motion apart ([`Pads::motion`]).
    pub motion: Option<PadMotion>,
}

/// One finger on a pad's touchpad.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PadTouch {
    /// The pad's own number for this contact: the same while the finger stays down.
    pub id: u8,
    /// `0..=65535` across the surface, origin top-left, +y down.
    pub x: u16,
    pub y: u16,
}

/// A pad's gyro (pitch, yaw, roll) and accelerometer in the wire's units:
/// `gamepad::MOTION_GYRO_LSB_PER_DEG_S` and `MOTION_ACCEL_LSB_PER_G`, +y up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PadMotion {
    pub gyro: [i16; 3],
    pub accel: [i16; 3],
}

/// What a pad is. A pad the platform does not name is `Other`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PadKind {
    #[default]
    Other,
    /// Two Joy-Cons used as one pad: attached in handheld, or held one in each hand.
    JoyConPair,
    /// One Joy-Con held sideways.
    JoyConLeft,
    JoyConRight,
    SwitchPro,
    DualSense,
    DualSenseEdge,
}

/// One sample of a sensor the platform reads apart from the pad's sample ([`Pads::motion`]), in
/// the wire's frame, SDL's: +x right, +y up, +z toward the player.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Motion {
    /// Rotation about each axis, rad/s.
    pub gyro: [f32; 3],
    /// In g; a pad lying still reads +1 on y.
    pub accel: [f32; 3],
    /// The sensor's sampling number: a counter that moves with each new sample, not a clock.
    pub sampling_number: u64,
}

/// One finger on the console's own screen.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TouchPoint {
    /// Stable while the finger stays down.
    pub id: u32,
    /// 0.0..=1.0 across the screen from its top-left corner.
    pub x: f32,
    pub y: f32,
}

/// What the host asked a pad to do.
#[derive(Clone, Debug, PartialEq)]
pub enum PadFeedback {
    /// Motor levels, 0..=65535.
    Rumble {
        low: u16,
        high: u16,
    },
    /// A game's Switch rumble report, `[left, right]`: both bands of each side at the game's
    /// frequencies.
    Hd([pf_client_core::switch_rumble::Bands; 2]),
    Light {
        r: u8,
        g: u8,
        b: u8,
    },
    /// The `DualSense` trigger parameter block for L2 (`which` 0) or R2 (1). Empty turns it off.
    Trigger {
        which: u8,
        effect: Vec<u8>,
    },
    /// Who drives the pad's coils: the haptics port, or the motors' rumble.
    Haptics(bool),
}

/// A key a TV remote has and a keyboard does not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteKey {
    Back,
    Menu,
}

/// What a keyboard, a mouse or a TV remote did. A remote's arrows and OK are the keyboard's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum KeyMouse {
    /// A key by its wire code, a Windows virtual key. `repeat` is the system's own repeat of a
    /// key that stays down.
    Key { vk: u8, down: bool, repeat: bool },
    /// The press; its release says nothing.
    Remote(RemoteKey),
    /// A move, a button or a scroll, as the wire carries it.
    Mouse(punktfunk_core::input::InputEvent),
}

/// Every pad the console reports. Polled by the input thread.
pub trait Pads: Send {
    /// Appends one sample per connected pad.
    fn poll(&mut self, out: &mut Vec<PadSample>);

    fn feedback(&mut self, slot: u8, feedback: &PadFeedback);

    /// Puts every pad's lightbar, triggers and motors back as the system had them.
    fn release_all(&mut self);

    /// The latest motion sample of the pad in `slot`, after a [`Self::poll`]; `None` without
    /// a sensor.
    fn motion(&mut self, _slot: u8) -> Option<Motion> {
        None
    }

    /// A stream starts with `settings`, before its first poll. Pads with a setting of their own,
    /// a handheld gyro say, read it here; the stream reads none of it.
    fn stream_starts(&mut self, _settings: &crate::services::store::Settings) {}

    /// The fingers on the screen now, replacing `out`'s contents. Nothing without a touch
    /// screen, or while the screen is off in the dock.
    fn touches(&mut self, out: &mut Vec<TouchPoint>) {
        out.clear();
    }

    /// Whether the console has a screen [`Self::touches`] reads.
    fn touch_screen(&self) -> bool {
        false
    }

    /// Appends what keyboards, mice and remotes did since the last call, in order. Nothing on a
    /// console with pads alone.
    fn keys(&mut self, _out: &mut Vec<KeyMouse>) {}
}

/// Where identity, settings, logs and bundles live.
pub trait Storage: Send + Sync {
    fn data_dir(&self) -> &Path;
}

/// What the system tells the title, polled once a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemEvent {
    /// The system's menu opened over the title: release held input.
    FocusLost,
    FocusGained,
    /// The console is going to sleep: end the session cleanly.
    Suspend,
    Resume,
    /// The console was docked or undocked: the display's size and mode changed.
    OperationMode(OperationMode),
}

/// The title's life. [`Self::exit`] is the only way out: returning from `main` is a crash on
/// the console.
pub trait Lifecycle {
    fn hide_splash(&self);
    fn poll_events(&mut self, out: &mut Vec<SystemEvent>);
    fn exit(&self) -> !;

    /// The clocks the system runs the title at now, for the logs. `None` where they cannot be
    /// read: a dev box, or a console before firmware 8.0.0.
    fn clocks(&self) -> Option<Clocks> {
        None
    }

    /// The socket calls made since the title started, for the logs. `None` where nothing counts
    /// them: a dev box.
    fn socket_calls(&self) -> Option<SocketCalls> {
        None
    }

    /// Every request the title sent a system service since it started, for the logs. `None`
    /// where nothing counts them: a dev box.
    fn system_calls(&self) -> Option<SystemCalls> {
        None
    }

    /// The CPU time each of the title's named threads has used since it started, in
    /// nanoseconds, for the logs. Empty where it cannot be read.
    fn thread_cpu(&self) -> Vec<(String, u64)> {
        Vec::new()
    }

    /// Shows the system's keyboard over the title and blocks until the player closes it: the
    /// text they confirmed, or `None` when they cancelled or there is no such keyboard. A stream asks
    /// for it only where the console's own keys do not write the system's first language.
    fn keyboard(&mut self) -> Option<String> {
        None
    }

    /// Whether [`Self::keyboard`] has a system keyboard to show. Without one every stream types on the
    /// console's own keyboard, and with one a stream still does in a language of Latin letters.
    fn has_keyboard(&self) -> bool {
        false
    }

    /// The system's faces for the chars Geist lacks (Han, kana, Hangul), most preferred first,
    /// where Skia has no system font manager. Empty where Skia finds the system's fonts itself.
    fn fallback_fonts(&self) -> &[&'static [u8]] {
        &[]
    }
}

/// The console's socket calls since the title started.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SocketCalls {
    pub polls: u64,
    pub batch_reads: u64,
    pub batch_datagrams: u64,
    pub batch_read_ns: u64,
    pub recvs: u64,
    pub recv_froms: u64,
    pub sends: u64,
    pub send_tos: u64,
}

impl SocketCalls {
    /// One summary of the calls since `before`, `secs` ago, as rates a second.
    pub fn window(&self, before: &Self, secs: f64) -> String {
        let reads = self.batch_reads - before.batch_reads;
        let datagrams = self.batch_datagrams - before.batch_datagrams;
        let read_ns = self.batch_read_ns - before.batch_read_ns;
        let polls = self.polls - before.polls;
        let recvs = self.recvs - before.recvs;
        let recv_froms = self.recv_froms - before.recv_froms;
        let sends = self.sends - before.sends;
        let send_tos = self.send_tos - before.send_tos;
        let total = polls + reads + recvs + recv_froms + sends + send_tos;
        let rate = |n: u64| n as f64 / secs.max(0.001);
        let each = |n: u64| n as f64 / reads.max(1) as f64;
        let per_datagram_us = read_ns as f64 / datagrams.max(1) as f64 / 1e3;
        let read_share = read_ns as f64 / (secs.max(0.001) * 1e7);
        format!(
            "socket calls {secs:.1}s: {:.0}/s | poll {:.0}, recvmmsg {:.0} ({:.1} datagrams, {:.0} us each), recv {:.0}, \
             recvfrom {:.0}, send {:.0}, sendto {:.0} a second | {per_datagram_us:.0} us a datagram, \
             {read_share:.0}% of the window in recvmmsg",
            rate(total),
            rate(polls),
            rate(reads),
            each(datagrams),
            each(read_ns) / 1e3,
            rate(recvs),
            rate(recv_froms),
            rate(sends),
            rate(send_tos),
        )
    }
}

/// Every request the title's threads sent a system service since it started, with the time
/// they spent in them. `nv` is the graphics driver service's share by device: the GPU, NVDEC,
/// the VIC, the events both wait on, memory maps and anything else, calls then nanoseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SystemCalls {
    pub calls: u64,
    pub ns: u64,
    pub nv: [(u64, u64); 6],
    /// Devices the title has opened at the graphics driver service, ever.
    pub nv_opens: u64,
    pub poll_ns: u64,
    pub send_to_ns: u64,
}

impl SystemCalls {
    /// One summary of the requests since `before`, `secs` ago: each kind as calls a second and
    /// the share of the window its callers spent in it, which passes 100% when threads wait at
    /// once. A poll and an event wait block by design. Any other time is the service's work or
    /// a wait for the one core the system serves every request on.
    pub fn window(
        &self,
        before: &Self,
        sockets: &SocketCalls,
        sockets_before: &SocketCalls,
        secs: f64,
    ) -> String {
        let secs = secs.max(0.001);
        let rate = |n: u64| n as f64 / secs;
        let share = |ns: u64| ns as f64 / (secs * 1e7);
        let kind = |calls: u64, ns: u64| format!("{:.0} ({:.1}%)", rate(calls), share(ns));
        let reads = sockets.batch_reads - sockets_before.batch_reads;
        let read_ns = sockets.batch_read_ns - sockets_before.batch_read_ns;
        let send_tos = sockets.send_tos - sockets_before.send_tos;
        let send_to_ns = self.send_to_ns - before.send_to_ns;
        let polls = sockets.polls - sockets_before.polls;
        let poll_ns = self.poll_ns - before.poll_ns;
        let untimed = (sockets.recvs - sockets_before.recvs)
            + (sockets.recv_froms - sockets_before.recv_froms)
            + (sockets.sends - sockets_before.sends);
        let nv: Vec<(u64, u64)> = self
            .nv
            .iter()
            .zip(&before.nv)
            .map(|(now, then)| (now.0 - then.0, now.1 - then.1))
            .collect();
        let calls = self.calls - before.calls;
        let ns = self.ns - before.ns;
        let named_calls = reads + send_tos + polls + untimed + nv.iter().map(|d| d.0).sum::<u64>();
        let named_ns = read_ns + send_to_ns + poll_ns + nv.iter().map(|d| d.1).sum::<u64>();
        format!(
            "system calls {secs:.1}s: {:.0}/s, {:.0}% of the window | sockets: recvmmsg {}, sendto {}, poll {} waiting | \
             graphics: gpu {}, nvdec {}, vic {}, events {} waiting, maps {}, other {}, {} devices opened | the rest {}",
            rate(calls),
            share(ns),
            kind(reads, read_ns),
            kind(send_tos, send_to_ns),
            kind(polls, poll_ns),
            kind(nv[0].0, nv[0].1),
            kind(nv[1].0, nv[1].1),
            kind(nv[2].0, nv[2].1),
            kind(nv[3].0, nv[3].1),
            kind(nv[4].0, nv[4].1),
            kind(nv[5].0, nv[5].1),
            self.nv_opens,
            kind(calls.saturating_sub(named_calls), ns.saturating_sub(named_ns)),
        )
    }
}

/// One summary of the CPU time the named threads used since `before`, `secs` ago, as shares of
/// one core, busiest first. Threads of one name add up.
pub fn thread_window(now: &[(String, u64)], before: &[(String, u64)], secs: f64) -> String {
    let total = |times: &[(String, u64)], name: &str| -> u64 {
        times
            .iter()
            .filter(|(n, _)| n == name)
            .map(|(_, ns)| ns)
            .sum()
    };
    let mut names: Vec<&str> = now.iter().map(|(n, _)| n.as_str()).collect();
    names.sort_unstable();
    names.dedup();
    let mut shares: Vec<(&str, f64)> = names
        .into_iter()
        .map(|name| {
            let used = total(now, name).saturating_sub(total(before, name));
            (name, used as f64 / (secs.max(0.001) * 1e7))
        })
        .collect();
    shares.sort_by(|a, b| b.1.total_cmp(&a.1));
    let list: Vec<String> = shares
        .iter()
        .map(|(name, pct)| format!("{name} {pct:.0}%"))
        .collect();
    format!("threads {secs:.1}s: {} of a core", list.join(", "))
}

/// The CPU, GPU and memory clocks, in Hz.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Clocks {
    pub cpu_hz: u32,
    pub gpu_hz: u32,
    pub emc_hz: u32,
}

impl std::fmt::Display for Clocks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mhz = |hz: u32| f64::from(hz) / 1e6;
        write!(
            f,
            "gpu {:.1} cpu {:.1} emc {:.1} MHz",
            mhz(self.gpu_hz),
            mhz(self.cpu_hz),
            mhz(self.emc_hz)
        )
    }
}
