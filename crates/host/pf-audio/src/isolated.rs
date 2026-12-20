//! The sink and mic of an isolated gamescope session (`design/gamescope-multiuser.md`).
//!
//! The session's apps are pinned to both nodes by name when its gamescope spawns, and some never
//! reopen a stream whose node went away. The nodes therefore live as long as that gamescope: the
//! session holds the [`IsolatedAudio`] while it streams, the display holds it until its teardown,
//! and a reconnect takes the same one.
//!
//! The sink is made before a display's apps start, in every capture mode: WirePlumber 0.4 leaves
//! a stream pinned to a sink that appears after it on the box's output. A display that starts
//! once every earlier one has ended gets a new sink at its session's rate.

use crate::{AudioCapturer, MicFrame, MicPump};
use anyhow::Result;
#[cfg(target_os = "linux")]
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
#[cfg(target_os = "linux")]
use std::sync::Mutex;

/// Owner of one isolated session's sink and mic. Dropping it tells both PipeWire threads to stop
/// and does not wait for them.
pub struct IsolatedAudio {
    sink_name: String,
    mic: MicPump,
    #[cfg(target_os = "linux")]
    sink: Mutex<Option<crate::linux::HeldSink>>,
    /// Displays whose apps play into the sink: started and not yet ended.
    #[cfg(target_os = "linux")]
    displays: AtomicUsize,
    /// A display has played into the current sink. With `displays` at zero, no app does now.
    #[cfg(target_os = "linux")]
    served: AtomicBool,
}

/// Prefix of every isolated session's sink `node.name`; its isolation id follows.
pub const ISOLATED_SINK_PREFIX: &str = "punktfunk-speaker-iso-";

/// Apps are pinned to such a sink by name, so it is never claimed as the box's default.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn is_isolated_sink(name: &str) -> bool {
    name.starts_with(ISOLATED_SINK_PREFIX)
}

impl IsolatedAudio {
    /// Start the mic as `mic_source`. The sink `sink_name` waits for a display or a capture,
    /// which know the session's rate.
    pub fn start(sink_name: String, mic_source: String) -> IsolatedAudio {
        IsolatedAudio {
            sink_name,
            mic: MicPump::start_named(Some(mic_source)),
            #[cfg(target_os = "linux")]
            sink: Mutex::new(None),
            #[cfg(target_os = "linux")]
            displays: AtomicUsize::new(0),
            #[cfg(target_os = "linux")]
            served: AtomicBool::new(false),
        }
    }

    pub fn sink_name(&self) -> &str {
        &self.sink_name
    }

    pub fn mic_sender(&self) -> std::sync::mpsc::SyncSender<MicFrame> {
        self.mic.sender()
    }

    /// The rate of the sink a running display's apps play into, which the next capture reads.
    /// `None` when no such sink lives.
    pub fn held_rate(&self) -> Option<u32> {
        #[cfg(target_os = "linux")]
        {
            let sink = self.sink.lock().unwrap();
            sink.as_ref()
                .filter(|s| s.alive() && !self.stale())
                .map(|s| s.rate_hz())
        }
        #[cfg(not(target_os = "linux"))]
        None
    }

    /// Nothing plays into the sink any more, so the next display or capture makes one at its
    /// own rate. Waits for the node to go.
    pub fn close_sink(&self) {
        #[cfg(target_os = "linux")]
        if let Some(sink) = self.sink.lock().unwrap().take() {
            sink.close();
        }
    }

    /// A display's apps are about to start: make the sink they play into, at `rate_hz` when there
    /// is none or no running display plays into it. The display counts even when that fails, as
    /// its end calls [`Self::display_ends`] all the same. Blocks on PipeWire.
    pub fn display_starts(&self, rate_hz: u32) -> Result<()> {
        #[cfg(target_os = "linux")]
        {
            let mut sink = self.sink.lock().unwrap();
            let made = self.ready_sink(&mut sink, rate_hz).map(|_| ());
            self.displays.fetch_add(1, Ordering::AcqRel);
            made?;
            self.served.store(true, Ordering::Release);
        }
        #[cfg(not(target_os = "linux"))]
        let _ = rate_hz;
        Ok(())
    }

    /// A display that [`Self::display_starts`] announced has ended. Takes no lock: the registry
    /// calls it while it tears the display down.
    pub fn display_ends(&self) {
        #[cfg(target_os = "linux")]
        self.displays.fetch_sub(1, Ordering::AcqRel);
    }

    /// Capture the sink, made at `rate_hz` when none lives. A later open takes the sink as it is:
    /// its apps stay connected, and PipeWire converts to `channels` and `rate_hz`. `keeps_host`:
    /// this session asked the host to go on playing.
    pub(crate) fn open_capture(
        &self,
        channels: u32,
        rate_hz: u32,
        keeps_host: bool,
    ) -> Result<Box<dyn AudioCapturer>> {
        #[cfg(target_os = "linux")]
        {
            let mut sink = self.sink.lock().unwrap();
            let held = self.ready_sink(&mut sink, rate_hz)?;
            crate::linux::open_isolated_capture(channels, rate_hz, held, keeps_host)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = keeps_host;
            crate::open_audio_capture_named(channels, rate_hz, Some(&self.sink_name), false)
        }
    }

    /// Every display that played into the sink has ended.
    #[cfg(target_os = "linux")]
    fn stale(&self) -> bool {
        self.served.load(Ordering::Acquire) && self.displays.load(Ordering::Acquire) == 0
    }

    /// The live sink, replacing one no app plays into any more, or one gone with its daemon.
    #[cfg(target_os = "linux")]
    fn ready_sink<'a>(
        &self,
        sink: &'a mut Option<crate::linux::HeldSink>,
        rate_hz: u32,
    ) -> Result<&'a crate::linux::HeldSink> {
        if self.stale() {
            if let Some(old) = sink.take() {
                old.close();
            }
            self.served.store(false, Ordering::Release);
        }
        match sink.take().filter(crate::linux::HeldSink::alive) {
            Some(live) => {
                tracing::info!(
                    sink = self.sink_name,
                    sink_rate = live.rate_hz(),
                    rate_hz,
                    "held stream sink reused — its apps stay connected"
                );
                Ok(sink.insert(live))
            }
            None => Ok(sink.insert(crate::linux::HeldSink::open(&self.sink_name, rate_hz)?)),
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::{AudioCapSlot, CaptureLease, CaptureRoute};
    use std::path::Path;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    const MIC: &str = "punktfunk-mic-iso-test";

    fn sink(n: u32) -> String {
        format!("{ISOLATED_SINK_PREFIX}test-{n}")
    }

    fn isolated(n: u32) -> Arc<IsolatedAudio> {
        Arc::new(IsolatedAudio::start(sink(n), format!("{MIC}-{n}")))
    }

    /// `object.serial` of the node named `name`, which PipeWire never gives out twice. `pw-cli`
    /// prints it before the name.
    fn serial(name: &str) -> Option<String> {
        let out = std::process::Command::new("pw-cli")
            .args(["ls", "Node"])
            .output()
            .unwrap();
        let want = format!("node.name = \"{name}\"");
        let mut serial = None;
        for line in String::from_utf8_lossy(&out.stdout).lines().map(str::trim) {
            if let Some(v) = line.strip_prefix("object.serial = ") {
                serial = Some(v.to_owned());
            } else if line == want {
                return serial;
            }
        }
        None
    }

    /// The box's configured default sink, as WirePlumber stores it.
    fn default_sink() -> String {
        let out = std::process::Command::new("pw-metadata")
            .args(["0", "default.configured.audio.sink"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn wait_for(what: &str, ready: impl Fn() -> bool) {
        let until = Instant::now() + Duration::from_secs(5);
        while !ready() {
            assert!(Instant::now() < until, "timed out: {what}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    const SEVEN_ONE: &str =
        "front-left,front-right,front-center,lfe,rear-left,rear-right,side-left,side-right";

    /// A PulseAudio client playing until dropped, on a failed assertion too: what a game is.
    struct App(std::process::Child);

    impl App {
        /// 7.1 s16 from `file`, pinned the way a game in the session is (`PULSE_SINK`), or
        /// unpinned like a desktop app. `stays`: it gives up when its sink goes, as some games do.
        fn pacat(pin: Option<&str>, file: &Path, stays: bool) -> App {
            let mut cmd = std::process::Command::new("pacat");
            cmd.args(["--playback", "--raw", "--format=s16le", "--rate=48000"])
                .args(["--channels=8", &format!("--channel-map={SEVEN_ONE}")])
                .arg(file)
                .env_remove("PULSE_SINK");
            if let Some(sink) = pin {
                cmd.env("PULSE_SINK", sink);
            }
            if stays {
                cmd.arg("--property=node.dont-reconnect=true");
            }
            App(cmd.spawn().expect("pacat (pulseaudio-utils) runs"))
        }

        /// Noise on every channel. A game pinned by `PULSE_SINK` that never reconnects, or a
        /// desktop app that follows the default.
        fn noise(pin: Option<&str>) -> App {
            App::pacat(pin, "/dev/urandom".as_ref(), pin.is_some())
        }

        /// The sink its stream plays into, by `node.name`.
        fn sink(&self) -> Option<String> {
            let out = std::process::Command::new("pactl")
                .args(["list", "sink-inputs"])
                .output()
                .unwrap();
            let pid = format!("application.process.id = \"{}\"", self.0.id());
            let mut index = None;
            for line in String::from_utf8_lossy(&out.stdout).lines().map(str::trim) {
                if let Some(v) = line.strip_prefix("Sink: ") {
                    index = Some(v.to_owned());
                } else if line == pid {
                    let out = std::process::Command::new("pactl")
                        .args(["list", "short", "sinks"])
                        .output()
                        .unwrap();
                    let sinks = String::from_utf8_lossy(&out.stdout).into_owned();
                    return sinks.lines().find_map(|l| {
                        let mut f = l.split('\t');
                        (f.next() == index.as_deref())
                            .then(|| f.next().unwrap_or_default().to_owned())
                    });
                }
            }
            None
        }
    }

    impl Drop for App {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// A file of `seconds` of 7.1 s16 where channel `i` carries `levels[i]` as a 1 kHz tone.
    fn tone_file(tag: &str, levels: [i16; 8], seconds: usize) -> std::path::PathBuf {
        let file = std::env::temp_dir().join(format!("pf-{tag}-{}.raw", std::process::id()));
        let mut bytes = Vec::with_capacity(48_000 * seconds * 16);
        for n in 0..48_000 * seconds {
            let s = (n as f32 * 1000.0 * std::f32::consts::TAU / 48_000.0).sin();
            for level in levels {
                bytes.extend_from_slice(&((s * level as f32) as i16).to_le_bytes());
            }
        }
        std::fs::write(&file, bytes).unwrap();
        file
    }

    /// The capture a session opens for `audio`.
    fn session(
        audio: &Arc<IsolatedAudio>,
        channels: u32,
        rate_hz: u32,
        keeps_host: bool,
    ) -> CaptureLease {
        let route = CaptureRoute {
            isolated: Some(audio.clone()),
            keeps_host,
            ..Default::default()
        };
        let mut lease = CaptureLease::new(channels, rate_hz, route);
        lease.open(&AudioCapSlot::default(), || false);
        assert!(lease.is_live(), "{channels} channels at {rate_hz} Hz");
        lease
    }

    /// Per channel, the loudest sample within `secs` seconds.
    fn peaks(lease: &mut CaptureLease, channels: usize, secs: u64) -> Vec<f32> {
        let mut peak = vec![0f32; channels];
        let until = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < until {
            let chunk = lease.next_chunk(Some(Duration::from_millis(100))).unwrap();
            for (i, s) in chunk.iter().enumerate() {
                peak[i % channels] = peak[i % channels].max(s.abs());
            }
        }
        peak
    }

    /// The loudest sample on each side of the box's stereo output, over two seconds.
    fn room_peaks() -> [f32; 2] {
        let out = std::process::Command::new("pactl")
            .arg("get-default-sink")
            .output()
            .unwrap();
        let host = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        let file = std::env::temp_dir().join(format!("pf-room-{}.raw", std::process::id()));
        let mut rec = std::process::Command::new("parec")
            .args([
                "--raw",
                "--latency-msec=20",
                "--format=float32le",
                "--rate=48000",
            ])
            .arg("--channels=2")
            .arg(format!("--device={host}.monitor"))
            .stdout(std::fs::File::create(&file).unwrap())
            .spawn()
            .expect("parec (pulseaudio-utils) runs");
        std::thread::sleep(Duration::from_secs(2));
        let _ = rec.kill();
        let _ = rec.wait();
        let out = std::fs::read(&file).unwrap();
        let _ = std::fs::remove_file(file);
        let mut peak = [0f32; 2];
        for (i, b) in out.chunks_exact(4).enumerate() {
            let s = f32::from_le_bytes([b[0], b[1], b[2], b[3]]).abs();
            peak[i % 2] = peak[i % 2].max(s);
        }
        peak
    }

    /// Which of `channels` carry sound within three seconds.
    fn heard(lease: &mut CaptureLease, channels: usize) -> Vec<bool> {
        peaks(lease, channels, 3)
            .iter()
            .map(|p| *p > 0.01)
            .collect()
    }

    /// A display's sink is there before its apps start, so a game pinned by `PULSE_SINK` plays
    /// into it on WirePlumber 0.4 too. It outlives each capture, and later sessions hear every
    /// channel they ask for, beside another isolated session.
    #[test]
    #[ignore = "needs PipeWire with WirePlumber, pipewire-pulse, pw-cli and pacat — run with --ignored"]
    fn a_game_plays_into_a_sink_made_before_it() {
        let _pw = crate::audio_test_lock();
        let audio = isolated(1);
        audio.display_starts(48_000).unwrap();
        wait_for("the mic", || serial(&format!("{MIC}-1")).is_some());
        let nodes = (serial(&sink(1)), serial(&format!("{MIC}-1")));
        assert!(nodes.0.is_some(), "made before the display's apps");
        let game = App::noise(Some(&sink(1)));
        wait_for("the game's stream", || game.sink().is_some());
        assert_eq!(game.sink(), Some(sink(1)), "pinned to its own sink");

        let mut lease = session(&audio, 2, 48_000, false);
        assert_eq!(heard(&mut lease, 2), [true; 2]);
        drop(lease);
        std::thread::sleep(Duration::from_secs(1));
        assert_eq!((serial(&sink(1)), serial(&format!("{MIC}-1"))), nodes);

        for (channels, rate_hz) in [(2, 48_000), (6, 96_000), (8, 48_000)] {
            let mut lease = session(&audio, channels, rate_hz, false);
            let all = vec![true; channels as usize];
            assert_eq!(heard(&mut lease, channels as usize), all, "at {rate_hz} Hz");
            assert_eq!(audio.held_rate(), Some(48_000));
        }

        let other = isolated(2);
        let mut lease = session(&audio, 2, 48_000, false);
        let mut beside = session(&other, 2, 48_000, false);
        assert_eq!(heard(&mut lease, 2), [true; 2], "beside another session");
        assert_eq!(heard(&mut beside, 2), [false; 2], "not in the other's sink");
        assert_eq!(game.sink(), Some(sink(1)));
        assert_eq!((serial(&sink(1)), serial(&format!("{MIC}-1"))), nodes);

        drop((lease, beside, game));
        audio.display_ends();
        drop((audio, other));
        let names = [sink(1), sink(2), format!("{MIC}-1")];
        wait_for("the nodes to go", || {
            names.iter().all(|n| serial(n).is_none())
        });
    }

    /// A desktop app reaches the stream through the session's desktop sink, the default while
    /// the session captures. Its release moves the desktop app back and leaves the game pinned
    /// to the held sink where it is. Another session's ask to keep the host's sound keeps the
    /// default, and does not play this session's game on the host.
    #[test]
    #[ignore = "needs PipeWire with WirePlumber, pipewire-pulse, pw-cli and pacat — run with --ignored"]
    fn the_desktop_reaches_the_stream_and_the_game_stays() {
        let _pw = crate::audio_test_lock();
        let audio = isolated(3);
        audio.display_starts(48_000).unwrap();
        let game = App::noise(Some(&sink(3)));
        wait_for("the game's stream", || game.sink().is_some());
        let before = default_sink();
        let mut lease = session(&audio, 2, 48_000, false);
        let desktop = App::noise(None);
        let on_desktop_sink = |s: &str| s.starts_with("punktfunk-speaker-") && !is_isolated_sink(s);
        wait_for("the desktop app on the desktop sink", || {
            desktop.sink().is_some_and(|s| on_desktop_sink(&s))
        });
        let on = desktop.sink().unwrap();
        assert_eq!(heard(&mut lease, 2), [true; 2]);
        drop(game);
        assert_eq!(
            heard(&mut lease, 2),
            [true; 2],
            "the desktop alone is heard"
        );

        let game = App::noise(Some(&sink(3)));
        wait_for("the game's stream", || game.sink().is_some());
        drop(lease);
        wait_for("the desktop app to move back", || {
            desktop.sink() != Some(on.clone())
        });
        assert_eq!(default_sink(), before, "the claim is undone");
        assert_eq!(
            game.sink(),
            Some(sink(3)),
            "the game stayed on its own sink"
        );
        drop(desktop);

        let _another_session = crate::capture_policy::keep_host_audio_guard();
        let lease = session(&audio, 2, 48_000, false);
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(
            default_sink(),
            before,
            "another session's ask keeps the default"
        );
        assert!(
            room_peaks().iter().all(|p| *p == 0.0),
            "only its own ask plays the game"
        );
        drop((lease, game));
        audio.display_ends();
    }

    /// A stereo game reaches a capture of any width as loud as it plays.
    #[test]
    #[ignore = "needs PipeWire with WirePlumber, pipewire-pulse, pw-cli and pacat — run with --ignored"]
    fn a_stereo_game_keeps_its_level() {
        let _pw = crate::audio_test_lock();
        let audio = isolated(7);
        audio.display_starts(48_000).unwrap();
        let file = tone_file("stereo", [16_000, 16_000, 0, 0, 0, 0, 0, 0], 30);
        let game = App::pacat(Some(&sink(7)), &file, false);
        wait_for("the game's stream", || game.sink().is_some());
        for channels in [2, 6, 8] {
            let mut lease = session(&audio, channels, 48_000, false);
            let peak = peaks(&mut lease, channels as usize, 2);
            for side in &peak[..2] {
                let level = 16_000.0 / 32_768.0;
                assert!((side - level).abs() < 0.03, "{channels}: {peak:?}");
            }
        }
        drop(game);
        audio.display_ends();
        let _ = std::fs::remove_file(file);
    }

    /// The host plays a session that asked it to at the standard downmix: a centre-only sound
    /// reaches a stereo output's two sides 3 dB down. A stereo capture of a full 7.1 mix stays
    /// below full scale.
    #[test]
    #[ignore = "needs PipeWire with WirePlumber, pipewire-pulse, pw-cli and pacat — run with --ignored"]
    fn a_surround_mix_folds_down_without_clipping() {
        let _pw = crate::audio_test_lock();
        let audio = isolated(4);
        audio.display_starts(48_000).unwrap();
        let centre = tone_file("centre", [0, 0, 16_000, 0, 0, 0, 0, 0], 20);
        let game = App::pacat(Some(&sink(4)), &centre, false);
        wait_for("the game's stream", || game.sink().is_some());
        let mut lease = session(&audio, 2, 48_000, true);
        let (centre_level, fold) = (16_000.0 / 32_768.0, 10f32.powf(-3.0 / 20.0));
        for side in room_peaks() {
            assert!((side - centre_level * fold).abs() < 0.03, "{side}");
        }
        drop(game);

        let loud = tone_file("loud", [32_000; 8], 20);
        let game = App::pacat(Some(&sink(4)), &loud, false);
        let peak = peaks(&mut lease, 2, 3);
        assert!(peak.iter().all(|p| *p > 0.5 && *p <= 1.0), "{peak:?}");
        drop((game, lease));
        audio.display_ends();
        let _ = (std::fs::remove_file(centre), std::fs::remove_file(loud));
    }

    /// A sink that no running display plays into is made again at the next display's rate. While
    /// a display runs, its sink stays and holds its rate.
    #[test]
    #[ignore = "needs PipeWire with WirePlumber, pipewire-pulse, pw-cli and pacat — run with --ignored"]
    fn a_sink_no_display_plays_into_is_made_again() {
        let _pw = crate::audio_test_lock();
        let audio = isolated(5);
        audio.display_starts(48_000).unwrap();
        let first = serial(&sink(5));
        audio.display_starts(96_000).unwrap();
        assert_eq!(
            (serial(&sink(5)), audio.held_rate()),
            (first.clone(), Some(48_000))
        );
        audio.display_ends();
        audio.display_ends();
        assert_eq!(audio.held_rate(), None, "every display ended");
        audio.display_starts(96_000).unwrap();
        assert_ne!(serial(&sink(5)), first, "a new sink");
        assert_eq!(audio.held_rate(), Some(96_000));

        audio.close_sink();
        assert_eq!((audio.held_rate(), serial(&sink(5))), (None, None));
        drop(session(&audio, 2, 48_000, false));
        assert_eq!(audio.held_rate(), Some(48_000));
        audio.display_ends();
    }

    /// A capture whose sink went ends, and its reopen makes the sink again at its rate.
    #[test]
    #[ignore = "needs PipeWire newer than 1.0.5, whose daemon crashes when another client \
                destroys a node, with WirePlumber, pw-cli and pacat — run with --ignored"]
    fn a_sink_whose_node_went_is_made_again() {
        let _pw = crate::audio_test_lock();
        let audio = isolated(6);
        let mut lease = session(&audio, 2, 96_000, false);
        let done = std::process::Command::new("pw-cli")
            .args(["destroy", &sink(6)])
            .status();
        assert!(done.unwrap().success());
        let until = Instant::now() + crate::REOPEN_BACKOFF + Duration::from_secs(3);
        loop {
            assert!(Instant::now() < until, "the capture never reopened");
            match lease.ready(|| false) {
                crate::Ready::Reopened => break,
                crate::Ready::Live => drop(lease.next_chunk(Some(Duration::from_millis(100)))),
                crate::Ready::Down => {}
            }
        }
        assert_eq!(audio.held_rate(), Some(96_000));
        assert!(serial(&sink(6)).is_some(), "made again");
    }
}
