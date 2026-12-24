//! The stage's UI over a stream against the draws it had by hand: the same inputs and the same
//! frames through both. What is sent to the host, what a command asks for, and at rest the picture
//! and the layer are the same. The stats panel's look is the one difference, so its place is left
//! out of the picture, and its lines are compared as lines.
//!
//! `ROOM` picks one of [`ROOMS`], and `FAULT` plants a fault that has to be found.

use std::time::{Duration, Instant};

use pf_client_core::console::{PointerButton, PointerInput};
use pf_client_core::menu_nav::{MenuDir, MenuEvent};
use pf_client_core::overlay_actions::{OverlayConfig, RingPlatform};
use pf_client_core::ring::{RingCommand, RingFacts, RingInput};
use pf_client_core::shortcuts::{resolve, Client};
use pf_console_ui::theme::{self, Fonts, Frame};
use pf_console_ui::widgets::{KeyMsg, Keyboard};
use pf_console_ui::{Painted, Ring, StreamUi};
use punktfunk_core::hud::{HudLine, StatsSnapshot, StatsVerbosity, Summary};
use punktfunk_core::input::{InputEvent, InputKind};
use skia_safe::{Canvas, Color, Contains, IRect, Rect, Surface};

use super::super::keys::KeyRouter;
use super::was::{draw_notice, StatsOverlay};
use super::{chrome_scale, over, route, type_keys, Routed, Stats};
use crate::platform::KeyMouse;

/// A UI canvas and the interface size: the Switch in the hand and docked, a PS5 whose console
/// rasters on the CPU and one that draws on the GPU, and both ends of the interface size.
/// The last two make each key of the keyboard a whole number of pixels wide, so the keys are the same
/// to the last bit. Elsewhere the ones that were drawn by hand stand between two pixels, and those of
/// the tree do not. The notice is centred, so it is between two pixels in every room.
const ROOMS: [((u32, u32), f32); 8] = [
    ((1280, 720), 1.0),
    ((1920, 1080), 1.0),
    ((3840, 2160), 1.0),
    ((1920, 1080), 1.5),
    ((3840, 2160), 2.0),
    ((1280, 720), 0.75),
    ((493, 800), 1.0),
    ((986, 1600), 1.0),
];

/// How many levels a pixel of the picture may be out of the range of the nine around it in the other
/// picture, where the pictures are up to half a pixel apart: half of the way from black to white, as a
/// line of one pixel is where it lies over two.
const BETWEEN: u8 = 128;

#[derive(Clone, Copy, Debug)]
enum Act {
    Do(MenuEvent),
    Toggle,
    Fire(Quick),
    Vk(u8),
    /// A press of the mouse, in shares of the keyboard's tray from its corner: over 1 is outside.
    Point(f32, f32),
    /// Other figures.
    Window(u32),
    /// The presenter's line.
    Local(&'static str),
    Say(Option<&'static str>),
}

#[derive(Clone, Copy, Debug)]
enum Quick {
    Keyboard,
    Stats,
}

impl Quick {
    fn command(self) -> RingCommand {
        match self {
            Quick::Keyboard => RingCommand::Keyboard,
            Quick::Stats => RingCommand::CycleStats,
        }
    }
}

fn snapshot(n: u32) -> StatsSnapshot {
    let sum = |us: u32| Summary {
        n: 60,
        mean_us: us,
        min_us: us / 2,
        max_us: us * 3,
        p50_us: us,
        p95_us: us * 2,
        p99_us: us * 2,
    };
    StatsSnapshot {
        window_ms: 1000,
        width: 1920,
        height: 1080,
        refresh_hz: 60,
        codec: "HEVC".into(),
        bit_depth: 8,
        decoder: "nvdec".into(),
        received: 60,
        bytes: 2_500_000 + u64::from(n) * 111_111,
        decoded: Some(60),
        presented: Some(60 - n % 3),
        e2e: sum(9000 + n * 170),
        host_net: sum(4000),
        host: sum(2500),
        net: sum(1500),
        decode: sum(3000 + n * 90),
        display: sum(2000),
        lost: n % 4,
        rtt_us: Some(2400 + n * 100),
        ..StatsSnapshot::default()
    }
}

fn facts() -> RingFacts {
    RingFacts {
        stats_tier: "Off".into(),
        mode: (1920, 1080, 60),
        native_mode: (1920, 1080, 60),
        addr: "192.0.2.1".into(),
        pointer_granted: true,
        pad_mouse_target: 1,
        ..RingFacts::default()
    }
}

fn keys() -> KeyRouter {
    let kind = Client::Kodi;
    let ring = OverlayConfig::parse("", RingPlatform::Desktop);
    KeyRouter::new(&resolve("", kind, false, ""), &ring)
}

/// The draws by hand, as the stage had them.
struct Old {
    ring: Ring,
    typing: bool,
    keyboard: Keyboard,
    seat: f64,
    hud: StatsOverlay,
    notice: Option<&'static str>,
}

impl Old {
    fn type_key(&mut self, msg: KeyMsg, done_key: bool, sent: &mut Vec<String>) {
        let tap = |vk: u32, sent: &mut Vec<String>| {
            sent.push(said(&event(InputKind::KeyDown, vk)));
            sent.push(said(&event(InputKind::KeyUp, vk)));
        };
        match msg {
            KeyMsg::Type(ch) => sent.push(said(&event(InputKind::TextInput, u32::from(ch)))),
            KeyMsg::Backspace => tap(0x08, sent),
            KeyMsg::Done => {
                if done_key {
                    tap(0x0D, sent);
                }
                self.typing = false;
            }
            KeyMsg::None => {}
        }
    }

    fn routed(&mut self, routed: Routed, (w, h): (u32, u32), sent: &mut Vec<String>) {
        match routed {
            Routed::ToggleDial(_) if self.typing => self.typing = false,
            Routed::ToggleDial(_) => self.ring.input(RingInput::Toggle {
                x: w as f32 / 2.0,
                y: h as f32 / 2.0,
            }),
            Routed::Dial(ev) if self.typing => {
                let done_key = matches!(ev, MenuEvent::Confirm);
                let (msg, _) = self.keyboard.menu(ev);
                self.type_key(msg, done_key, sent);
            }
            Routed::Dial(ev) => drop(self.ring.menu(ev)),
            Routed::Command(cmd) => self.run(cmd, sent),
        }
        while let Some(cmd) = self.ring.take_command() {
            self.run(cmd, sent);
        }
    }

    fn run(&mut self, cmd: RingCommand, sent: &mut Vec<String>) {
        sent.push(format!("{cmd:?}"));
        match cmd {
            RingCommand::CycleStats => self.hud.cycle(),
            RingCommand::Keyboard => self.typing = !self.typing,
            _ => {}
        }
    }

    fn shows(&self) -> bool {
        self.hud.tier != StatsVerbosity::Off
            || self.notice.is_some()
            || self.ring.damage() != 0
            || self.typing
            || self.seat > 0.0
    }

    fn draw(&mut self, canvas: &Canvas, room: &Room, dt: f64) {
        let ((w, h), scale) = (room.size, room.scale);
        let (ui, fonts) = (&room.ui, &room.fonts);
        self.hud.draw(canvas, fonts, scale);
        if let Some(text) = self.notice {
            draw_notice(canvas, ui, fonts, text, (w, h), scale);
        }
        self.ring.render(canvas, ui, w, h, scale, fonts, dt);
        self.seat = self.keyboard.seat(self.typing, ui.reduce_motion, dt);
        if self.seat > 0.0 {
            let (w, bottom, k) = (f64::from(w), f64::from(h), f64::from(scale));
            (self.keyboard).render(canvas, ui, fonts, w, bottom, self.seat, k);
        }
    }
}

struct New {
    ui: StreamUi,
    stats: Stats,
    opener: Option<u8>,
    notice: Option<&'static str>,
    fault: String,
}

impl New {
    fn routed(&mut self, routed: Routed, size: (u32, u32), sent: &mut Vec<String>) {
        let right = matches!(routed, Routed::Dial(MenuEvent::Move(MenuDir::Right)));
        if self.fault == "step" && right && self.ui.typing() {
            return;
        }
        let fired = route(routed, &mut self.ui, &mut self.opener, size);
        type_keys(&mut self.ui, true, |ev| {
            if self.fault != "key" || ev.code != 0x08 {
                sent.push(said(ev));
            }
        });
        let picked = std::iter::from_fn(|| self.ui.ring.take_command());
        for cmd in fired.into_iter().chain(picked.collect::<Vec<_>>()) {
            sent.push(format!("{cmd:?}"));
            match cmd {
                RingCommand::CycleStats => self.stats.cycle(),
                RingCommand::Keyboard => self.ui.keyboard(!self.ui.typing()),
                _ => {}
            }
        }
    }

    fn set(&mut self, room: &Room, facts: &RingFacts) -> bool {
        let now = Instant::now();
        let mut over = over(now, room.size, room.scale, &self.stats, self.notice, facts);
        if self.fault == "foot" {
            over.pill_air -= 3.0;
        }
        self.ui.set(&over, None, &room.ui, &room.fonts)
    }

    fn shows(&self) -> bool {
        self.ui.shows() || self.fault == "layer"
    }
}

fn event(kind: InputKind, code: u32) -> InputEvent {
    crate::core::input::event(kind, code, (0, 0), 0)
}

fn said(ev: &InputEvent) -> String {
    format!("{:?} {:#x}", ev.kind, ev.code)
}

struct Room {
    size: (u32, u32),
    scale: f32,
    ui: Frame,
    fonts: Fonts,
}

struct Pair {
    room: Room,
    old: Old,
    new: New,
    facts: RingFacts,
    /// The keys of a keyboard on the desk, a router for each stage.
    keys: [KeyRouter; 2],
    window: u32,
    local: &'static str,
    sent: [Vec<String>; 2],
    small: Surface,
    full: [Surface; 2],
    last: Instant,
    found: Vec<String>,
    /// Of the picture at rest, beside the keyboard and on it.
    most: [Off; 2],
    frames: usize,
}

impl Pair {
    fn new((size, ui): ((u32, u32), f32), reduced: bool, fault: &str) -> Pair {
        let raster =
            |w: u32, h: u32| skia_safe::surfaces::raster_n32_premul((w as i32, h as i32)).unwrap();
        let ink = theme::Ink::of(pf_console_ui::palette::palette("violet"));
        let mut ring = Ring::new();
        ring.set_facts(&facts());
        let mut pair = Pair {
            room: Room {
                size,
                scale: chrome_scale(size.1, ui),
                ui: Frame::new(ink, reduced, true, 0.0),
                fonts: theme::build_fonts_with(&[]).expect("the kit's fonts"),
            },
            old: Old {
                ring,
                typing: false,
                keyboard: Keyboard::new(),
                seat: 0.0,
                hud: StatsOverlay::new(StatsVerbosity::Off, true),
                notice: None,
            },
            new: New {
                ui: StreamUi::default(),
                stats: Stats::new(StatsVerbosity::Off, true),
                opener: None,
                notice: None,
                fault: fault.into(),
            },
            facts: facts(),
            keys: [keys(), keys()],
            window: 0,
            local: "119 presented",
            sent: Default::default(),
            small: raster(8, 8),
            full: [raster(size.0, size.1), raster(size.0, size.1)],
            last: Instant::now(),
            found: Vec::new(),
            most: Default::default(),
            frames: 0,
        };
        pair.frame();
        pair
    }

    fn act(&mut self, act: Act) {
        let size = self.room.size;
        let mut routed = None;
        match act {
            Act::Do(ev) => routed = Some(Routed::Dial(ev)),
            Act::Toggle => routed = Some(Routed::ToggleDial(Some(0))),
            Act::Fire(quick) => routed = Some(Routed::Command(quick.command())),
            Act::Vk(vk) => {
                let open = [
                    self.old.ring.open() || self.old.typing,
                    self.new.ui.ring.open() || self.new.ui.typing(),
                ];
                for down in [true, false] {
                    let key = KeyMouse::Key {
                        vk,
                        down,
                        repeat: false,
                    };
                    for (i, open) in open.into_iter().enumerate() {
                        let (mut wire, mut out) = (Vec::new(), Vec::new());
                        self.keys[i].step(key, Instant::now(), open, &mut wire, &mut out);
                        self.sent[i].extend(wire.iter().map(said));
                        for r in out {
                            match i {
                                0 => self.old.routed(r, size, &mut self.sent[0]),
                                _ => self.new.routed(r, size, &mut self.sent[1]),
                            }
                        }
                    }
                }
            }
            Act::Point(x, y) => self.point(x, y),
            Act::Window(n) => self.window = n,
            Act::Local(text) => self.local = text,
            Act::Say(text) => (self.old.notice, self.new.notice) = (text, text),
        }
        if let Some(r) = routed {
            self.old.routed(r.clone(), size, &mut self.sent[0]);
            self.new.routed(r, size, &mut self.sent[1]);
        }
        let snap = snapshot(self.window);
        self.old.hud.take(&snap);
        self.old.hud.set_local(vec![self.local.into()]);
        self.new.stats.take(&snap);
        self.new.stats.say(self.local.into());
        self.facts.stats_tier = self.new.stats.tier.label().into();
        self.old.ring.set_facts(&self.facts);
    }

    /// A mouse's press at this share of the seated tray, on both.
    fn point(&mut self, x: f32, y: f32) {
        let ((w, h), k) = (self.room.size, self.room.scale);
        let tray_w = (560.0 * k).min(w as f32 - 32.0 * k);
        let tray_h = (5.0 * 42.0 + 4.0 * 7.0 + 28.0) * k;
        let x = (w as f32 - tray_w) / 2.0 + x * tray_w;
        let y = h as f32 - tray_h + y * tray_h;
        if self.old.typing {
            let p = pf_console_ui::widgets::press_at(x.into(), y.into());
            if self.old.keyboard.covers(p) {
                let msg = self.old.keyboard.pointer(p).0;
                self.old.type_key(msg, true, &mut self.sent[0]);
            } else {
                self.old.typing = false;
            }
        }
        let down = PointerInput::Down {
            x,
            y,
            button: PointerButton::Primary,
            touch: false,
        };
        self.new.ui.pointer(down);
        let sent = &mut self.sent[1];
        type_keys(&mut self.new.ui, true, |ev| sent.push(said(ev)));
    }

    /// One frame of each, by the clock on the wall.
    fn frame(&mut self) -> bool {
        let dt = self.last.elapsed().as_secs_f64().min(0.1);
        self.last = Instant::now();
        self.frames += 1;
        self.old.ring.tick();
        let canvas = self.small.canvas();
        self.old.draw(canvas, &self.room, dt);
        let draws = self.new.set(&self.room, &self.facts);
        if draws {
            (self.new.ui).frame(canvas, None, &self.room.ui, &self.room.fonts);
        }
        let ui = &self.room.ui;
        self.room.ui = ui.next(ui.ink, ui.reduce_motion, true, 0.0);
        draws
    }

    /// Lets both come to rest and holds one against the other.
    fn rest(&mut self, what: &str) {
        let since = Instant::now();
        // Under load a frame can take longer than the longest step of a motion.
        let mut moves = true;
        while since.elapsed() < Duration::from_millis(1100)
            || moves && since.elapsed() < Duration::from_secs(5)
        {
            moves = self.frame();
            std::thread::sleep(Duration::from_millis(2));
        }
        if moves {
            self.found.push(format!("{what}: it still asks for frames"));
        }
        let mut miss = |a: String, b: String| {
            if a != b {
                self.found.push(format!("{what}: {a} was, {b} is"));
            }
        };
        miss(format!("{:?}", self.sent[0]), format!("{:?}", self.sent[1]));
        miss(
            format!("layer {}", self.old.shows()),
            format!("layer {}", self.new.shows()),
        );
        miss(
            format!("{:?}", (self.old.ring.open(), self.old.typing)),
            format!("{:?}", (self.new.ui.ring.open(), self.new.ui.typing())),
        );
        let lines = |l: &[HudLine]| {
            format!(
                "{:?}",
                l.iter().map(|l| (l.role, &l.text)).collect::<Vec<_>>()
            )
        };
        miss(
            lines(&self.old.hud.shown().unwrap_or_default()),
            lines(self.new.stats.shown().unwrap_or_default()),
        );
        let [a, b] = &mut self.full;
        a.canvas().clear(Color::TRANSPARENT);
        b.canvas().clear(Color::TRANSPARENT);
        self.old.draw(a.canvas(), &self.room, 0.0);
        let painted = (self.new.ui).frame(b.canvas(), None, &self.room.ui, &self.room.fonts);
        let Painted::Rects(on) = painted else {
            panic!("no map is up");
        };
        // The panel is the first of them.
        let panel = self.new.stats.shown().and(on.first().copied());
        let panel = panel.map(|new| {
            let old = self.old.hud.plate(&self.room.fonts, self.room.scale);
            let both = Rect::join2(old, Rect::from(new));
            IRect::new(0, 0, both.right as i32 + 2, both.bottom as i32 + 2)
        });
        let keys = self.new.ui.typing().then(|| {
            let ((w, h), k) = (self.room.size, self.room.scale);
            let tray = (560.0 * k).min(w as f32 - 32.0 * k);
            IRect::new(
                ((w as f32 - tray) / 2.0) as i32 - 2,
                h as i32 / 3,
                w as i32,
                h as i32,
            )
        });
        let off = differ(a, b, panel.unwrap_or_default(), keys.unwrap_or_default());
        let whole = self.room.scale.fract() == 0.0
            && self.room.size.0 % 493 == 0
            && self.new.notice.is_none();
        for (i, limit) in [BETWEEN, if whole { 0 } else { BETWEEN }]
            .into_iter()
            .enumerate()
        {
            if off[i].out > limit {
                (self.found).push(format!("{what}: the picture is off, {:?}", off[i]));
            }
            if off[i].out >= self.most[i].out {
                self.most[i] = off[i];
            }
        }
        self.sent = Default::default();
    }
}

/// By how much two pictures differ in one part.
#[derive(Clone, Copy, Debug, Default)]
struct Off {
    /// The most a channel differs by.
    most: u8,
    /// The most a channel of a pixel is out of the range of the nine around it in the other picture,
    /// and where.
    out: u8,
    at: (usize, usize),
}

/// How the pictures differ outside of `but`: beside `keys` and in it.
fn differ(a: &mut Surface, b: &mut Surface, but: IRect, keys: IRect) -> [Off; 2] {
    let (w, h) = (a.width() as usize, a.height() as usize);
    let (a, b) = (a.peek_pixels().unwrap(), b.peek_pixels().unwrap());
    let (row, a, b) = (a.row_bytes(), a.bytes().unwrap(), b.bytes().unwrap());
    let mut off = [Off::default(); 2];
    let out = |of: &[u8], by: &[u8], x: usize, y: usize, c: usize| {
        let v = of[y * row + x * 4 + c];
        let (mut lo, mut hi) = (255, 0);
        for y in y.saturating_sub(1)..(y + 2).min(h) {
            for x in x.saturating_sub(1)..(x + 2).min(w) {
                let v = by[y * row + x * 4 + c];
                (lo, hi) = (v.min(lo), v.max(hi));
            }
        }
        v.saturating_sub(hi).max(lo.saturating_sub(v))
    };
    for y in 0..h {
        if a[y * row..][..w * 4] == b[y * row..][..w * 4] {
            continue;
        }
        for x in 0..w {
            let p = skia_safe::IPoint::new(x as i32, y as i32);
            let i = y * row + x * 4;
            if but.contains(p) || a[i..i + 4] == b[i..i + 4] {
                continue;
            }
            let off = &mut off[usize::from(keys.contains(p))];
            for c in 0..4 {
                off.most = a[i + c].abs_diff(b[i + c]).max(off.most);
                let out = out(a, b, x, y, c).max(out(b, a, x, y, c));
                if out > off.out {
                    (off.out, off.at) = (out, (x, y));
                }
            }
        }
    }
    off
}

const LONG: &str =
    "The host did not start the game: Quail is already running on the living room PC.";

fn script(narrow: bool) -> Vec<Act> {
    use Act::*;
    use MenuDir::{Down, Left, Right, Up};
    use MenuEvent::{Back, Confirm, Move, Secondary, Sector, Tertiary};
    // By hand a notice wider than the picture ran off both sides of it.
    let long = if narrow { "Quail did not start." } else { LONG };
    let go = |dir| Do(Move(dir));
    let (ok, keyboard, stats) = (Do(Confirm), Fire(Quick::Keyboard), Fire(Quick::Stats));
    let mut all = vec![
        // The stats, off and on, with other figures and the presenter's other line.
        Say(Some("This device can only watch.")),
        stats,
        Window(1),
        stats,
        Window(2),
        Local("118 presented, 2 missed · waiting for a keyframe"),
        stats,
        Window(3),
        Say(Some(long)),
        Say(None),
        stats,
        Say(Some(long)),
        // The ring: a stick round it, a slot, its sheet, and away by its chord.
        Toggle,
        Do(Sector(Some(0))),
        Do(Sector(Some(2))),
        Do(Sector(Some(5))),
        Do(Sector(None)),
        go(Right),
        go(Down),
        Say(None),
        Toggle,
        Toggle,
        Do(Sector(Some(3))),
        ok,
        Do(Back),
        Toggle,
        ok,
        go(Down),
        go(Down),
        ok,
        go(Up),
        Do(Back),
        Do(Back),
        // The keys, with a pad: to every edge, Shift, the layers, and each way out.
        keyboard,
        go(Down),
        go(Right),
        go(Right),
        ok,
        ok,
        Do(Tertiary),
        go(Up),
        go(Up),
        go(Up),
        ok,
        Do(Back),
        keyboard,
        go(Left),
        go(Left),
        go(Left),
        ok,
        go(Down),
        go(Down),
        go(Down),
        go(Down),
        go(Down),
        ok,
        go(Right),
        ok,
        go(Up),
        ok,
        ok,
        Do(Secondary),
        keyboard,
        ok,
        go(Down),
        go(Left),
        ok,
        go(Up),
        ok,
        Toggle,
        keyboard,
        go(Down),
        go(Right),
        go(Right),
        go(Right),
        go(Right),
        go(Right),
        ok,
        keyboard,
        Say(Some(long)),
        stats,
        // The mouse: a key of each row, between two keys, and beside the tray.
        Point(0.07, 0.12),
        Point(0.31, 0.3),
        Point(0.93, 0.5),
        Point(0.5, 0.7),
        Point(0.5, 0.01),
        Point(0.3, 0.9),
        Point(0.31, 0.3),
        Point(0.1, 0.9),
        Point(0.7, 0.9),
        Point(0.5, -0.5),
        keyboard,
        Point(0.93, 0.9),
        keyboard,
        stats,
    ];
    // The keys of a keyboard on the desk: arrows, Return, Space, a letter, Backspace, Escape.
    for vk in [0x26, 0x25, 0x0D, 0x20, 0x41, 0x27, 0x28, 0x0D, 0x08] {
        all.push(Vk(vk));
    }
    all.extend([
        Vk(0x41),
        keyboard,
        Vk(0x1B),
        stats,
        stats,
        Say(None),
        keyboard,
        keyboard,
        Toggle,
        keyboard,
    ]);
    all.extend([go(Right), ok, Do(Back), Do(Back), Toggle, Do(Back)]);
    all
}

#[test]
fn both_stages_do_the_same() {
    let var = |name: &str| std::env::var(name).unwrap_or_default();
    let (fault, only) = (var("FAULT"), var("ROOM").parse::<usize>().ok());
    let rooms = (0..ROOMS.len()).filter(|i| only.is_none_or(|o| o == *i));
    let runs: Vec<_> = rooms.flat_map(|i| [(i, false), (i, true)]).collect();
    let bad: Vec<String> = std::thread::scope(|s| {
        let runs = runs.iter().map(|&(room, reduced)| {
            let fault = fault.clone();
            s.spawn(move || {
                let mut pair = Pair::new(ROOMS[room], reduced, &fault);
                let script = script(ROOMS[room].0 .0 < 1000);
                for (i, act) in script.iter().enumerate() {
                    pair.act(*act);
                    pair.rest(&format!("{i} {act:?}"));
                }
                println!(
                    "{:?} at {:.3}, reduced {reduced}: {} acts, {} frames, most {:?}, {} found",
                    ROOMS[room].0,
                    pair.room.scale,
                    script.len(),
                    pair.frames,
                    pair.most,
                    pair.found.len()
                );
                for f in pair.found.iter().take(6) {
                    println!("    {f}");
                }
                pair.found
            })
        });
        let runs: Vec<_> = runs.collect();
        runs.into_iter().flat_map(|r| r.join().unwrap()).collect()
    });
    assert!(bad.is_empty(), "{} differ", bad.len());
}

/// Prints what a frame takes in which nothing over the picture changed: the draw by hand, the new
/// one, and the question whether there is something to draw, each in the middle of 60.
#[test]
fn an_unchanged_frame_is_timed() {
    use Act::*;
    let middle = |mut run: Box<dyn FnMut() + '_>| {
        let mut all: Vec<Duration> = (0..60)
            .map(|_| {
                let since = Instant::now();
                run();
                since.elapsed()
            })
            .collect();
        all.sort();
        all[30]
    };
    for (what, acts) in [
        ("stats", &[Fire(Quick::Stats)][..]),
        ("stats, ring", &[Fire(Quick::Stats), Toggle][..]),
        (
            "stats, keyboard",
            &[Fire(Quick::Stats), Fire(Quick::Keyboard)][..],
        ),
    ] {
        let mut pair = Pair::new(ROOMS[1], false, "");
        for act in acts {
            pair.act(*act);
        }
        pair.rest(what);
        let Pair {
            room,
            old,
            new,
            facts,
            full: [a, b],
            ..
        } = &mut pair;
        let was = middle(Box::new(|| {
            a.canvas().clear(Color::TRANSPARENT);
            old.draw(a.canvas(), room, 0.0);
        }));
        let asks = middle(Box::new(|| assert!(!new.set(room, facts))));
        let is = middle(Box::new(|| {
            new.set(room, facts);
            b.canvas().clear(Color::TRANSPARENT);
            new.ui.frame(b.canvas(), None, &room.ui, &room.fonts);
        }));
        println!("{what}: a frame was {was:?} and is {is:?}, asking is {asks:?}");
    }
}
