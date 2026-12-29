//! Every takeover's card and keys, over the connect's phases, the wake, the speed test and
//! the pad session: which takeover owns the input, what the card draws, and what each key and
//! each press does.

use super::launch_hold::{intent, on_shelf};
use super::*;
use crate::core::connect::Asking;
use crate::core::seat::SeatWait;
use crate::glyphs::HintKey;
use crate::pointer::{Pointer, PointerKind};
use crate::theme::Fonts;
use pf_client_core::console::SessionPhase;
use pf_client_core::library::{DownloadProgress, LaunchVerdict, LocalLaunch, RunningGame};

type Raise = fn(&mut Shell);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Shape {
    Plain { spinner: bool },
    Chart,
    Hold,
}

/// What the takeover drew: each drawing's shape and its legend, with each entry's box.
pub(super) type Drawn = Vec<(Shape, Vec<(HintKey, Rect)>)>;

const HOST: &str = "Living Room PC";
const OTHER: &str = "Office Tower";
const GAME: &str = "Dota 2";
const SIZE: (u32, u32) = (1280, 800);
const LEAVE: &str = "Hold to leave";

fn game_row(state: &str, plane: &str, awaiting_window: bool) -> RunningGame {
    RunningGame {
        app_id: Some("steam:570".into()),
        title: String::new(),
        state: state.into(),
        awaiting_window,
        session_id: None,
        endable: false,
        plane: plane.into(),
        outcome: None,
    }
}

fn asking(s: &mut Shell) {
    let h = &hosts()[0];
    let ask = Box::new(Asking {
        intent: ConnectIntent::to_host(h, None),
        ask: crate::screens::ProfileAsk::of(h).expect("a paired card asks"),
        relist: None,
    });
    s.connect = Connect::Asking { ask, card: None };
}

fn asking_card(s: &mut Shell) {
    asking(s);
    s.set_connecting(Some(HOST.into()));
}

fn seat(s: &mut Shell) {
    s.connect = Connect::SeatWait(SeatWait {
        intent: ConnectIntent::to_host(&hosts()[0], None),
        mgmt: 47990,
        id: "kid".into(),
        name: "Kid".into(),
        detail: None,
        appear: 0.0,
    });
}

fn seat_detail(s: &mut Shell) {
    seat(s);
    if let Connect::SeatWait(w) = &mut s.connect {
        w.detail = Some("progress".into());
    }
}

fn connecting(s: &mut Shell) {
    s.set_connecting(Some(HOST.into()));
}

/// A redial no connect raised before: `session_reconnecting` with no title to give it.
fn untitled(s: &mut Shell) {
    connecting(s);
    if let Some(c) = s.connect.card_mut() {
        c.title = None;
    }
}

fn approval(s: &mut Shell) {
    connecting(s);
    s.session_awaiting_approval();
}

/// A dial that carries an unlock, held while the profile's desktop starts.
fn starting(s: &mut Shell) {
    connecting(s);
    if let Some(c) = s.connect.card_mut() {
        c.starting = Some(pf_client_core::unlock::starting_line(HOST));
    }
}

fn hold(s: &mut Shell) {
    s.start_connect(intent("steam:570"));
}

fn hold_up(s: &mut Shell) {
    hold(s);
    s.session_streaming();
}

fn hold_window(s: &mut Shell) {
    hold_up(s);
    s.library.set_running(&[game_row("running", "", true)]);
    s.sync();
}

fn hold_download(s: &mut Shell) {
    hold(s);
    let d = DownloadProgress {
        app_id: "steam:570".into(),
        state: "downloading".into(),
        done_bytes: 5,
        total_bytes: Some(10),
        ..Default::default()
    };
    s.library.set_downloads(&[d], None);
    s.library.set_running(&[game_row("launching", "", false)]);
    s.sync();
}

fn hold_refused(s: &mut Shell) {
    hold(s);
    s.console.set_launch_refused("refusal".into());
    s.sync();
}

fn hold_up_refused(s: &mut Shell) {
    hold_up(s);
    s.console.set_launch_refused("refusal".into());
    s.sync();
}

fn local(s: &mut Shell) {
    s.start_connect(ConnectIntent {
        local: true,
        ..intent("steam:570")
    });
}

fn local_up(s: &mut Shell) {
    local(s);
    s.console.set_local_launch(LocalLaunch::Started);
    s.sync();
}

fn local_refused(s: &mut Shell) {
    local(s);
    s.console
        .set_local_launch(LocalLaunch::Refused("refusal".into()));
    s.sync();
}

fn local_up_died(s: &mut Shell) {
    local_up(s);
    let mut row = game_row("exited", "local", false);
    row.outcome = Some(LaunchVerdict {
        code: "launch_download_failed".into(),
        ..Default::default()
    });
    s.library.set_running(&[row]);
    s.sync();
}

fn watching(s: &mut Shell) {
    local_up(s);
    s.handle_menu(MenuEvent::Back);
}

fn here(s: &mut Shell) {
    local_up(s);
    s.library
        .set_running(&[game_row("running", "local", false)]);
    s.sync();
}

fn here_card(s: &mut Shell) {
    here(s);
    s.focus(false);
    s.focus(true);
}

/// An untagged status, which lands with no card up: the service's own wake.
fn wake(s: &mut Shell, timed_out: bool, then_connect: bool) {
    s.console.set_wake(Some(WakeStatus {
        req: Default::default(),
        key: "bb22".into(),
        name: OTHER.into(),
        seconds: if timed_out { 30 } else { 4 },
        timed_out,
        online: false,
        then_connect,
    }));
    s.sync();
}

fn waking(s: &mut Shell) {
    wake(s, false, false);
}

fn waking_then(s: &mut Shell) {
    wake(s, false, true);
}

fn parked(s: &mut Shell) {
    wake(s, true, false);
}

/// The phase set as a service sets it, with no wall-clock trace: the chart is then the same
/// in every run.
fn speed(s: &mut Shell, phase: SpeedPhase) {
    s.console.set_speed(Some(SpeedStatus {
        phase,
        ..SpeedStatus::new("aa11".into(), HOST.into())
    }));
    s.sync();
}

fn testing(s: &mut Shell) {
    speed(s, SpeedPhase::Connecting);
}

fn measuring(s: &mut Shell) {
    speed(s, SpeedPhase::Measuring);
}

fn speed_failed(s: &mut Shell) {
    speed(s, SpeedPhase::Failed("refusal".into()));
}

fn done() -> SpeedPhase {
    SpeedPhase::Done {
        throughput_kbps: 100_000,
        wall: true,
        clean: None,
        recommended_kbps: 70_000,
        findings: Vec::new(),
    }
}

fn measured(s: &mut Shell) {
    speed(s, done());
}

/// A preset bound to the tested host pins its bitrate: the answer is read-only.
fn measured_pinned(s: &mut Shell) {
    let mut rows = hosts();
    rows[0].bound_preset = Some(crate::model::PresetChip {
        id: "work".into(),
        name: "Work".into(),
        accent: None,
        bitrate_kbps: Some(20_000),
        host_screen: None,
    });
    s.console.set_hosts(rows);
    speed(s, done());
}

/// The pad session's phase set as a service sets it, on the card the shell raised.
fn pad_session(s: &mut Shell, phase: PadSessionPhase) {
    s.send_cmd(ConsoleCmd::pad_session(&hosts()[0]));
    let req = s.pad_session.as_ref().expect("the card").req.clone();
    s.console.advance_pad_session(&req, phase);
    s.sync();
}

fn pad_dialing(s: &mut Shell) {
    pad_session(s, PadSessionPhase::Connecting);
}

fn pad_approval(s: &mut Shell) {
    pad_session(s, PadSessionPhase::AwaitingApproval);
}

fn pad_live(s: &mut Shell) {
    let leave = Some(LEAVE.into());
    pad_session(s, PadSessionPhase::Live { leave });
}

/// Live, with the host's sound offered by the service.
fn pad_sound(s: &mut Shell) {
    pad_live(s);
    let req = s.pad_session.as_ref().expect("the card").req.clone();
    s.console.offer_pad_session_sound(&req);
    s.sync();
}

fn pad_sound_on(s: &mut Shell) {
    pad_sound(s);
    s.handle_menu(MenuEvent::Confirm);
}

fn build(raise: &[Raise]) -> (Shell, ConsoleBus) {
    let (mut s, _library, bus) = on_shelf();
    s.sync();
    for r in raise {
        r(&mut s);
    }
    (s, bus)
}

/// One still frame: what the takeover drew, each drawing with its legend's boxes.
fn draw(s: &mut Shell, fonts: &Fonts) -> Drawn {
    let (w, h) = SIZE;
    let mut surface = skia_safe::surfaces::raster_n32_premul((w as i32, h as i32)).unwrap();
    s.render(surface.canvas(), w, h, fonts, None, None, &[]);
    s.drawn_cards()
}

/// What a state shows: who owns the input, each drawing's shape, and the text the takeover
/// drew, in order.
#[derive(Clone, Debug, PartialEq)]
struct Shows {
    owner: Option<Takeover>,
    shapes: Vec<Shape>,
    text: Vec<String>,
}

fn shows(raise: &[Raise], fonts: &Fonts) -> Shows {
    let (mut s, _bus) = build(raise);
    crate::textprobe::begin();
    let drawn = draw(&mut s, fonts);
    // A run drawn now lands in the layer the takeover drew in, so it marks that layer.
    let mut mark = skia_safe::surfaces::raster_n32_premul((64, 64)).unwrap();
    let ink = skia_safe::Color4f::new(1.0, 1.0, 1.0, 1.0);
    fonts.draw(
        mark.canvas(),
        "|",
        8.0,
        32.0,
        crate::theme::W::Regular,
        12.0,
        ink,
    );
    let mut runs = crate::textprobe::end();
    let layer = runs.pop().expect("the mark").layer;
    Shows {
        owner: s.takeover(),
        shapes: drawn.iter().map(|(shape, _)| *shape).collect(),
        // Not the legend's measuring pass, which lays the bar out far off the surface.
        text: (runs.into_iter())
            .filter(|r| r.layer == layer && r.x1 > 0.0)
            .map(|r| r.text)
            .collect(),
    }
}

/// The connect's phase, the cards raised beside it, and the stream, in a few words.
fn phase(s: &Shell) -> String {
    let connect = match &s.connect {
        Connect::Idle => "idle",
        Connect::Asking { card: None, .. } => "asking",
        Connect::Asking { .. } => "asking+card",
        Connect::SeatWait(_) => "seat",
        Connect::Connecting(_) => "connecting",
        Connect::Launching(_) => "hold",
        Connect::Watching(_) => "watching",
        Connect::PlayingHere(p) if p.card => "here+card",
        Connect::PlayingHere(_) => "here",
    };
    let beside = [
        (s.wake.card()).map(|w| if w.timed_out { "parked" } else { "waking" }),
        s.speed.as_ref().map(|_| "speed"),
        (s.pad_session.as_ref()).map(|p| match p.sound {
            Some(true) => "controller+sound",
            _ => "controller",
        }),
        s.in_stream.then_some("stream"),
    ];
    std::iter::once(connect)
        .chain(beside.into_iter().flatten())
        .collect::<Vec<_>>()
        .join(" ")
}

/// What `input` does to a fresh copy of the state after one frame: the phase it leaves, and
/// what it asked of the host, the service and the toast. `-` when the phase stays.
fn after(
    raise: &[Raise],
    fonts: &Fonts,
    input: impl FnOnce(&mut Shell, &[(HintKey, Rect)]),
) -> String {
    let (mut s, bus) = build(raise);
    let front = (draw(&mut s, fonts).pop()).map_or_else(Vec::new, |(_, legend)| legend);
    while s.take_action().is_some() {}
    bus.drain();
    s.toast = None;
    let before = phase(&s);
    input(&mut s, &front);
    let mut out = vec![phase(&s)];
    if out[0] == before {
        out[0] = "-".into();
    }
    while let Some(a) = s.take_action() {
        out.push(match a {
            OverlayAction::Launch { .. } => "+Launch".into(),
            OverlayAction::CancelConnect => "+CancelConnect".into(),
            OverlayAction::ShowStream => "+ShowStream".into(),
            other => format!("+{other:?}"),
        });
    }
    for c in bus.drain() {
        match c {
            ConsoleCmd::CancelWake => out.push("+CancelWake".into()),
            ConsoleCmd::Wake { .. } => out.push("+Wake".into()),
            ConsoleCmd::EndGame { .. } => out.push("+EndGame".into()),
            ConsoleCmd::PadSession { .. } => out.push("+PadSession".into()),
            _ => {}
        }
    }
    if s.toast.is_some() {
        out.push("+toast".into());
    }
    out.join(" ")
}

fn at(x: f64, y: f64, kind: PointerKind) -> Pointer {
    Pointer { x, y, kind }
}

/// What each input does in a state: A, B and Y; a press on each entry of the legend in
/// front; a press on the card away from its legend; the right button.
fn acts(raise: &[Raise], fonts: &Fonts) -> String {
    let key = |ev| {
        after(raise, fonts, |s, _| {
            s.handle_menu(ev);
        })
    };
    let (cx, cy) = (f64::from(SIZE.0) / 2.0, f64::from(SIZE.1) / 2.0);
    let legend = (draw(&mut build(raise).0, fonts).pop()).map_or_else(Vec::new, |(_, l)| l);
    let taps: Vec<String> = (legend.iter().enumerate())
        .map(|(i, (key, _))| {
            let tap = after(raise, fonts, |s, front| {
                let r = front[i].1;
                let (x, y) = (f64::from(r.center_x()), f64::from(r.center_y()));
                s.pointer(at(x, y, PointerKind::Press));
            });
            format!("{key:?} {tap}")
        })
        .collect();
    let elsewhere = after(raise, fonts, |s, _| {
        s.pointer(at(cx, cy, PointerKind::Press));
    });
    let right = after(raise, fonts, |s, _| {
        s.pointer(at(cx, cy, PointerKind::Back));
    });
    format!(
        "A {} | B {} | Y {} | tap [{}] | elsewhere {elsewhere} | right {right}",
        key(MenuEvent::Confirm),
        key(MenuEvent::Back),
        key(MenuEvent::Secondary),
        taps.join(", "),
    )
}

/// What a row expects the takeover to draw: its own shapes and text, or what the named rows
/// draw, one after the other.
enum Draws {
    Own(Vec<Shape>, Vec<String>),
    Like(&'static [&'static str]),
}

struct Row {
    name: &'static str,
    raise: &'static [Raise],
    owner: Option<Takeover>,
    draws: Draws,
    /// Empty where no takeover holds the input: what happens then is the screen's.
    acts: &'static str,
}

const ESC: &str = "Esc";
const ENTER: &str = "Enter";
const FACTS: &str = "PC \u{b7} Steam";

fn plain(spinner: bool) -> Shape {
    Shape::Plain { spinner }
}

fn own(shapes: &[Shape], text: &[&str]) -> Draws {
    Draws::Own(
        shapes.to_vec(),
        text.iter().map(|t| t.to_string()).collect(),
    )
}

fn row(
    name: &'static str,
    raise: &'static [Raise],
    owner: Option<Takeover>,
    draws: Draws,
    acts: &'static str,
) -> Row {
    Row {
        name,
        raise,
        owner,
        draws,
        acts,
    }
}

/// The table. A row's acts read `A`, `B`, `Y`, a press on each legend entry in front, a press
/// on the card away from its legend, and the right button, each as the phase it leaves.
///
/// A wake or a speed card can be up under any phase: an untagged wake status lands with no
/// card up, and a link or a redial raises a phase over either card.
#[rustfmt::skip]
fn rows() -> Vec<Row> {
    use pf_l10n::{client as l, common as c, console as cn};
    use Takeover as T;
    let cancel = c::common_cancel();
    let close = c::common_close();
    let kid = pf_client_core::profiles::waking_line("Kid");
    let connecting_to = l::dial_connecting_to(HOST);
    let download = DownloadProgress {
        app_id: "steam:570".into(),
        state: "downloading".into(),
        done_bytes: 5,
        total_bytes: Some(10),
        ..Default::default()
    };
    let downloading = format!("{} \u{b7} {}", l::lib_hold_downloading(), download.line());
    let died = LaunchVerdict { code: "launch_download_failed".into(), ..Default::default() };
    let testing_host = cn::console_speedtest_testing(HOST);
    let chart = ["\u{2014}", "0.8 Mbit/s", "1.5 Mbit/s", "0 s", "2 s"];
    // A title with no cover keeps its mark on the hold's card.
    let mark = crate::library::initials(GAME);
    vec![
        row("idle", &[], None, own(&[], &[]), ""),
        row("asking", &[asking], Some(T::Asking), own(&[], &[]),
            "A - | B idle | Y - | tap [] | elsewhere - | right idle"),
        row("asking+card", &[asking_card], Some(T::Asking),
            own(&[plain(true)], &[&connecting_to, l::dial_connecting_detail(), ESC, cancel]),
            "A - | B idle | Y - | tap [Back idle] | elsewhere - | right idle"),
        row("seat", &[seat], Some(T::SeatWait), own(&[plain(true)], &[&kid, ESC, cancel]),
            "A - | B idle | Y - | tap [Back idle] | elsewhere - | right idle"),
        row("seat, progress", &[seat_detail], Some(T::SeatWait),
            own(&[plain(true)], &[&kid, "progress", ESC, cancel]),
            "A - | B idle | Y - | tap [Back idle] | elsewhere - | right idle"),
        row("connecting", &[connecting], Some(T::Connecting),
            own(&[plain(true)], &[&connecting_to, l::dial_connecting_detail(), ESC, cancel]),
            "A - | B idle +CancelConnect | Y - | tap [Back idle +CancelConnect] | elsewhere - | right idle +CancelConnect"),
        row("connecting, untitled", &[untitled], Some(T::Connecting),
            own(&[plain(true)], &[l::dial_connecting(), l::dial_connecting_detail(), ESC, cancel]),
            "A - | B idle +CancelConnect | Y - | tap [Back idle +CancelConnect] | elsewhere - | right idle +CancelConnect"),
        row("connecting, approval", &[approval], Some(T::Connecting),
            own(&[plain(true)], &[l::pair_waiting_for_approval(), &l::dial_approve_no_pin(HOST), ESC, cancel]),
            "A - | B idle +CancelConnect | Y - | tap [Back idle +CancelConnect] | elsewhere - | right idle +CancelConnect"),
        row("connecting, starting", &[starting], Some(T::Connecting),
            own(&[plain(true)], &[&pf_client_core::unlock::starting_line(HOST), ESC, cancel]),
            "A - | B idle +CancelConnect | Y - | tap [Back idle +CancelConnect] | elsewhere - | right idle +CancelConnect"),
        row("hold", &[hold], Some(T::Launching),
            own(&[Shape::Hold], &[&mark, GAME, FACTS, l::lib_hold_connecting(), ESC, cancel]),
            "A - | B idle +CancelConnect | Y - | tap [Back idle +CancelConnect] | elsewhere - | right idle +CancelConnect"),
        row("hold, connected", &[hold_up], Some(T::Launching),
            own(&[Shape::Hold], &[&mark, GAME, FACTS, l::lib_hold_starting(), ENTER, l::lib_hold_show_stream()]),
            "A idle stream +ShowStream | B idle stream +ShowStream | Y - | tap [Confirm idle stream +ShowStream] | elsewhere idle stream +ShowStream | right idle stream +ShowStream"),
        row("hold, window", &[hold_window], Some(T::Launching),
            own(&[Shape::Hold], &[&mark, GAME, FACTS, l::lib_hold_waiting_window(), ENTER, l::lib_hold_show_stream()]),
            "A idle stream +ShowStream | B idle stream +ShowStream | Y - | tap [Confirm idle stream +ShowStream] | elsewhere idle stream +ShowStream | right idle stream +ShowStream"),
        row("hold, download", &[hold_download], Some(T::Launching),
            own(&[Shape::Hold], &[&mark, GAME, FACTS, &downloading, l::lib_hold_leaving(), ESC, cancel]),
            "A - | B idle +CancelConnect | Y - | tap [Back idle +CancelConnect] | elsewhere - | right idle +CancelConnect"),
        // Refused while the dial is out: no desktop to show yet, so B cancels.
        row("hold, refused", &[hold_refused], Some(T::Launching),
            own(&[Shape::Hold], &[&mark, GAME, FACTS, "refusal", ESC, cancel]),
            "A - | B idle +CancelConnect | Y - | tap [Back idle +CancelConnect] | elsewhere - | right idle +CancelConnect"),
        row("hold, connected, refused", &[hold_up_refused], Some(T::Launching),
            own(&[Shape::Hold], &[&mark, GAME, FACTS, "refusal", ENTER, l::lib_hold_show_desktop()]),
            "A idle stream +ShowStream | B idle stream +ShowStream | Y - | tap [Confirm idle stream +ShowStream] | elsewhere idle stream +ShowStream | right idle stream +ShowStream"),
        row("local", &[local], Some(T::Launching),
            own(&[Shape::Hold], &[&mark, GAME, FACTS, l::lib_hold_starting(), ESC, c::common_back()]),
            "A - | B watching | Y - | tap [Back watching] | elsewhere - | right watching"),
        row("local, started", &[local_up], Some(T::Launching),
            own(&[Shape::Hold], &[&mark, GAME, FACTS, l::lib_hold_starting(), ESC, c::common_back()]),
            "A - | B watching | Y - | tap [Back watching] | elsewhere - | right watching"),
        row("local, refused", &[local_refused], Some(T::Launching),
            own(&[Shape::Hold], &[&mark, GAME, FACTS, "refusal", ESC, close]),
            "A idle | B idle | Y - | tap [Back idle] | elsewhere idle | right idle"),
        row("local, started, died", &[local_up_died], Some(T::Launching),
            own(&[Shape::Hold], &[&mark, GAME, FACTS, &died.line(GAME), ESC, close]),
            "A idle | B idle | Y - | tap [Back idle] | elsewhere idle | right idle"),
        row("watching", &[watching], None, own(&[], &[]), ""),
        row("here", &[here], Some(T::PlayingHere), own(&[], &[]),
            "A - | B - | Y - | tap [] | elsewhere - | right -"),
        row("here+card", &[here_card], Some(T::PlayingHere),
            own(&[plain(false)], &[l::lib_hold_playing_here(), GAME, ENTER, l::lib_end_game()]),
            "A - +EndGame | B - | Y - | tap [Confirm - +EndGame] | elsewhere - | right -"),
        row("waking", &[waking], Some(T::Wake),
            own(&[plain(true)], &[&l::dial_waking(OTHER), &l::dial_waking_progress(4), ESC, l::dial_stop_waiting()]),
            "A - | B idle +CancelWake | Y - | tap [Back idle +CancelWake] | elsewhere - | right idle +CancelWake"),
        row("waking, then connect", &[waking_then], Some(T::Wake),
            own(&[plain(true)], &[&l::dial_waking(OTHER), &l::dial_waking_progress(4), ESC, cancel]),
            "A - | B idle +CancelWake | Y - | tap [Back idle +CancelWake] | elsewhere - | right idle +CancelWake"),
        row("parked", &[parked], Some(T::Wake),
            own(&[plain(false)], &[&l::dial_wake_parked(OTHER), l::dial_wake_parked_hint(), ENTER, c::common_retry(), ESC, cancel]),
            "A idle waking +Wake | B idle +CancelWake | Y - | tap [Confirm idle waking +Wake, Back idle +CancelWake] | elsewhere - | right idle +CancelWake"),
        row("testing", &[testing], Some(T::Speed),
            own(&[plain(true)], &[&testing_host, l::speedtest_connecting(), ESC, cancel]),
            "A - | B idle | Y - | tap [Back idle] | elsewhere - | right idle"),
        row("measuring", &[measuring], Some(T::Speed),
            Draws::Own(vec![Shape::Chart], [&testing_host as &str].into_iter().chain(chart)
                .chain([l::speedtest_measuring_body(), ESC, cancel]).map(String::from).collect()),
            "A - | B idle | Y - | tap [Back idle] | elsewhere - | right idle"),
        row("speed failed", &[speed_failed], Some(T::Speed),
            own(&[plain(false)], &[&l::speedtest_failed_title(HOST), "refusal", ESC, close]),
            "A - | B idle | Y - | tap [Back idle] | elsewhere - | right idle"),
        row("measured", &[measured], Some(T::Speed),
            own(&[Shape::Chart], &[HOST, "0.0 Mbit/s", "0 s", "2 s", &l::speedtest_recommended_body("70 Mbit/s"), ENTER, l::speedtest_set_default(), ESC, close]),
            "A idle +toast | B idle | Y - | tap [Confirm idle +toast, Back idle] | elsewhere - | right idle"),
        row("measured, pinned", &[measured_pinned], Some(T::Speed),
            own(&[Shape::Chart], &[HOST, "0.0 Mbit/s", "0 s", "2 s", &cn::console_speedtest_preset_sets_body("Work"), ESC, close]),
            "A - | B idle | Y - | tap [Back idle] | elsewhere - | right idle"),
        // The dial's B cancels it. Live, the pads play on the host: keys leave, B does not.
        row("controller, dialing", &[pad_dialing], Some(T::Controller),
            own(&[plain(true)], &[&connecting_to, l::dial_connecting_detail(), ESC, cancel]),
            "A - | B idle | Y - | tap [Back idle] | elsewhere - | right idle"),
        row("controller, approval", &[pad_approval], Some(T::Controller),
            own(&[plain(true)], &[l::pair_waiting_for_approval(), &l::dial_approve_no_pin(HOST), ESC, cancel]),
            "A - | B idle | Y - | tap [Back idle] | elsewhere - | right idle"),
        row("controller", &[pad_live], Some(T::Controller),
            own(&[plain(false)], &[&l::controller_connected(HOST), LEAVE, ESC, c::common_disconnect()]),
            "A - | B idle | Y - | tap [Back idle] | elsewhere - | right idle"),
        // The host's sound is offered: a press anywhere but on Disconnect turns it on or off.
        row("controller, sound off", &[pad_sound], Some(T::Controller),
            own(&[plain(false)], &[&l::controller_connected(HOST), &format!("{LEAVE}\n{}", l::controller_sound_off_press(HOST)), ENTER, l::controller_sound_turn_on(), ESC, c::common_disconnect()]),
            "A idle controller+sound | B idle | Y - | tap [Confirm idle controller+sound, Back idle] | elsewhere idle controller+sound | right idle"),
        row("controller, sound on", &[pad_sound_on], Some(T::Controller),
            own(&[plain(false)], &[&l::controller_connected(HOST), &format!("{LEAVE}\n{}", l::controller_sound_on_press(HOST)), ENTER, l::controller_sound_turn_off(), ESC, c::common_disconnect()]),
            "A idle controller | B idle | Y - | tap [Confirm idle controller, Back idle] | elsewhere idle controller | right idle"),
        row("measuring + controller", &[measuring, pad_live], Some(T::Speed), Draws::Like(&["measuring"]),
            "A - | B idle controller | Y - | tap [Back idle controller] | elsewhere - | right idle controller"),
        row("parked + measuring", &[parked, measuring], Some(T::Wake), Draws::Like(&["parked"]),
            "A idle waking speed +Wake | B idle speed +CancelWake | Y - | tap [Confirm idle waking speed +Wake, Back idle speed +CancelWake] | elsewhere - | right idle speed +CancelWake"),
        row("parked + speed failed", &[parked, speed_failed], Some(T::Wake), Draws::Like(&["parked"]),
            "A idle waking speed +Wake | B idle speed +CancelWake | Y - | tap [Confirm idle waking speed +Wake, Back idle speed +CancelWake] | elsewhere - | right idle speed +CancelWake"),
        // An ask with no card of its own: the wake's or the speed test's card is up, and the
        // legend drawn is not the keys taken. They are the ask's.
        row("asking + parked", &[asking, parked], Some(T::Asking), Draws::Like(&["parked"]),
            "A - | B idle parked | Y - | tap [Confirm -, Back idle parked] | elsewhere - | right idle parked"),
        row("asking + parked + measuring", &[asking, parked, measuring], Some(T::Asking), Draws::Like(&["parked"]),
            "A - | B idle parked speed | Y - | tap [Confirm -, Back idle parked speed] | elsewhere - | right idle parked speed"),
        row("asking + parked + speed failed", &[asking, parked, speed_failed], Some(T::Asking), Draws::Like(&["parked"]),
            "A - | B idle parked speed | Y - | tap [Confirm -, Back idle parked speed] | elsewhere - | right idle parked speed"),
        row("asking + measuring", &[asking, measuring], Some(T::Asking), Draws::Like(&["measuring"]),
            "A - | B idle speed | Y - | tap [Back idle speed] | elsewhere - | right idle speed"),
        row("asking + speed failed", &[asking, speed_failed], Some(T::Asking), Draws::Like(&["speed failed"]),
            "A - | B idle speed | Y - | tap [Back idle speed] | elsewhere - | right idle speed"),
        row("asking+card + parked", &[asking_card, parked], Some(T::Asking), Draws::Like(&["asking+card"]),
            "A - | B idle parked | Y - | tap [Back idle parked] | elsewhere - | right idle parked"),
        row("asking+card + parked + measuring", &[asking_card, parked, measuring], Some(T::Asking), Draws::Like(&["asking+card"]),
            "A - | B idle parked speed | Y - | tap [Back idle parked speed] | elsewhere - | right idle parked speed"),
        row("asking+card + parked + speed failed", &[asking_card, parked, speed_failed], Some(T::Asking), Draws::Like(&["asking+card"]),
            "A - | B idle parked speed | Y - | tap [Back idle parked speed] | elsewhere - | right idle parked speed"),
        row("asking+card + measuring", &[asking_card, measuring], Some(T::Asking), Draws::Like(&["asking+card"]),
            "A - | B idle speed | Y - | tap [Back idle speed] | elsewhere - | right idle speed"),
        row("asking+card + speed failed", &[asking_card, speed_failed], Some(T::Asking), Draws::Like(&["asking+card"]),
            "A - | B idle speed | Y - | tap [Back idle speed] | elsewhere - | right idle speed"),
        row("seat + parked", &[seat, parked], Some(T::SeatWait), Draws::Like(&["seat"]),
            "A - | B idle parked | Y - | tap [Back idle parked] | elsewhere - | right idle parked"),
        row("seat + parked + measuring", &[seat, parked, measuring], Some(T::SeatWait), Draws::Like(&["seat"]),
            "A - | B idle parked speed | Y - | tap [Back idle parked speed] | elsewhere - | right idle parked speed"),
        row("seat + parked + speed failed", &[seat, parked, speed_failed], Some(T::SeatWait), Draws::Like(&["seat"]),
            "A - | B idle parked speed | Y - | tap [Back idle parked speed] | elsewhere - | right idle parked speed"),
        // A test measuring under the wait keeps its chart for its own card.
        row("seat + measuring", &[seat, measuring], Some(T::SeatWait), Draws::Like(&["seat"]),
            "A - | B idle speed | Y - | tap [Back idle speed] | elsewhere - | right idle speed"),
        row("seat + speed failed", &[seat, speed_failed], Some(T::SeatWait), Draws::Like(&["seat"]),
            "A - | B idle speed | Y - | tap [Back idle speed] | elsewhere - | right idle speed"),
        row("connecting + parked", &[connecting, parked], Some(T::Connecting), Draws::Like(&["connecting"]),
            "A - | B idle parked +CancelConnect | Y - | tap [Back idle parked +CancelConnect] | elsewhere - | right idle parked +CancelConnect"),
        row("connecting + parked + measuring", &[connecting, parked, measuring], Some(T::Connecting), Draws::Like(&["connecting"]),
            "A - | B idle parked speed +CancelConnect | Y - | tap [Back idle parked speed +CancelConnect] | elsewhere - | right idle parked speed +CancelConnect"),
        row("connecting + parked + speed failed", &[connecting, parked, speed_failed], Some(T::Connecting), Draws::Like(&["connecting"]),
            "A - | B idle parked speed +CancelConnect | Y - | tap [Back idle parked speed +CancelConnect] | elsewhere - | right idle parked speed +CancelConnect"),
        row("connecting + measuring", &[connecting, measuring], Some(T::Connecting), Draws::Like(&["connecting"]),
            "A - | B idle speed +CancelConnect | Y - | tap [Back idle speed +CancelConnect] | elsewhere - | right idle speed +CancelConnect"),
        row("connecting + speed failed", &[connecting, speed_failed], Some(T::Connecting), Draws::Like(&["connecting"]),
            "A - | B idle speed +CancelConnect | Y - | tap [Back idle speed +CancelConnect] | elsewhere - | right idle speed +CancelConnect"),
        // The hold draws over the card raised under it.
        row("hold + parked", &[hold, parked], Some(T::Launching), Draws::Like(&["parked", "hold"]),
            "A - | B idle parked +CancelConnect | Y - | tap [Back idle parked +CancelConnect] | elsewhere - | right idle parked +CancelConnect"),
        row("hold + parked + measuring", &[hold, parked, measuring], Some(T::Launching), Draws::Like(&["parked", "hold"]),
            "A - | B idle parked speed +CancelConnect | Y - | tap [Back idle parked speed +CancelConnect] | elsewhere - | right idle parked speed +CancelConnect"),
        row("hold + parked + speed failed", &[hold, parked, speed_failed], Some(T::Launching), Draws::Like(&["parked", "hold"]),
            "A - | B idle parked speed +CancelConnect | Y - | tap [Back idle parked speed +CancelConnect] | elsewhere - | right idle parked speed +CancelConnect"),
        row("hold + measuring", &[hold, measuring], Some(T::Launching), Draws::Like(&["measuring", "hold"]),
            "A - | B idle speed +CancelConnect | Y - | tap [Back idle speed +CancelConnect] | elsewhere - | right idle speed +CancelConnect"),
        row("hold + speed failed", &[hold, speed_failed], Some(T::Launching), Draws::Like(&["speed failed", "hold"]),
            "A - | B idle speed +CancelConnect | Y - | tap [Back idle speed +CancelConnect] | elsewhere - | right idle speed +CancelConnect"),
        row("watching + parked", &[watching, parked], Some(T::Wake), Draws::Like(&["parked"]),
            "A watching waking +Wake | B watching +CancelWake | Y - | tap [Confirm watching waking +Wake, Back watching +CancelWake] | elsewhere - | right watching +CancelWake"),
        row("watching + parked + measuring", &[watching, parked, measuring], Some(T::Wake), Draws::Like(&["parked"]),
            "A watching waking speed +Wake | B watching speed +CancelWake | Y - | tap [Confirm watching waking speed +Wake, Back watching speed +CancelWake] | elsewhere - | right watching speed +CancelWake"),
        row("watching + parked + speed failed", &[watching, parked, speed_failed], Some(T::Wake), Draws::Like(&["parked"]),
            "A watching waking speed +Wake | B watching speed +CancelWake | Y - | tap [Confirm watching waking speed +Wake, Back watching speed +CancelWake] | elsewhere - | right watching speed +CancelWake"),
        row("watching + measuring", &[watching, measuring], Some(T::Speed), Draws::Like(&["measuring"]),
            "A - | B watching | Y - | tap [Back watching] | elsewhere - | right watching"),
        row("watching + speed failed", &[watching, speed_failed], Some(T::Speed), Draws::Like(&["speed failed"]),
            "A - | B watching | Y - | tap [Back watching] | elsewhere - | right watching"),
        // A title playing here with the console let go: a card raised beside it is drawn, and
        // the legend drawn is not the keys taken. No key acts.
        row("here + parked", &[here, parked], Some(T::PlayingHere), Draws::Like(&["parked"]),
            "A - | B - | Y - | tap [Confirm -, Back -] | elsewhere - | right -"),
        row("here + parked + measuring", &[here, parked, measuring], Some(T::PlayingHere), Draws::Like(&["parked"]),
            "A - | B - | Y - | tap [Confirm -, Back -] | elsewhere - | right -"),
        row("here + parked + speed failed", &[here, parked, speed_failed], Some(T::PlayingHere), Draws::Like(&["parked"]),
            "A - | B - | Y - | tap [Confirm -, Back -] | elsewhere - | right -"),
        row("here + measuring", &[here, measuring], Some(T::PlayingHere), Draws::Like(&["measuring"]),
            "A - | B - | Y - | tap [Back -] | elsewhere - | right -"),
        row("here + speed failed", &[here, speed_failed], Some(T::PlayingHere), Draws::Like(&["speed failed"]),
            "A - | B - | Y - | tap [Back -] | elsewhere - | right -"),
        row("here+card + parked", &[here_card, parked], Some(T::PlayingHere), Draws::Like(&["here+card"]),
            "A - +EndGame | B - | Y - | tap [Confirm - +EndGame] | elsewhere - | right -"),
        row("here+card + parked + measuring", &[here_card, parked, measuring], Some(T::PlayingHere), Draws::Like(&["here+card"]),
            "A - +EndGame | B - | Y - | tap [Confirm - +EndGame] | elsewhere - | right -"),
        row("here+card + parked + speed failed", &[here_card, parked, speed_failed], Some(T::PlayingHere), Draws::Like(&["here+card"]),
            "A - +EndGame | B - | Y - | tap [Confirm - +EndGame] | elsewhere - | right -"),
        // A test measuring under the card keeps its chart for its own card.
        row("here+card + measuring", &[here_card, measuring], Some(T::PlayingHere), Draws::Like(&["here+card"]),
            "A - +EndGame | B - | Y - | tap [Confirm - +EndGame] | elsewhere - | right -"),
        row("here+card + speed failed", &[here_card, speed_failed], Some(T::PlayingHere), Draws::Like(&["here+card"]),
            "A - +EndGame | B - | Y - | tap [Confirm - +EndGame] | elsewhere - | right -"),
    ]
}

/// Each state of the connect, alone and under a wake or a speed test the service raised:
/// who owns the input, what the takeover draws, and what each key, each press on a drawn
/// legend entry, a press elsewhere and the right button do.
#[test]
fn every_takeover_draws_its_card_and_takes_its_keys() {
    let fonts = crate::theme::build_fonts().unwrap();
    crate::textprobe::set_bare(true);
    let rows = rows();
    let seen: Vec<Shows> = rows.iter().map(|r| shows(r.raise, &fonts)).collect();
    let named = |name: &str| {
        let i = (rows.iter().position(|r| r.name == name)).unwrap_or_else(|| panic!("{name}"));
        seen[i].clone()
    };
    let mut wrong = Vec::new();
    for (row, seen) in rows.iter().zip(&seen) {
        let (shapes, text) = match &row.draws {
            Draws::Own(shapes, text) => (shapes.clone(), text.clone()),
            Draws::Like(names) => names.iter().map(|n| named(n)).fold(
                (Vec::new(), Vec::new()),
                |(mut shapes, mut text), s| {
                    shapes.extend(s.shapes);
                    text.extend(s.text);
                    (shapes, text)
                },
            ),
        };
        let want = Shows {
            owner: row.owner,
            shapes,
            text,
        };
        if *seen != want {
            wrong.push(format!("{}\n  drew {seen:?}\n  want {want:?}", row.name));
        }
        if row.owner.is_some() {
            let acts = acts(row.raise, &fonts);
            if acts != row.acts {
                wrong.push(format!("{}\n  acts {acts}\n  want {}", row.name, row.acts));
            }
        }
    }
    crate::textprobe::set_bare(false);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A field open on the screen under a takeover takes nothing typed and no key: the takeover
/// owns the input, and a host stops the text input it keeps up for an open field.
#[test]
fn a_field_under_a_takeover_takes_nothing_typed() {
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new()), searching()]);
    let typed = |s: &Shell| {
        let field = s.stack.last().and_then(|top| top.view().edit_field());
        field.map(|f| f.text).unwrap_or_default()
    };
    super::draw(&mut s);
    s.text_input("ab");
    parked(&mut s);
    s.text_input("c");
    assert_eq!(typed(&s), "ab", "the typing stays off the field");
    assert!(!s.editing() && s.edit_field().is_none());
    s.key(crate::input::Key::Backspace, false, false);
    assert_eq!(typed(&s), "ab", "and so does the key");
    assert!(s.wake.card().is_none(), "Backspace is the card's B");
    assert!(s.editing(), "the field is back once the card is gone");
}

/// Drawn by the CPU the takeover's ground is one kept picture: the same as drawn afresh, and a
/// new one once the palette moves.
#[test]
fn a_kept_ground_follows_the_palette() {
    let fonts = crate::theme::build_fonts().unwrap();
    let (mut s, _library, _bus) = on_shelf();
    s.device.platform = crate::platform::Platform::Kodi;
    let mut surface = skia_safe::surfaces::raster_n32_premul((640, 360)).unwrap();
    let mut ground = |s: &mut Shell, palette: &str| {
        s.settings.ui_palette = palette.into();
        s.sync();
        // One frame hands the takeover the surface's size and this palette's ink.
        s.render(surface.canvas(), 640, 360, &fonts, None, None, &[]);
        let (all, still) = (Rect::from_wh(640.0, 360.0), crate::render::Look::STILL);
        let ground = crate::view::shell::Ground(s.scene());
        crate::render::Painter::paint(&ground, surface.canvas(), &s.ui, &fonts, all, 1.0, &still);
        let pixels = surface.peek_pixels().unwrap();
        pixels.bytes().unwrap().to_vec()
    };
    let violet = ground(&mut s, "violet");
    assert_eq!(violet, ground(&mut s, "violet"), "the copy is the picture");
    let graphite = ground(&mut s, "graphite");
    assert_ne!(violet, graphite);
    let (mut fresh, _library, _bus) = on_shelf();
    fresh.device.platform = crate::platform::Platform::Kodi;
    assert_eq!(graphite, ground(&mut fresh, "graphite"));
}

/// A friend who joins can't open the host's Devices page: their wait asks them to send the code.
/// Every other wait names that page.
#[test]
fn only_a_joins_wait_asks_for_the_code_to_be_sent() {
    let wait = |invite_ended| {
        let (mut s, console, _bus, row) = super::unlock_gate::shell_for(None, true);
        let row = HostRow {
            invite_ended,
            paired: false,
            ..row
        };
        s.start_connect(ConnectIntent::to_host(&row, None));
        console.set_device_code("1234".into());
        s.sync();
        s.session_phase(SessionPhase::AwaitingApproval(""));
        s.card().expect("the connect card").1.body
    };
    use pf_l10n::client as l;
    let code = l::pair_device_code("1234");
    let (send, starts) = (l::join_send_code_hint(), l::join_starts_itself());
    assert_eq!(wait(Some(false)), format!("{send}\n{starts}\n{code}"));
    let approve = l::dial_approve_no_pin(HOST);
    assert_eq!(wait(None), format!("{approve}\n{code}"));
}

/// A dial that has no code yet clears the last one: the next screen shows no host's old code.
#[test]
fn an_empty_code_clears_the_last_one() {
    let (mut s, console, _bus, _row) = super::unlock_gate::shell_for(None, true);
    let mut after = |code: &str| {
        console.set_device_code(code.into());
        s.sync();
        s.device.code.clone()
    };
    assert_eq!(after("1234").as_deref(), Some("1234"));
    assert_eq!(after(""), None);
}

/// A dial or an access request starts without the last one's code: its screen would show that
/// one until the host asks.
#[test]
fn a_new_request_drops_the_last_code() {
    let (mut s, _console, _bus, row) = super::unlock_gate::shell_for(None, true);
    // A paired host's profiles are asked for before its dial.
    let row = HostRow {
        paired: false,
        ..row
    };
    s.device.code = Some("1234".into());
    s.start_connect(ConnectIntent::to_host(&row, None));
    assert_eq!(s.device.code, None);
    s.session_phase(SessionPhase::AwaitingApproval("5678"));
    assert_eq!(s.device.code.as_deref(), Some("5678"));

    s.device.code = Some("1234".into());
    s.send_cmd(ConsoleCmd::RequestAccess {
        req: Default::default(),
        addr: "10.0.0.2".into(),
        port: 9777,
        fp_hex: "ab".repeat(32),
        device_name: "Deck".into(),
    });
    assert_eq!(s.device.code, None);
}

/// Live, a pad's buttons are the game's: while a controller drives, the card names no key. A
/// press on the card still turns the sound on.
#[test]
fn a_live_controller_card_names_keys_only_for_keys() {
    let card = |s: &Shell| s.card().map(|(_, c)| (c.keys.len(), c.tap));
    let rows: [(Raise, _, _); 2] = [
        (pad_live, 1, None),
        (pad_sound, 2, Some(MenuEvent::Confirm)),
    ];
    for (raise, keys, tap) in rows {
        let (mut s, _bus) = build(&[raise]);
        assert_eq!(card(&s), Some((keys, tap)));
        s.glyphs = crate::glyphs::GlyphStyle::Letters;
        assert_eq!(card(&s), Some((0, tap)));
    }
}

/// The service reads the switch under its own pad session's key only. Its offer starts off, and
/// a new pad session starts with none.
#[test]
fn the_service_follows_the_sound_switch() {
    let (mut s, _bus) = build(&[pad_sound]);
    let req = s.pad_session.as_ref().expect("the card").req.clone();
    assert!(!s.console.pad_session_sound(&req));
    s.handle_menu(MenuEvent::Confirm);
    assert!(s.console.pad_session_sound(&req));
    pad_live(&mut s);
    let next = s.pad_session.as_ref().expect("the card").req.clone();
    assert!(!s.console.pad_session_sound(&req) && !s.console.pad_session_sound(&next));
    s.console.offer_pad_session_sound(&req);
    assert_eq!(s.console.flip_pad_session_sound(), None, "an old offer");
}

/// Leaving the controller card tells the service which pad session to close.
#[test]
fn leaving_the_controller_card_names_its_pad_session() {
    let (mut s, bus) = build(&[pad_live]);
    let req = s.pad_session.as_ref().expect("the card").req.clone();
    bus.drain();
    s.close_pad_session();
    assert_eq!(bus.drain(), vec![ConsoleCmd::LeavePadSession { req }]);
    assert!(s.pad_session.is_none());
}
