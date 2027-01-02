//! What a device reads from the handshake: the close that refuses it, or the answer with what the
//! host changed of its ask. A row dials a host in a process of its own, where it names the
//! session that is live and puts another device's stream in the live table. No row needs a
//! display: a connect is answered before its display opens.

use super::*;
use crate::compositor_route::tests::LIVE;
use crate::inject::{default_backend, set_backend_id, Backend};
use crate::native::stream::vr::{fake_steamvr, listening, opened, SteamvrSetup};
use crate::session_launch::launch_rows::add_title;
use crate::test_support::{in_scratch_child_with, scratch};
use crate::vdisplay::admission::{register, FormatGap, LiveDisplay, LiveGuard, SampleFormat};
use crate::vdisplay::policy::{prefs, ClientOverlay, ModeConflict};
use crate::vdisplay::{ActiveKind, Compositor, GamescopeRoute};
use punktfunk_core::crypto::MediaSuite;
use punktfunk_core::quic::v2::features::FeatureSet;
use punktfunk_core::quic::v2::hello::ScreenEcho;
use punktfunk_core::quic::v2::registry::{FEATURE_DEVICE_CODE, FEATURE_FILE_DRAG, FEATURE_VR};
use punktfunk_core::quic::v2::vr::VrHeadset;
use punktfunk_core::quic::v2::{io as v2io, msg};
use punktfunk_core::quic::{
    LaunchOutcome, LaunchOutcomeKind, AUDIO_CODEC_EAC3, CLIENT_CAP_AUDIO_HIRES,
    CLIENT_CAP_AUDIO_RED, CODEC_H264, CODEC_HEVC, CODEC_PYROWAVE, HOST_CAP2_TOUCH,
    HOST_CAP_AUDIO_RED, VIDEO_CAP_CHACHA20,
};
use punktfunk_core::Mode;

/// `true` in the child that runs `test` with `vars`: in a home of its own, which the host's VR
/// socket is under, with no session live and, unless `vars` say so, no GPU to encode on.
fn child(test: &str, vars: &[(&str, &str)]) -> bool {
    let home = tempfile::tempdir().expect("a home");
    let home = home.path().to_str().expect("a home in UTF-8");
    let mut all = vec![
        ("HOME", home),
        ("XDG_RUNTIME_DIR", home),
        ("XDG_CONFIG_HOME", home),
        ("PUNKTFUNK_ENCODER", "software"),
    ];
    all.extend(vars);
    let child = in_scratch_child_with(module_path!(), test, &all);
    if child {
        goes_live(ActiveKind::None);
    }
    child
}

/// From here on a connect finds `kind` live.
fn goes_live(kind: ActiveKind) {
    *LIVE.lock().unwrap() = Some(kind);
}

/// The child's home.
fn home() -> std::path::PathBuf {
    std::env::var_os("HOME").expect("the child's home").into()
}

/// A host on `port` and what it logs. Its session of `source` needs no pairing.
struct Host {
    port: u16,
    log: Lines,
}

fn host(port: u16, source: Punktfunk1Source) -> Host {
    let log = Lines::default();
    tracing::dispatcher::set_global_default(log.logger(tracing::Level::INFO))
        .expect("the child's first logger");
    let spawned = std::thread::spawn(move || {
        run_ephemeral(Punktfunk1Options {
            port,
            source,
            seconds: 0,
            frames: u32::MAX,
            max_sessions: 0,
            max_concurrent: 4,
            require_pairing: false,
            allow_pairing: false,
            pairing_pin: None,
            paired_store: None,
            idle_timeout: None,
            mdns: false,
            ipv6: Ipv6::Off,
        })
    });
    drop(up(port, spawned));
    Host { port, log }
}

impl Drop for Host {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("{}", self.log.text());
        }
    }
}

/// How the host closed a connect: its code, the reason bytes and the id of the sentence.
type Close = (u32, String, String);

/// The close of a setup that failed, which the client words itself.
fn setup_failed() -> Option<Close> {
    let code = punktfunk_core::reject::SETUP_FAILED_CLOSE_CODE;
    Some((code, String::new(), String::new()))
}

impl Host {
    /// The line with `words` is in the log, which tells two refusals of one close apart.
    fn logs(&self, words: &str) -> bool {
        wait_for(|| self.log.text().contains(words))
    }

    /// A device's `hello` and the host's answer to it, before the device says `Ready`.
    async fn dial(
        &self,
        identity: &(String, String),
        hello: &ClientHello,
    ) -> Result<(RawDial, ServerHello), Close> {
        let mut dialled = raw_dial(self.port, (&identity.0, &identity.1)).await;
        let (conn, send, recv, _) = &mut dialled;
        v2io::send(send, hello).await.expect("the hello");
        loop {
            let read = tokio::time::timeout(HANG, recv.read_frame()).await;
            let Ok((ty, body)) = read.expect("no answer") else {
                break;
            };
            if ty != msg::Pending::TYPE {
                let answer = msg::decode::<ServerHello>(ty, &body).expect("a ServerHello");
                return Ok((dialled, answer));
            }
        }
        let closed = tokio::time::timeout(HANG, conn.closed()).await;
        let quinn::ConnectionError::ApplicationClosed(closed) = closed.expect("a close") else {
            panic!("the host closes the connection");
        };
        let code = u32::try_from(u64::from(closed.error_code)).expect("the code fits");
        let said = refusal_frame(conn).await.unwrap_or_default();
        let text = String::from_utf8(closed.reason.to_vec()).expect("words in UTF-8");
        Err((code, text, said.reason_id))
    }

    /// What `hello` from the device with `identity` is answered. The device leaves before
    /// `Ready`, so nothing starts, and the host is done with it when this returns: the next
    /// device finds no trace of it.
    fn answer_to(
        &self,
        identity: &(String, String),
        hello: &ClientHello,
    ) -> Result<ServerHello, Close> {
        let ended = || self.log.text().matches("session ended with error").count();
        runtime().block_on(async {
            let before = ended();
            let answer = self.dial(identity, hello).await.map(|(_, answer)| answer);
            assert!(wait_for(|| ended() > before), "the session goes on");
            answer
        })
    }

    /// [`Self::answer_to`] for a device the host never saw.
    fn answer(&self, hello: &ClientHello) -> Result<ServerHello, Close> {
        self.answer_to(&device().0, hello)
    }

    /// The close that refuses `hello`, or `None` for an answer.
    fn refusal(&self, hello: &ClientHello) -> Option<Close> {
        self.answer(hello).err()
    }

    /// What a device that streams hears of the title its `hello` names.
    fn launch(&self, hello: &ClientHello) -> LaunchOutcome {
        runtime().block_on(async {
            let dialled = self.dial(&device().0, hello).await;
            let ((_conn, mut send, mut recv, _media), _) = dialled.expect("an answer");
            v2io::send(&mut send, &Ready {}).await.expect("Ready");
            loop {
                let read = tokio::time::timeout(HANG, recv.read_frame()).await;
                let (ty, body) = read.expect("no launch outcome").expect("a frame");
                if ty == LaunchOutcome::TYPE {
                    return msg::decode(ty, &body).expect("a LaunchOutcome");
                }
            }
        })
    }
}

/// The device's. A thread of its own drives the connection while a row waits for the host.
fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("a runtime")
}

/// A new device's certificate with its key, and its fingerprint.
fn device() -> ((String, String), String) {
    let identity = endpoint::generate_identity_mldsa87().expect("an identity");
    let fp = endpoint::fingerprint_of_pem(&identity.0).expect("a fingerprint");
    (identity, hex::encode(fp))
}

/// A 720p60 H.264 hello with `change` applied.
fn hello(change: impl FnOnce(&mut ClientHello)) -> ClientHello {
    let mut hello = plain_hello(None, FeatureSet::default());
    change(&mut hello);
    hello
}

/// A hello for `width`x`height` at `refresh_hz`.
fn sized(width: u32, height: u32, refresh_hz: u32) -> ClientHello {
    hello(|h| h.hello.mode = handshake::tests::mode(width, height, refresh_hz))
}

/// A 640x720 an eye hello of a headset at 90 Hz.
fn vr_hello() -> ClientHello {
    let headset = VrHeadset {
        projection: [[-1.2, 1.0, -1.1, 1.1], [-1.0, 1.2, -1.1, 1.1]],
        eye_offset: [[-0.032, 0.0, 0.0], [0.032, 0.0, 0.0]],
        refresh_mhz: vec![90_000],
        peak_over_sdr_white: 1.0,
        gaze: false,
        strongest_shape: [1.0; 2],
    };
    ClientHello {
        vr: Some(headset),
        features: FeatureSet::default().with(FEATURE_VR),
        ..sized(1280, 720, 90)
    }
}

/// A synthetic host that serves VR on `port`. Its SteamVR starts when a headset asks.
fn vr_host(port: u16) -> Host {
    fake_steamvr(SteamvrSetup::default());
    let host = host(port, Punktfunk1Source::Synthetic);
    assert!(wait_for(listening), "the host never listened for a driver");
    host
}

/// Sets what a second device gets beside a live one.
fn second_device(rule: ModeConflict) {
    let stored = prefs().update(|p| {
        p.mode_conflict = rule;
        true
    });
    assert!(stored.expect("the policy is stored"));
}

/// Sets the operator's row for the device with fingerprint `fp`.
fn device_rule(fp: String, set: impl FnOnce(&mut ClientOverlay)) {
    let stored = prefs().update(|p| {
        set(p.clients.entry(fp).or_default());
        true
    });
    assert!(stored.expect("the policy is stored"));
}

/// A TV streams `display` at 1080p60: its stop flag, and its row, which leaves with the guard.
fn tv(display: LiveDisplay) -> (Arc<AtomicBool>, LiveGuard) {
    let stop = Arc::<AtomicBool>::default();
    let mode = (1920, 1080, 60);
    let row = register(
        Some([7; 32]),
        mode,
        stop.clone(),
        "TV".into(),
        display,
        None,
    );
    (stop, row)
}

/// A display on `compositor`.
fn on(compositor: Compositor) -> LiveDisplay {
    LiveDisplay {
        compositor: Some(compositor),
        ..LiveDisplay::default()
    }
}

/// The box's own gamescope, whose one capture every session on it takes in `format`.
fn on_gamescope(format: SampleFormat) -> LiveDisplay {
    LiveDisplay {
        route: Some(GamescopeRoute::Attach {
            node: "auto".into(),
        }),
        format: Some(format),
        ..on(Compositor::Gamescope)
    }
}

/// What a device that asks for no colour of its own streams.
const SDR: SampleFormat = SampleFormat {
    bit_depth: 8,
    chroma_444: false,
    full_range: true,
    hdr: false,
};

/// A device that decodes nothing this host encodes hears that setup failed.
#[test]
fn a_device_that_shares_no_codec_is_refused() {
    if !child("a_device_that_shares_no_codec_is_refused", &[]) {
        return;
    }
    let host = host(21250, Punktfunk1Source::Software);
    let hevc_only = hello(|h| h.hello.video_codecs = CODEC_HEVC);
    assert_eq!(host.refusal(&hevc_only), setup_failed());
    assert!(host.logs("no shared video codec"));
}

/// A size no encoder takes is refused before the answer.
#[test]
fn a_size_no_encoder_takes_is_refused() {
    if !child("a_size_no_encoder_takes_is_refused", &[]) {
        return;
    }
    let host = host(21251, Punktfunk1Source::Synthetic);
    assert_eq!(host.refusal(&sized(16_000, 720, 60)), setup_failed());
    assert!(host.logs("client-requested mode"));
}

/// A refresh rate no display runs is refused before the answer.
#[test]
fn a_refresh_rate_out_of_range_is_refused() {
    if !child("a_refresh_rate_out_of_range_is_refused", &[]) {
        return;
    }
    let host = host(21252, Punktfunk1Source::Synthetic);
    for hz in [0, 1001] {
        assert_eq!(host.refusal(&sized(1280, 720, hz)), setup_failed(), "{hz}");
        assert!(host.logs(&format!("refresh {hz} Hz is out of range")));
    }
}

/// A device that takes over at `bad` is refused and the TV streams on. At a mode the host can
/// serve the same device ends the TV's stream.
fn only_a_mode_it_can_serve_ends_the_tv(port: u16, bad: ClientHello) {
    let host = host(port, Punktfunk1Source::Synthetic);
    second_device(ModeConflict::Steal);
    let (stop, row) = tv(LiveDisplay::default());
    assert_eq!(host.refusal(&bad), setup_failed());
    assert!(!stop.load(Ordering::SeqCst), "the TV's stream ended");
    let leaves = std::thread::spawn(move || {
        let ended = wait_for(|| stop.load(Ordering::SeqCst));
        drop(row);
        ended
    });
    assert_eq!(host.refusal(&sized(1280, 720, 60)), None);
    assert!(leaves.join().unwrap(), "the TV's stream goes on");
}

/// The size of a takeover is checked before the other device loses its stream.
#[test]
fn a_takeover_at_a_size_no_encoder_takes_ends_nobody() {
    const TEST: &str = "a_takeover_at_a_size_no_encoder_takes_ends_nobody";
    if child(TEST, &[]) {
        only_a_mode_it_can_serve_ends_the_tv(21253, sized(16_000, 720, 60));
    }
}

/// So is its refresh rate.
#[test]
fn a_takeover_at_a_rate_out_of_range_ends_nobody() {
    if child("a_takeover_at_a_rate_out_of_range_ends_nobody", &[]) {
        only_a_mode_it_can_serve_ends_the_tv(21254, sized(1280, 720, 1001));
    }
}

const VR_ON: (&str, &str) = ("PUNKTFUNK_VR", "1");

/// A VR ask at `bad` is refused before the driver allocates a buffer for it.
fn no_vr_session_opens(port: u16, bad: Mode) {
    let host = vr_host(port);
    let mut asks = vr_hello();
    asks.hello.mode = bad;
    assert_eq!(host.refusal(&asks), setup_failed());
    assert!(host.logs("client-requested vr mode"));
    assert_eq!(opened(), 0, "a session opened on the driver");
}

/// A headset's size no encoder takes is refused.
#[test]
fn a_vr_ask_at_a_size_no_encoder_takes_is_refused() {
    if child("a_vr_ask_at_a_size_no_encoder_takes_is_refused", &[VR_ON]) {
        no_vr_session_opens(21255, handshake::tests::mode(16_000, 720, 90));
    }
}

/// A headset's refresh rate out of range is refused.
#[test]
fn a_vr_ask_at_a_rate_out_of_range_is_refused() {
    if child("a_vr_ask_at_a_rate_out_of_range_is_refused", &[VR_ON]) {
        no_vr_session_opens(21256, handshake::tests::mode(1280, 720, 1001));
    }
}

/// A VR session starts no title. A headset that names one reads the sentence a device on a
/// shared screen reads, though it shares none.
#[test]
fn a_title_named_by_a_headset_is_refused_as_on_a_shared_screen() {
    const TEST: &str = "a_title_named_by_a_headset_is_refused_as_on_a_shared_screen";
    if !child(TEST, &[VR_ON]) {
        return;
    }
    let host = vr_host(21257);
    let mut asks = vr_hello();
    asks.hello.launch = Some("pf-test:a-title".into());
    let outcome = host.launch(&asks);
    assert_eq!(outcome.kind, LaunchOutcomeKind::Refused);
    assert_eq!(outcome.message_id, "launch_shared_screen");
}

/// A VR session takes no display, so a live one that refuses every other device lets it in, and
/// its answer names no compositor.
#[test]
fn a_headset_is_let_in_beside_a_display_that_refuses_a_second_device() {
    const TEST: &str = "a_headset_is_let_in_beside_a_display_that_refuses_a_second_device";
    if !child(TEST, &[VR_ON]) {
        return;
    }
    let host = vr_host(21258);
    second_device(ModeConflict::Reject);
    let _tv = tv(on(Compositor::Kwin));
    let busy = (REJECT_BUSY_CODE, String::new(), String::new());
    assert_eq!(host.refusal(&sized(1280, 720, 60)), Some(busy));
    let answer = host.answer(&vr_hello()).expect("a VR session");
    assert!(answer.vr.is_some());
    assert_eq!(answer.welcome.compositor, CompositorPref::Auto);
}

/// The operator's Encoder row picks the codec for a device that states no wish. A wish of its
/// own stands.
#[test]
fn the_operator_s_codec_goes_to_a_device_with_no_wish() {
    use crate::encode::Codec::{PyroWave, H265};
    use punktfunk_core::quic::CodecPreference;
    const TEST: &str = "the_operator_s_codec_goes_to_a_device_with_no_wish";
    if !child(TEST, &[("PUNKTFUNK_ENCODER", "pyrowave")]) {
        return;
    }
    let host = host(21259, Punktfunk1Source::Synthetic);
    let mut asks = hello(|h| h.hello.video_codecs = CODEC_H264 | CODEC_HEVC | CODEC_PYROWAVE);
    for (wish, gets) in [
        (CodecPreference::None, PyroWave),
        (CodecPreference::Known(H265), H265),
    ] {
        asks.hello.preferred_codec = wish;
        assert_eq!(host.answer(&asks).unwrap().welcome.codec, gets, "{wish:?}");
    }
}

/// The answer names the pad the host builds, which for a pad no host builds is another kind.
#[test]
fn the_answer_names_the_pad_the_host_builds() {
    if !child("the_answer_names_the_pad_the_host_builds", &[]) {
        return;
    }
    let host = host(21260, Punktfunk1Source::Synthetic);
    for (asked, built) in [
        (GamepadPref::Auto, GamepadPref::Xbox360),
        (GamepadPref::RazerKishiUltra, GamepadPref::XboxElite),
    ] {
        let answer = host.answer(&hello(|h| h.hello.gamepad = asked)).unwrap();
        assert_eq!(answer.welcome.gamepad, built, "{asked:?}");
    }
}

/// A device that asks for both hi-res audio and passthrough gets passthrough.
#[test]
fn passthrough_wins_over_hi_res_audio() {
    if !child("passthrough_wins_over_hi_res_audio", &[]) {
        return;
    }
    let host = host(21261, Punktfunk1Source::Synthetic);
    let both = hello(|h| {
        h.hello.bitrate_kbps = 50_000;
        h.hello.audio_channels = 6;
        h.hello.client_caps = CLIENT_CAP_AUDIO_HIRES;
        (h.hello.audio_rate_hz, h.hello.audio_bits) = (48_000, 24);
        h.hello.audio_bitstreams = punktfunk_core::audio::bitstream::AUDIO_BITSTREAM_EAC3;
    });
    let welcome = host.answer(&both).unwrap().welcome;
    assert_eq!(
        (welcome.audio_codec, welcome.audio_bits),
        (AUDIO_CODEC_EAC3, 16)
    );
}

/// A surround coupling this host does not know is answered with the legacy one.
#[test]
fn an_unknown_audio_layout_is_answered_as_legacy() {
    use punktfunk_core::audio::AudioLayout::{Legacy, Standard};
    if !child("an_unknown_audio_layout_is_answered_as_legacy", &[]) {
        return;
    }
    let host = host(21262, Punktfunk1Source::Synthetic);
    for (asked, gets) in [(Standard.wire(), Standard), (9, Legacy)] {
        let answer = host.answer(&hello(|h| h.hello.audio_layout = asked));
        assert_eq!(answer.unwrap().welcome.audio_layout, gets.wire());
    }
}

/// Whether the answer grants redundant audio to a device that asked for it at `kbps`.
fn grants_redundant_audio(host: &Host, kbps: u32) -> bool {
    let asks = hello(|h| {
        h.hello.bitrate_kbps = kbps;
        h.hello.client_caps = CLIENT_CAP_AUDIO_RED;
    });
    host.answer(&asks).unwrap().welcome.host_caps & HOST_CAP_AUDIO_RED != 0
}

/// A session whose bitrate can't carry its audio twice is told it gets no redundant audio.
#[test]
fn a_low_bitrate_gets_no_redundant_audio() {
    if !child("a_low_bitrate_gets_no_redundant_audio", &[]) {
        return;
    }
    let host = host(21263, Punktfunk1Source::Synthetic);
    assert!(grants_redundant_audio(&host, 50_000));
    assert!(!grants_redundant_audio(&host, 1_000));
}

/// No session gets redundant audio where the operator turned it off.
#[test]
fn the_operator_can_turn_redundant_audio_off() {
    const TEST: &str = "the_operator_can_turn_redundant_audio_off";
    if !child(TEST, &[("PUNKTFUNK_AUDIO_REDUNDANCY", "0")]) {
        return;
    }
    let host = host(21264, Punktfunk1Source::Synthetic);
    assert!(!grants_redundant_audio(&host, 50_000));
}

/// A device that asks for ChaCha20 is keyed for AES where the operator turned ChaCha20 off.
#[test]
fn a_device_gets_aes_where_the_operator_turned_chacha_off() {
    const TEST: &str = "a_device_gets_aes_where_the_operator_turned_chacha_off";
    if !child(TEST, &[("PUNKTFUNK_CHACHA20", "0")]) {
        return;
    }
    let host = host(21265, Punktfunk1Source::Synthetic);
    let asks = hello(|h| h.hello.video_caps = VIDEO_CAP_CHACHA20);
    let suite = host.answer(&asks).unwrap().suite;
    assert_eq!(suite, Some(MediaSuite::Aes128Gcm));
}

/// A connect with a display of its own runs at the mode it asked for, on the compositor that is
/// live.
#[test]
fn a_device_gets_a_screen_of_its_own_on_the_live_desktop() {
    const TEST: &str = "a_device_gets_a_screen_of_its_own_on_the_live_desktop";
    if !child(TEST, &[]) {
        return;
    }
    let host = host(21266, Punktfunk1Source::Virtual);
    goes_live(ActiveKind::DesktopKde);
    let answer = host.answer(&sized(1280, 720, 60)).unwrap();
    assert_eq!(answer.welcome.compositor, CompositorPref::Kwin);
    assert_eq!(answer.screen, Some(ScreenEcho::Own));
    assert_eq!(answer.welcome.mode, sized(1280, 720, 60).hello.mode);
}

/// A device that joins is told the mode and the compositor of the display it shares. The host
/// still picks a compositor for it first, and points its keys and mouse at that one.
#[test]
fn a_device_that_joins_is_told_the_owner_s_display_and_moves_the_input() {
    const TEST: &str = "a_device_that_joins_is_told_the_owner_s_display_and_moves_the_input";
    if !child(TEST, &[]) {
        return;
    }
    let host = host(21267, Punktfunk1Source::Virtual);
    goes_live(ActiveKind::DesktopKde);
    second_device(ModeConflict::Join);
    let _tv = tv(on(Compositor::Mutter));
    set_backend_id("libei");
    let answer = host.answer(&sized(1280, 720, 60)).unwrap();
    assert_eq!(answer.welcome.compositor, CompositorPref::Mutter);
    assert_eq!(answer.screen, Some(ScreenEcho::Shared));
    assert_eq!(answer.welcome.mode, sized(1920, 1080, 60).hello.mode);
    assert_eq!(default_backend(), Backend::KwinFakeInput);
}

/// A device that joins the desk streams the owner's monitor beside the owner, at the mode it
/// asked for.
#[test]
fn a_device_that_joins_the_desk_streams_the_monitor_beside_its_owner() {
    const TEST: &str = "a_device_that_joins_the_desk_streams_the_monitor_beside_its_owner";
    if !child(TEST, &[]) {
        return;
    }
    let host = host(21268, Punktfunk1Source::Virtual);
    goes_live(ActiveKind::DesktopKde);
    second_device(ModeConflict::Join);
    let (friend, fp) = device();
    device_rule(fp, |rule| rule.joins_desk = Some(true));
    let _tv = tv(LiveDisplay {
        monitor: Some("DP-1".into()),
        ..on(Compositor::Kwin)
    });
    let answer = host.answer_to(&friend, &sized(1280, 720, 60)).unwrap();
    assert_eq!(answer.screen, Some(ScreenEcho::Monitor("DP-1".into())));
    assert_eq!(answer.welcome.mode, sized(1280, 720, 60).hello.mode);
}

/// A cap on a device's mode is for a display of its own: one it joins keeps its size.
#[test]
fn a_device_s_cap_leaves_the_display_it_joins_as_it_is() {
    const TEST: &str = "a_device_s_cap_leaves_the_display_it_joins_as_it_is";
    if !child(TEST, &[]) {
        return;
    }
    let host = host(21269, Punktfunk1Source::Synthetic);
    second_device(ModeConflict::Join);
    let (phone, fp) = device();
    device_rule(fp, |rule| rule.max_mode = Some("1280x720@60".into()));
    let gets = || {
        let answer = host.answer_to(&phone, &sized(1920, 1080, 60));
        answer.unwrap().welcome.mode
    };
    assert_eq!(gets(), sized(1280, 720, 60).hello.mode);
    let _tv = tv(on(Compositor::Kwin));
    assert_eq!(gets(), sized(1920, 1080, 60).hello.mode);
}

/// The size a joining device shows the picture at is judged by the mode it asked for, not by the
/// larger one it gets: a size that mode can't hold is no size.
#[test]
fn a_joining_device_is_priced_at_the_mode_it_asked_for() {
    const TEST: &str = "a_joining_device_is_priced_at_the_mode_it_asked_for";
    if !child(TEST, &[]) {
        return;
    }
    let host = host(21270, Punktfunk1Source::Synthetic);
    second_device(ModeConflict::Join);
    let _tv = tv(on(Compositor::Kwin));
    for (view, shown) in [
        (None, (1280, 720)),
        (Some((640, 360)), (640, 360)),
        (Some((1600, 900)), (1280, 720)),
    ] {
        let asks = ClientHello {
            view,
            ..sized(1280, 720, 60)
        };
        let answer = host.answer(&asks).unwrap();
        assert_eq!(answer.picture, Some(shown), "{view:?}");
    }
}

/// On a gamescope the shared screen is the owner's game. A device that joins it and names a title
/// streams, and reads why its title doesn't start.
#[test]
fn a_title_named_by_a_device_that_joins_a_game_is_refused() {
    const TEST: &str = "a_title_named_by_a_device_that_joins_a_game_is_refused";
    if !child(TEST, &[]) {
        return;
    }
    let host = host(21271, Punktfunk1Source::Synthetic);
    second_device(ModeConflict::Join);
    let _tv = tv(on_gamescope(SDR));
    let outcome = host.launch(&hello(|h| h.hello.launch = Some("pf-test:a-title".into())));
    assert_eq!(outcome.kind, LaunchOutcomeKind::Refused);
    assert_eq!(outcome.message_id, "launch_shared_screen");
}

/// A device that can't stream HDR is refused a display lit in it, in words, and gets no answer.
#[test]
fn a_device_without_hdr_is_refused_an_hdr_display() {
    const TEST: &str = "a_device_without_hdr_is_refused_an_hdr_display";
    if !child(TEST, &[]) {
        return;
    }
    let host = host(21272, Punktfunk1Source::Virtual);
    goes_live(ActiveKind::DesktopKde);
    second_device(ModeConflict::Join);
    let _tv = tv(LiveDisplay {
        hdr: true,
        ..on(Compositor::Kwin)
    });
    let (code, text, id) = host.refusal(&sized(1280, 720, 60)).expect("a refusal");
    assert_eq!(
        (code, id.as_str()),
        (REJECT_BUSY_CODE, "close_join_needs_hdr")
    );
    assert_eq!(text, crate::vdisplay::admission::JOIN_NEEDS_HDR);
}

/// A device that joins a game whose capture is in `format` is refused for `gap`, in its words,
/// and gets no answer. One in the format the device streams lets it in.
fn refused_for(port: u16, asks: ClientHello, gap: FormatGap, format: SampleFormat) {
    let host = host(port, Punktfunk1Source::Virtual);
    goes_live(ActiveKind::DesktopKde);
    second_device(ModeConflict::Join);
    let game = tv(on_gamescope(format));
    let (id, text) = gap.said();
    let words = (REJECT_BUSY_CODE, text.to_string(), id.to_string());
    assert_eq!(host.refusal(&asks), Some(words));
    drop(game);
    let _game = tv(on_gamescope(SDR));
    let answer = host.answer(&asks).unwrap();
    assert_eq!(answer.welcome.compositor, CompositorPref::Gamescope);
}

/// One capture feeds every session on a gamescope. A device that can't take its 10 bits is
/// refused in words that say so.
#[test]
fn a_device_without_10_bit_is_refused_a_10_bit_game() {
    if child("a_device_without_10_bit_is_refused_a_10_bit_game", &[]) {
        let deep = SampleFormat {
            bit_depth: 10,
            ..SDR
        };
        refused_for(21273, sized(1280, 720, 60), FormatGap::Depth, deep);
    }
}

/// So is one that can't take its full chroma.
#[test]
fn a_device_without_444_is_refused_a_444_game() {
    if child("a_device_without_444_is_refused_a_444_game", &[]) {
        let sharp = SampleFormat {
            chroma_444: true,
            ..SDR
        };
        refused_for(21285, sized(1280, 720, 60), FormatGap::Chroma, sharp);
    }
}

/// So is one that can't take its range. PyroWave always streams full range, which a capture in
/// studio range is not.
#[test]
fn a_device_on_another_range_is_refused_the_game() {
    const TEST: &str = "a_device_on_another_range_is_refused_the_game";
    if child(TEST, &[("PUNKTFUNK_ENCODER", "pyrowave")]) {
        let studio = SampleFormat {
            full_range: false,
            ..SDR
        };
        let asks = hello(|h| h.hello.video_codecs = CODEC_H264 | CODEC_PYROWAVE);
        refused_for(21286, asks, FormatGap::Range, studio);
    }
}

/// The rows that read which desktops this user runs hold this, so one row's stand-in is not
/// another's desktop.
static DESKTOPS: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn desktops() -> std::sync::MutexGuard<'static, ()> {
    DESKTOPS.lock().unwrap_or_else(|p| p.into_inner())
}

/// With no session live the operator's recovery command runs, and the device hears that setup
/// failed.
#[test]
fn a_connect_with_no_session_runs_the_recovery_command() {
    const TEST: &str = "a_connect_with_no_session_runs_the_recovery_command";
    let recovers = "touch \"$HOME/recovered\"";
    if !child(TEST, &[("PUNKTFUNK_RECOVER_SESSION_CMD", recovers)]) {
        return;
    }
    let host = host(21274, Punktfunk1Source::Virtual);
    assert_eq!(host.refusal(&sized(1280, 720, 60)), setup_failed());
    assert!(host.logs("host session recovery launched"));
    assert!(wait_for(|| home().join("recovered").exists()));
}

/// A pin at a compositor that only attaches to a live session refuses the connect while none is
/// live.
#[test]
fn a_pin_at_a_desktop_that_is_not_live_refuses_the_connect() {
    const TEST: &str = "a_pin_at_a_desktop_that_is_not_live_refuses_the_connect";
    if !child(TEST, &[("PUNKTFUNK_COMPOSITOR", "kwin")]) {
        return;
    }
    let host = host(21275, Punktfunk1Source::Virtual);
    assert_eq!(host.refusal(&sized(1280, 720, 60)), setup_failed());
    assert!(host.logs("PUNKTFUNK_COMPOSITOR=kwin pins this host"));
}

/// A host that runs a desktop it can't stream names that desktop, and says what would stream:
/// its games where gamescope is installed, else nothing until it is.
#[test]
fn a_desktop_that_can_t_be_streamed_is_named_to_the_device() {
    use std::os::unix::fs::PermissionsExt as _;
    const TEST: &str = "a_desktop_that_can_t_be_streamed_is_named_to_the_device";
    let _desktops = desktops();
    let bin = scratch();
    let gamescope = bin.join("gamescope");
    let gamescope = gamescope.to_str().unwrap();
    if !child(TEST, &[("PUNKTFUNK_GAMESCOPE_BIN", gamescope)]) {
        return;
    }
    // A script's process carries the script's name.
    let cosmic = home().join("cosmic-comp");
    std::fs::write(&cosmic, "#!/bin/sh\nread _\n").unwrap();
    std::fs::set_permissions(&cosmic, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut cosmic = std::process::Command::new(cosmic)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .expect("the stand-in desktop");
    let host = host(21276, Punktfunk1Source::Virtual);
    let read = || {
        let (code, text, id) = host.refusal(&sized(1280, 720, 60)).expect("a refusal");
        assert_eq!(code, punktfunk_core::reject::SETUP_FAILED_CLOSE_CODE);
        assert!(text.contains("COSMIC"), "{text}");
        id
    };
    let without = read();
    let gamescope = std::env::var("PUNKTFUNK_GAMESCOPE_BIN").unwrap();
    std::os::unix::fs::symlink("/bin/true", gamescope).unwrap();
    let with = read();
    drop(cosmic.stdin.take());
    cosmic.wait().unwrap();
    assert_eq!(without, "close_desktop_unsupported_no_gamescope");
    assert_eq!(with, "close_desktop_unsupported");
}

/// With no session live and nothing to start one, the device hears that setup failed.
#[test]
fn a_connect_with_no_compositor_is_refused() {
    let _desktops = desktops();
    if !child("a_connect_with_no_compositor_is_refused", &[]) {
        return;
    }
    let host = host(21277, Punktfunk1Source::Virtual);
    assert_eq!(host.refusal(&sized(1280, 720, 60)), setup_failed());
    assert!(host.logs("no usable compositor"));
}

fn offers_touch(answer: &ServerHello) -> bool {
    answer.welcome.host_caps2 & HOST_CAP2_TOUCH != 0
}

/// Touch is offered by the desktop this connect found, wherever input pointed before it.
#[test]
fn touch_is_offered_by_the_desktop_the_connect_found() {
    const TEST: &str = "touch_is_offered_by_the_desktop_the_connect_found";
    if !child(TEST, &[]) {
        return;
    }
    let host = host(21278, Punktfunk1Source::Virtual);
    for (before, kind, touch) in [
        ("kwin", ActiveKind::DesktopHyprland, false),
        ("wlr", ActiveKind::DesktopKde, true),
    ] {
        set_backend_id(before);
        goes_live(kind);
        let answer = host.answer(&sized(1280, 720, 60)).unwrap();
        assert_eq!(offers_touch(&answer), touch, "{kind:?}");
    }
}

/// A title in a gamescope of its own takes touch, and is offered it only where the input of the
/// host's desktop does: the session's own input is not the one read.
#[test]
fn a_title_in_its_own_gamescope_is_offered_the_desktop_s_touch() {
    const TEST: &str = "a_title_in_its_own_gamescope_is_offered_the_desktop_s_touch";
    if !child(TEST, &[("PUNKTFUNK_GAMESCOPE_BIN", "/bin/true")]) {
        return;
    }
    let host = host(21279, Punktfunk1Source::Virtual);
    goes_live(ActiveKind::DesktopHyprland);
    let title = add_title("own-gamescope", false, "true", &[]);
    let asks = hello(|h| h.hello.launch = Some(title));
    for (desktop, touch) in [("wlr", false), ("kwin", true)] {
        set_backend_id(desktop);
        let answer = host.answer(&asks).unwrap();
        assert_eq!(answer.welcome.compositor, CompositorPref::Gamescope);
        assert_eq!(offers_touch(&answer), touch, "{desktop}");
    }
}

/// A shared desktop offers file drags as an own one does, by the compositor it runs on. A
/// gamescope shows none.
#[test]
fn a_shared_desktop_offers_file_drags() {
    if !child(
        "a_shared_desktop_offers_file_drags",
        &[("PUNKTFUNK_CLIPBOARD", "files")],
    ) {
        return;
    }
    let host = host(21280, Punktfunk1Source::Virtual);
    goes_live(ActiveKind::DesktopKde);
    second_device(ModeConflict::Join);
    let drags = || {
        let asks = hello(|h| h.features = FeatureSet::default().with(FEATURE_FILE_DRAG));
        host.answer(&asks).unwrap().features.has(FEATURE_FILE_DRAG)
    };
    assert!(drags(), "a screen of its own");
    let desk = tv(on(Compositor::Mutter));
    assert!(drags(), "a shared desktop");
    drop(desk);
    let _game = tv(on_gamescope(SDR));
    assert!(!drags(), "a shared game");
}

/// A title whose files never arrive is refused to a device that streams on, before its display
/// opens: the display of this row never does.
#[test]
fn a_title_whose_files_never_arrive_is_refused_before_the_display_opens() {
    const TEST: &str = "a_title_whose_files_never_arrive_is_refused_before_the_display_opens";
    if !child(TEST, &[]) {
        return;
    }
    let host = host(21281, Punktfunk1Source::Virtual);
    goes_live(ActiveKind::DesktopKde);
    let title = add_title("absent", true, "true", &[]);
    let outcome = host.launch(&hello(|h| h.hello.launch = Some(title)));
    assert_eq!(outcome.kind, LaunchOutcomeKind::Refused);
    assert_eq!(outcome.message_id, "launch_download_no_answer");
}

/// A device that reads the answer and leaves before it says `Ready` starts nothing: no step of
/// its title runs.
#[test]
fn a_device_that_leaves_before_ready_starts_nothing() {
    const TEST: &str = "a_device_that_leaves_before_ready_starts_nothing";
    if !child(TEST, &[]) {
        return;
    }
    let host = host(21282, Punktfunk1Source::Synthetic);
    let ran = home().join("ran");
    let step = crate::hooks::PrepCmd {
        run: format!("touch {}", ran.display()),
        undo: None,
        elevated: false,
    };
    let title = add_title("prepped", false, "true", &[step]);
    let asks = hello(|h| h.hello.launch = Some(title));
    assert!(host.answer(&asks).is_ok());
    assert!(!ran.exists(), "the title's step ran");
    runtime().block_on(async {
        let dialled = host.dial(&device().0, &asks).await;
        let ((_conn, mut send, _recv, _media), _) = dialled.expect("an answer");
        v2io::send(&mut send, &Ready {}).await.expect("Ready");
        assert!(wait_for(|| ran.exists()), "the step never ran");
    });
}

/// What `profile`'s bare connect opens, by name. Nothing is said to its device.
fn opens(profile: &crate::profiles::Resolved) -> Option<String> {
    let (tx, mut told) = tokio::sync::mpsc::unbounded_channel();
    let hello = sized(1280, 720, 60).hello;
    let opened = launch::launch_title(&hello, false, profile, None, &tx);
    let (target, ..) = runtime().block_on(opened).unwrap();
    assert!(told.try_recv().is_err(), "the device is told something");
    target.and_then(|t| t.command)
}

fn profile(home: crate::profiles::Home, seat: bool) -> crate::profiles::Resolved {
    use crate::profiles::OsAccount::{Operator, Seat};
    crate::profiles::Resolved {
        id: "9a3f1c2b7e40".into(),
        display_name: "Kid".into(),
        os_account: if seat { Seat { seat: None } } else { Operator },
        home,
        via: crate::profiles::ResolveVia::Asked,
        owner: !seat,
    }
}

/// A bare connect to a seat profile whose home is Big Picture opens it, and the device is told
/// nothing. Another home, or the box's own profile, opens nothing.
#[test]
fn a_bare_connect_opens_big_picture_for_a_seat_profile_alone() {
    use crate::profiles::Home::{Bigpicture, Desktop};
    const TEST: &str = "a_bare_connect_opens_big_picture_for_a_seat_profile_alone";
    if !child(TEST, &[]) {
        return;
    }
    let big_picture = opens(&profile(Bigpicture, true)).expect("it opens");
    assert!(big_picture.contains("steam"), "{big_picture}");
    assert!(!big_picture.contains("-steamos3"), "{big_picture}");
    assert_eq!(opens(&profile(Desktop, true)), None);
    assert_eq!(opens(&profile(Bigpicture, false)), None);
}

/// A bare connect to a seat in Game Mode opens Steam as Game Mode runs it, whatever the
/// profile's home.
#[test]
fn a_bare_connect_to_a_seat_in_game_mode_opens_game_mode() {
    use crate::profiles::Home::Desktop;
    const TEST: &str = "a_bare_connect_to_a_seat_in_game_mode_opens_game_mode";
    if !child(TEST, &[("PUNKTFUNK_SEAT_SESSION", "1")]) {
        return;
    }
    assert_eq!(opens(&profile(Desktop, true)), None);
    crate::seats::session_switch::tests::play_game_mode();
    let game_mode = opens(&profile(Desktop, true)).expect("it opens");
    assert!(game_mode.contains("-steamos3"), "{game_mode}");
}

/// A refused device is never announced as connected. One that is let in is.
#[test]
fn a_refused_device_is_never_announced() {
    use crate::events::EventKind;
    if !child("a_refused_device_is_never_announced", &[]) {
        return;
    }
    let host = host(21283, Punktfunk1Source::Synthetic);
    let announced = || {
        let heard = crate::events::bus().subscribe(0).catch_up;
        let connected = |k: &EventKind| matches!(k, EventKind::ClientConnected { .. });
        heard.iter().filter(|e| connected(&e.kind)).count()
    };
    assert_eq!(host.refusal(&sized(16_000, 720, 60)), setup_failed());
    assert_eq!(announced(), 0);
    runtime().block_on(async {
        let dialled = host.dial(&device().0, &sized(1280, 720, 60)).await;
        let ((_conn, mut send, _recv, _media), _) = dialled.expect("an answer");
        v2io::send(&mut send, &Ready {}).await.expect("Ready");
        assert!(wait_for(|| announced() == 1), "it is not announced");
    });
}

/// A device that waits for the operator's yes holds no session slot, so another streams in the
/// only one. Its wait is no part of the handshake's ten seconds.
#[test]
fn a_device_that_waits_for_approval_holds_no_slot_and_outlasts_the_handshake() {
    const TEST: &str = "a_device_that_waits_for_approval_holds_no_slot_and_outlasts_the_handshake";
    const PORT: u16 = 21284;
    if !child(TEST, &[]) {
        return;
    }
    let store = scratch().join("paired.json");
    let np = Arc::new(NativePairing::load_with(Some(store), None, false).unwrap());
    let (known, fp) = device();
    np.add_with_access("TV", &fp, None).unwrap();
    drop(up(PORT, spawn_access_host(PORT, 0, np.clone())));
    let host = Host {
        port: PORT,
        log: Lines::default(),
    };
    let (new, new_fp) = device();
    let asks = sized(1280, 720, 60);
    // Only a device that shows its user its code is parked.
    let shows_code = hello(|h| h.features = FeatureSet::default().with(FEATURE_DEVICE_CODE));
    runtime().block_on(async {
        let knock = host.dial(&new, &shows_code);
        let meanwhile = async {
            let knocks = || np.pending().into_iter().find(|p| p.fingerprint == new_fp);
            let knocked = std::time::Instant::now();
            while knocks().is_none() {
                assert!(knocked.elapsed() < HANG, "the knock never arrived");
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            assert!(host.dial(&known, &asks).await.is_ok(), "the TV is let in");
            tokio::time::sleep(HANDSHAKE_TIMEOUT + std::time::Duration::from_secs(1)).await;
            let id = knocks().expect("it still waits").id;
            np.approve_pending(id, Some("Phone"), None).unwrap();
        };
        let (answer, ()) = tokio::join!(knock, meanwhile);
        assert!(answer.is_ok(), "the approved device is let in");
    });
}
