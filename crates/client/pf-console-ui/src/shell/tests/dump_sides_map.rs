//! Ignored eyeball dump of the split screen at the dump's size: the map in each state, the
//! compact map, and what lies over a stream on one side. The whole window, several sides
//! composed, is `dump_sides_window.rs`; both share this file's rig.
//!
//! `PF_CONSOLE_DUMP=<dir> cargo test -p pf-console-ui --lib -- --ignored dump_sides_map`.
//! A scene that panics prints `dump: <scene> at <size>: <reason>` and the dump goes on.
//! `PF_DUMP_ONLY=<text>` runs the scenes whose name holds the text.

use super::shots::answered;
use super::{finish_motion, shell};
use crate::dump::Dump;
use crate::model::HostRow;
use crate::screens::home::HomeScreen;
use crate::screens::map::{Input, Plays};
use crate::screens::Screen;
use crate::shell::Shell;
use crate::theme::{fill, Fonts, Frame};
use pf_client_core::menu_nav::{MenuDir, MenuEvent, PadInfo};
use pf_client_core::sides::{MapAction, Rect as Part, SideId, Sides, Who};
use punktfunk_core::config::GamepadPref;
use punktfunk_core::video_fit::{place, VideoFit};
use skia_safe::{Canvas, Color4f, Rect, Surface};

/// The steps of 1/60 s a run of frames is saved at, counted from the first frame that shows
/// the change. The last is a settled frame.
pub(super) const RUN: [usize; 9] = [0, 1, 2, 3, 4, 6, 8, 12, 24];
/// Frames a console takes to come to rest, and a map after a press: the focus plate's spring has
/// landed by the 24th, its shadow is gone by the 36th.
pub(super) const CONSOLE_SETTLE: usize = 30;
pub(super) const SETTLE: usize = 36;
/// One frame of the dumps' clock, s.
pub(super) const STEP: f64 = 1.0 / 60.0;

/// The dump's folder, size and fonts, and the guard around each scene.
pub(super) struct Rig {
    pub d: Dump,
    pub fonts: Fonts,
}

impl Rig {
    pub(super) fn new(d: Dump) -> Rig {
        Rig {
            d,
            fonts: crate::theme::build_fonts().unwrap(),
        }
    }

    /// Runs one scene and says how long it took; a panic in it is reported and the next scene
    /// runs.
    pub(super) fn scene(&self, name: &str, body: impl FnOnce()) {
        if (std::env::var("PF_DUMP_ONLY")).is_ok_and(|only| !name.contains(&only)) {
            return;
        }
        let start = std::time::Instant::now();
        let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(body));
        println!("dump-time {name}: {:.1} s", start.elapsed().as_secs_f64());
        let Err(why) = run else { return };
        let why = (why.downcast_ref::<String>().cloned())
            .or_else(|| why.downcast_ref::<&str>().map(|s| (*s).to_owned()))
            .unwrap_or_default();
        let why: String = why.replace('\n', " ").chars().take(240).collect();
        crate::dump::say(format!("dump: {name} at {}x{}: {why}", self.d.w, self.d.h));
    }
}

// --- The fixtures: hosts, sides, controllers -------------------------------------------------

fn hosts() -> Vec<HostRow> {
    let row = |key: &str, name: &str, addr: &str, online: bool| HostRow {
        addr: addr.into(),
        online,
        can_wake: !online,
        ..HostRow::fixture(key, name)
    };
    vec![
        row("aa11", "Battlestation", "10.0.0.20", true),
        row("bb22", "Living Room", "10.0.0.21", true),
        row("cc33", "Office Tower", "10.0.0.22", false),
    ]
}

/// A console on the Hosts tab with three hosts and a loaded library, its clock fake: two runs
/// give the same frames.
pub(super) fn console() -> Shell {
    let (mut s, console, library) = shell(vec![Screen::Home(HomeScreen::new())]);
    console.set_hosts(hosts());
    answered(&mut s, &library);
    s.fake_clock = Some((100.0, 1.0 / 60.0));
    s
}

/// The sides of a window and who plays on each: pad 1 on the first side, and each later pad on
/// a side it opened.
pub(super) struct World {
    pub sides: Sides,
    /// In opening order. With four: top left, top right, bottom left, bottom right.
    pub ids: Vec<SideId>,
}

pub(super) fn world(n: usize, limit: usize) -> World {
    let mut sides = Sides::new(limit);
    sides.came_into_use(1);
    let mut ids = vec![sides.keyboard()];
    for pad in 2..=n as u32 {
        ids.push(sides.open(Who::Pad(pad)).expect("room for a side"));
    }
    World { sides, ids }
}

const NAMES: [&str; 8] = [
    "DualSense",
    "Pro Controller",
    "Xbox Controller",
    "Stadia Controller",
    "Steam Controller",
    "8BitDo Pro",
    "Logitech F310",
    "Joy-Con Pair",
];

impl World {
    /// The first `n` controllers, each on the side the window puts it on now.
    pub(super) fn pads(&self, n: u8) -> Vec<PadInfo> {
        (1..=n).map(|k| self.pad(k)).collect()
    }

    pub(super) fn pad(&self, k: u8) -> PadInfo {
        let name = NAMES[usize::from(k - 1) % NAMES.len()];
        PadInfo {
            name: name.into(),
            key: format!("045e:0b13:{name}"),
            pref: GamepadPref::Xbox360,
            forwarded: true,
            id: k.to_string(),
            number: Some(k),
            side: self.sides.side_of(u32::from(k)),
            ..Default::default()
        }
    }

    /// The sides in the window's layout order: the order the map lists its cells in.
    pub(super) fn layout(&self) -> Vec<SideId> {
        self.sides.rects(1600, 900).map(|(side, _)| side).collect()
    }
}

/// What a side plays.
pub(super) fn plays(host: &str, game: Option<&str>) -> Plays {
    Plays {
        host: host.into(),
        game: game.map(str::to_owned),
        profile: Some("Anna".into()),
        ..Plays::default()
    }
}

pub(super) fn plays_in(list: &[(SideId, Plays)], side: SideId) -> Option<Plays> {
    list.iter()
        .find(|(s, _)| *s == side)
        .map(|(_, p)| p.clone())
}

// --- Drawing one console at the dump's size --------------------------------------------------

/// `n` frames of `s` over the dump's surface; a controller's console names the first one in its
/// chip, the keyboard's names none.
pub(super) fn frames(
    rig: &Rig,
    s: &mut Shell,
    surface: &mut Surface,
    (pads, keys): (&[PadInfo], bool),
    n: usize,
) {
    let pad = pads.first().filter(|_| !keys);
    let (name, pref) = (pad.map(|p| p.name.as_str()), pad.map(|p| p.pref));
    for _ in 0..n {
        s.render_in(
            surface.canvas(),
            &rig.d.viewport(),
            &rig.fonts,
            name,
            pref,
            pads,
        );
    }
}

/// A map open over a console, and what draws it.
pub(super) struct Open<'a> {
    pub rig: &'a Rig,
    pub s: Shell,
    pub surface: Surface,
    pub pads: Vec<PadInfo>,
    pub keys: bool,
    /// The map draws over a stand-in picture, as over a side that plays.
    pub stream: bool,
}

/// How a map is set up: the window's sides, the side whose console draws it, and who opened it.
pub(super) struct Case {
    pub world: World,
    pub this: SideId,
    pub who: Who,
    pub pads: Vec<PadInfo>,
    pub plays: Vec<(SideId, Plays)>,
    /// The keyboard drives: the hints draw as key caps.
    pub keys: bool,
    pub reduce: bool,
    /// The opener's side plays: the map lies over its picture, drawn by `draw_own_map`.
    pub stream: bool,
}

impl Case {
    /// A map for pad 1 in a window of `n` sides, on its first side, on the likeliest move.
    pub(super) fn new(n: usize, pads: u8) -> Case {
        Case::of(world(n, 4), pads)
    }

    pub(super) fn of(world: World, pads: u8) -> Case {
        Case {
            this: world.ids[0],
            who: Who::Pad(1),
            pads: world.pads(pads),
            plays: Vec::new(),
            keys: false,
            reduce: false,
            stream: false,
            world,
        }
    }

    /// The console settled in its window, then the map opened.
    pub(super) fn open(self, rig: &Rig) -> Open<'_> {
        let Case {
            world,
            this,
            who,
            pads,
            plays,
            keys,
            reduce,
            stream,
        } = self;
        let mut s = console();
        s.settings.reduce_motion = reduce;
        s.note_input_source(match keys {
            true => crate::console::InputSource::Keys,
            false => crate::console::InputSource::Pad,
        });
        s.set_sides(&world.sides, this, |side| plays_in(&plays, side));
        let mut surface = rig.d.surface();
        frames(rig, &mut s, &mut surface, (&pads, keys), CONSOLE_SETTLE);
        s.open_map(&world.sides, who);
        assert_eq!(s.map_open(), Some(who), "the map opened");
        Open {
            rig,
            s,
            surface,
            pads,
            keys,
            stream,
        }
    }
}

impl Open<'_> {
    /// `n` frames, each over what lies under the map.
    pub(super) fn draw(&mut self, n: usize) {
        for _ in 0..n {
            if self.stream {
                let part = Part {
                    x: 0,
                    y: 0,
                    w: self.rig.d.w as u32,
                    h: self.rig.d.h as u32,
                };
                picture(self.surface.canvas(), part, 0);
                let (fonts, pads) = (&self.rig.fonts, &self.pads);
                let canvas = self.surface.canvas();
                // A set scale stands for a side shorter than its window.
                let window = self.rig.d.scale.map_or(part.h, |_| u32::MAX);
                let size = (part.w, part.h);
                assert!(self.s.draw_own_map(canvas, size, window, fonts, pads));
            } else {
                frames(
                    self.rig,
                    &mut self.s,
                    &mut self.surface,
                    (&self.pads, self.keys),
                    1,
                );
            }
        }
    }

    pub(super) fn press(&mut self, ev: MenuEvent) {
        self.s.handle_menu(ev);
    }

    pub(super) fn go(&mut self, dirs: &[MenuDir]) {
        for &dir in dirs {
            self.press(MenuEvent::Move(dir));
        }
    }

    /// What OK would do where the focus stands, which says where it stands.
    pub(super) fn at(&mut self) -> Option<MapAction> {
        self.s
            .map
            .as_mut()
            .expect("the map is open")
            .input(Input::Ok)
    }

    /// Fails the scene unless the focus stands where `want` says.
    pub(super) fn focus(&mut self, want: Option<MapAction>) {
        assert_eq!(self.at(), want, "the focus stands elsewhere");
    }

    /// Settled frames, saved.
    pub(super) fn save(&mut self, name: &str) {
        self.draw(SETTLE);
        self.rig.d.save(&mut self.surface, name);
    }

    /// Frames `0..=RUN's last`, those of `RUN` saved as `<name>-NN`.
    pub(super) fn run(&mut self, name: &str) {
        for step in 0..=RUN[RUN.len() - 1] {
            self.draw(1);
            if RUN.contains(&step) {
                self.rig
                    .d
                    .save(&mut self.surface, &format!("{name}-{step:02}"));
            }
        }
    }

    /// The text of one more frame, for where a word stands.
    pub(super) fn words(&mut self) -> Vec<crate::textprobe::Run> {
        crate::textprobe::begin();
        self.draw(1);
        crate::textprobe::end()
    }

    /// A pointer over the middle of `text`, as drawn. The last run is the topmost: the map
    /// draws over the tab's own titles.
    pub(super) fn hover(&mut self, text: &str) {
        let runs = self.words();
        let run = runs.iter().rfind(|r| r.text == text);
        let run = run.unwrap_or_else(|| panic!("{text:?} is drawn"));
        let (x, y) = ((run.x0 + run.x1) / 2.0, (run.y0 + run.y1) / 2.0);
        let kind = crate::pointer::PointerKind::Move;
        let at = crate::pointer::Pointer {
            x: f64::from(x),
            y: f64::from(y),
            kind,
        };
        assert!(self.s.pointer(at));
    }
}

// --- The stand-in for a stream ---------------------------------------------------------------

/// The size of the frame a stand-in stream sends, px.
const FRAME: (u32, u32) = (1920, 1080);

/// A stand-in picture in `part` of the canvas, `hue` picking its colours: the swapchain's black,
/// then a soft two-colour gradient with a few large shapes, fitted as the presenter fits a frame
/// to a side (`video_fit::place` of `Fit`, as `vk/present.rs` `record_composite` blits it).
pub(super) fn picture(canvas: &Canvas, part: Part, hue: usize) {
    use skia_safe::{gradient, Point, RRect, TileMode};
    let at = Rect::from_xywh(part.x as f32, part.y as f32, part.w as f32, part.h as f32);
    canvas.draw_rect(at, &fill(Color4f::new(0.0, 0.0, 0.0, 1.0)));
    let p = place(VideoFit::Fit, (part.w, part.h), FRAME);
    if p.is_empty() {
        return;
    }
    let pic = Rect::from_xywh(
        (part.x + p.dst_x) as f32,
        (part.y + p.dst_y) as f32,
        p.dst_w as f32,
        p.dst_h as f32,
    );
    let pairs = [
        ([0.93, 0.62, 0.34], [0.10, 0.30, 0.50]),
        ([0.58, 0.86, 0.58], [0.16, 0.16, 0.42]),
        ([0.88, 0.48, 0.72], [0.10, 0.26, 0.30]),
        ([0.95, 0.86, 0.42], [0.26, 0.10, 0.36]),
    ];
    let (from, to) = pairs[hue % pairs.len()];
    let colour = |c: [f32; 3]| Color4f::new(c[0], c[1], c[2], 1.0);
    let mut sky = fill(colour(from));
    sky.set_shader(gradient::shaders::linear_gradient(
        (
            Point::new(pic.left, pic.top),
            Point::new(pic.right, pic.bottom),
        ),
        &gradient::Gradient::new(
            gradient::Colors::new_evenly_spaced(&[colour(from), colour(to)], TileMode::Clamp, None),
            gradient::Interpolation::default(),
        ),
        None,
    ));
    canvas.draw_rect(pic, &sky);
    let (w, h) = (pic.width(), pic.height());
    let at = |fx: f32, fy: f32| Point::new(pic.left + fx * w, pic.top + fy * h);
    canvas.draw_circle(
        at(0.78, 0.26),
        h * 0.2,
        &fill(Color4f::new(1.0, 1.0, 1.0, 0.82)),
    );
    canvas.draw_circle(
        at(0.22, 0.58),
        h * 0.16,
        &fill(Color4f::new(0.0, 0.0, 0.0, 0.5)),
    );
    let slab = Rect::from_xywh(pic.left + 0.08 * w, pic.top + 0.74 * h, 0.84 * w, 0.2 * h);
    let r = h * 0.04;
    canvas.draw_rrect(
        RRect::new_rect_xy(slab, r, r),
        &fill(Color4f::new(0.0, 0.0, 0.0, 0.6)),
    );
    let line = Rect::from_xywh(pic.left, pic.top + 0.5 * h, w, h * 0.012);
    canvas.draw_rect(line, &fill(Color4f::new(1.0, 1.0, 1.0, 0.7)));
}

// --- The scenes ------------------------------------------------------------------------------

/// `Move(dir)`, a press on the stick.
fn go(dir: MenuDir) -> MenuEvent {
    MenuEvent::Move(dir)
}

/// One still: `case` opened, `presses` made, the focus checked against `want`, settled, saved.
fn still(
    rig: &Rig,
    name: &str,
    case: impl FnOnce() -> Case,
    presses: &[MenuEvent],
    want: Option<MapAction>,
) {
    rig.scene(name, || {
        let mut m = case().open(rig);
        for &ev in presses {
            m.press(ev);
        }
        m.focus(want);
        m.save(name);
    });
}

impl Case {
    fn stacked(mut self) -> Case {
        self.world.sides.stack();
        self
    }

    fn playing(mut self, list: &[(usize, Plays)]) -> Case {
        let ids = self.world.ids.clone();
        self.plays = list.iter().map(|(i, p)| (ids[*i], p.clone())).collect();
        self
    }

    fn keyboard(mut self) -> Case {
        (self.who, self.keys) = (Who::Keyboard, true);
        self
    }
}

const LONG_GAME: &str = "Aurora Drift: The Long Way Home Edition";
const LONG_HOST: &str = "Battlestation in the Living Room";

/// Every state of the map over a console, one picture each.
fn maps(rig: &Rig) {
    use MenuDir::{Down, Left, Right};
    let p1 = Who::Pad(1);
    let (own, new) = (Some(MapAction::Cancel), Some(MapAction::Open(p1)));
    let to = |case: &Case, i: usize| Some(MapAction::Move(case.who, case.world.ids[i]));
    let long = || plays(LONG_HOST, Some(LONG_GAME));

    still(rig, "sd-map-1-new", || Case::new(1, 1), &[], new);
    still(
        rig,
        "sd-map-1-own",
        || Case::new(1, 1),
        &[go(MenuDir::Up)],
        own,
    );
    for (tag, stacked) in [("2h", false), ("2v", true)] {
        let case = || match stacked {
            true => Case::new(2, 2).stacked(),
            false => Case::new(2, 2),
        };
        let (back, down) = match stacked {
            true => (MenuDir::Up, Down),
            false => (Left, Down),
        };
        let other = to(&case(), 1);
        still(rig, &format!("sd-map-{tag}-other"), case, &[], other);
        still(rig, &format!("sd-map-{tag}-own"), case, &[go(back)], own);
        still(rig, &format!("sd-map-{tag}-new"), case, &[go(down)], new);
    }
    still(rig, "sd-map-3-own", || Case::new(3, 3), &[], own);
    let four = || Case::new(4, 4);
    still(rig, "sd-map-4-own", four, &[], own);
    still(rig, "sd-map-4-b", four, &[go(Right)], to(&four(), 1));
    still(rig, "sd-map-4-c", four, &[go(Down)], to(&four(), 2));
    still(
        rig,
        "sd-map-4-d",
        four,
        &[go(Right), go(Down)],
        to(&four(), 3),
    );

    // What each cell says it shows.
    let says = || {
        let list = [(1, long()), (2, plays("Living Room", None))];
        Case::new(4, 4).playing(&list)
    };
    still(rig, "sd-map-says-4", says, &[], own);
    let own_plays = || {
        let list = [(0, plays("Living Room", Some("Ember Keep"))), (1, long())];
        let case = Case::new(2, 2).playing(&list);
        Case {
            stream: true,
            ..case
        }
    };
    let other = to(&own_plays(), 1);
    still(rig, "sd-map-says-2-own-plays", own_plays, &[], other);

    // Who stands on a cell.
    let one = || Case::new(2, 2);
    still(rig, "sd-map-people-one", one, &[go(Left)], own);
    let crowd = || {
        let mut case = Case::new(2, 7);
        let b = case.world.ids[1];
        for pad in 3..=7 {
            case.world.sides.place(pad, b);
        }
        case.world.sides.click(b);
        case.pads = case.world.pads(7);
        case
    };
    let other = to(&crowd(), 1);
    still(rig, "sd-map-people-many", crowd, &[], other);
    let visit = || {
        let mut case = Case::new(2, 3);
        let a = case.world.ids[0];
        case.world.sides.place(3, a);
        case.pads = case.world.pads(3);
        case
    };
    let other = to(&visit(), 1);
    still(rig, "sd-map-people-visit", visit, &[], other);

    // Armed: the first close press on a side that plays.
    let armed = |name: &str, case: fn() -> Case, presses: &[MenuEvent], says: &str| {
        rig.scene(name, || {
            let mut m = case().open(rig);
            for &ev in presses {
                m.press(ev);
            }
            m.press(MenuEvent::Tertiary);
            let words = m.words();
            assert!(words.iter().any(|r| r.text == says), "{says:?} is drawn");
            m.save(name);
        });
    };
    armed(
        "sd-map-armed",
        || {
            let mut case = Case::new(2, 2);
            let b = case.world.ids[1];
            case.world.sides.gone(2);
            case.pads = case.world.pads(2);
            case.plays = vec![(b, plays("Battlestation", Some("Aurora Drift")))];
            case
        },
        &[],
        &pf_l10n::console::console_map_end_armed("Aurora Drift"),
    );
    armed(
        "sd-map-armed-nogame",
        || {
            let mut case = Case::new(2, 2);
            let b = case.world.ids[1];
            case.world.sides.gone(2);
            case.pads = case.world.pads(2);
            case.plays = vec![(b, plays("Battlestation", None))];
            case
        },
        &[],
        pf_l10n::client::ring_press_again(),
    );
    armed(
        "sd-map-armed-own-stream",
        || {
            let list = [(0, plays("Living Room", Some("Ember Keep")))];
            let case = Case::new(2, 2).playing(&list);
            Case {
                stream: true,
                ..case
            }
        },
        &[go(Left)],
        &pf_l10n::console::console_map_end_armed("Ember Keep"),
    );

    // The row under the cells: absent at the limit, and the device that plays one stream.
    let full = || Case::of(world(2, 2), 2);
    still(rig, "sd-map-full", full, &[], to(&full(), 1));
    let tv = || Case::of(world(1, 1), 1);
    still(rig, "sd-map-onestream", tv, &[], own);

    // The keyboard opened it: its hints may draw as key caps.
    let keys = || Case::new(2, 2).keyboard();
    let kb = Some(MapAction::Move(Who::Keyboard, keys().world.ids[1]));
    still(rig, "sd-map-keyboard-2", keys, &[], kb);
    still(rig, "sd-map-keyboard-4", || four().keyboard(), &[], own);

    // A pointer over a cell, and over the row, that the focus is not on.
    let hovered = || Case::new(4, 4).playing(&[(1, plays("Battlestation", Some("Aurora Drift")))]);
    rig.scene("sd-map-hover-cell", || {
        let mut m = hovered().open(rig);
        m.hover("Aurora Drift");
        m.focus(to(&hovered(), 1));
        m.save("sd-map-hover-cell");
    });
    rig.scene("sd-map-hover-new", || {
        let mut m = Case::new(2, 2).open(rig);
        m.hover(pf_l10n::console::console_map_new_side());
        m.focus(new);
        m.save("sd-map-hover-new");
    });
}

/// The map opening, focus travelling to the next cell and down to "New side", and the compact map
/// rising, each as a run of frames, and again under Reduce Motion.
fn motion(rig: &Rig) {
    use MenuDir::{Down, Left, Right};
    for (tag, reduce) in [("", false), ("-rm", true)] {
        let case = || Case {
            reduce,
            ..Case::new(2, 2)
        };
        rig.scene(&format!("sd-map-open{tag}"), || {
            case().open(rig).run(&format!("sd-map-open{tag}"));
        });
        rig.scene(&format!("sd-map-move{tag}"), || {
            let mut m = case().open(rig);
            m.go(&[Left]);
            m.draw(SETTLE);
            m.go(&[Right]);
            m.run(&format!("sd-map-move{tag}"));
        });
        rig.scene(&format!("sd-map-down{tag}"), || {
            let mut m = case().open(rig);
            m.draw(SETTLE);
            m.go(&[Down]);
            m.run(&format!("sd-map-down{tag}"));
        });
        let name = format!("sd-compact-rise{tag}");
        rig.scene(&name, || {
            let w = world(2, 4);
            let mut pads = w.pads(2);
            pads.push(PadInfo {
                id: "9".into(),
                number: Some(3),
                side: None,
                ..w.pad(3)
            });
            let list = [(w.ids[0], plays("Battlestation", Some("Aurora Drift")))];
            let mut s = console();
            s.settings.reduce_motion = reduce;
            s.set_sides(&w.sides, w.ids[0], |side| plays_in(&list, side));
            let mut map = crate::Map::compact(&w.sides, 9, |side| plays_in(&list, side));
            let (width, height) = (rig.d.w as u32, rig.d.h as u32);
            let mut surface = rig.d.surface();
            frames(rig, &mut s, &mut surface, (&pads, false), CONSOLE_SETTLE);
            for step in 0..=RUN[RUN.len() - 1] {
                frames(rig, &mut s, &mut surface, (&pads, false), 1);
                let canvas = surface.canvas();
                s.draw_map(canvas, &mut map, width, height, &rig.fonts, &pads, STEP);
                if RUN.contains(&step) {
                    rig.d.save(&mut surface, &format!("{name}-{step:02}"));
                }
            }
        });
    }
}

/// The compact map a controller sees when it comes into use during a split: over `n` sides, its
/// focus on the first or the second, drawn after the console as the window's frame draws it.
fn compacts(rig: &Rig) {
    for n in [2, 3] {
        for (tag, second) in [("first", false), ("second", true)] {
            let name = format!("sd-compact-{n}-{tag}");
            rig.scene(&name, || {
                let w = world(n, 4);
                let mut pads = w.pads(n as u8);
                pads.push(PadInfo {
                    id: "9".into(),
                    number: Some(n as u8 + 1),
                    side: None,
                    ..w.pad(3)
                });
                let list = [
                    (w.ids[0], plays("Battlestation", Some("Aurora Drift"))),
                    (w.ids[1], plays("Living Room", None)),
                ];
                let mut s = console();
                s.set_sides(&w.sides, w.ids[0], |side| plays_in(&list, side));
                let mut map = crate::Map::compact(&w.sides, 9, |side| plays_in(&list, side));
                let order = w.layout();
                let rects: Vec<_> = w.sides.rects(1600, 900).collect();
                let (a, b) = (&rects[0].1, &rects[1].1);
                let dir = if b.x > a.x {
                    MenuDir::Right
                } else {
                    MenuDir::Down
                };
                if second {
                    map.menu(MenuEvent::Move(dir));
                }
                let on = if second { order[1] } else { order[0] };
                let want = Some(MapAction::Move(Who::Pad(9), on));
                assert_eq!(map.menu(MenuEvent::Confirm), want, "the focus");
                let (width, height) = (rig.d.w as u32, rig.d.h as u32);
                let mut surface = rig.d.surface();
                for _ in 0..SETTLE {
                    frames(rig, &mut s, &mut surface, (&pads, false), 1);
                    let canvas = surface.canvas();
                    s.draw_map(canvas, &mut map, width, height, &rig.fonts, &pads, STEP);
                }
                rig.d.save(&mut surface, &name);
            });
        }
    }
    // A controller with a long name joins as the third player: its title is never cut.
    rig.scene("sd-compact-long-name", || {
        let w = world(2, 4);
        let mut pads = w.pads(2);
        pads.push(PadInfo {
            name: "DualSense Wireless Controller".into(),
            id: "9".into(),
            number: Some(3),
            side: None,
            ..w.pad(1)
        });
        let list = [(w.ids[0], plays("Battlestation", Some("Aurora Drift")))];
        let mut s = console();
        s.set_sides(&w.sides, w.ids[0], |side| plays_in(&list, side));
        let mut map = crate::Map::compact(&w.sides, 9, |side| plays_in(&list, side));
        let (width, height) = (rig.d.w as u32, rig.d.h as u32);
        let mut surface = rig.d.surface();
        for _ in 0..SETTLE {
            frames(rig, &mut s, &mut surface, (&pads, false), 1);
            let canvas = surface.canvas();
            s.draw_map(canvas, &mut map, width, height, &rig.fonts, &pads, STEP);
        }
        rig.d.save(&mut surface, "sd-compact-long-name");
    });
}

/// A stand-in picture over the whole surface, then `over` on it.
fn over_stream(rig: &Rig, name: &str, over: impl FnOnce(&Canvas, &Frame, (u32, u32))) {
    rig.scene(name, || {
        let (w, h) = (rig.d.w as u32, rig.d.h as u32);
        let mut s = console();
        let mut surface = rig.d.surface();
        frames(rig, &mut s, &mut surface, (&[], false), 3);
        picture(surface.canvas(), Part { x: 0, y: 0, w, h }, 0);
        over(surface.canvas(), &s.ui, (w, h));
        rig.d.save(&mut surface, name);
    });
}

/// The players a side's roster shows `secs` after they came: their tags and how much of them.
fn roster_after(players: &[u8], secs: f64) -> (Vec<u8>, f32) {
    let t0 = std::time::Instant::now();
    let mut roster = crate::roster::Roster::default();
    roster.set(players, t0);
    let (tags, alpha, _) = roster.shown(t0 + std::time::Duration::from_secs_f64(secs));
    (tags.to_vec(), alpha)
}

/// What lies over a stream on one side: the players' tags, the loss of the last controller, a
/// console side nobody is on, the second stream the device cannot play, and the ring.
fn streams(rig: &Rig) {
    use crate::stream_chrome::{draw_hud, Hud};
    use punktfunk_core::hud::HudCorner;
    let hud = |tags: &'static [u8], alpha: f32, lost: bool, held: &'static [(u8, u32)]| Hud {
        stats: None,
        stats_corner: HudCorner::TopRight,
        stats_scale: 1.0,
        mic_notice: None,
        audio_mute: "",
        access: None,
        pill: None,
        held,
        tags,
        tags_alpha: alpha,
        pad: GamepadPref::Xbox360,
        lost,
    };
    // The chrome's scale is the display's, 1.0 at 100 %: not the console's rule on a height.
    let hud_on = |name: &str, players: &[u8], secs: f64| {
        let (tags, alpha) = roster_after(players, secs);
        over_stream(rig, name, |canvas, ui, size| {
            let h = Hud {
                tags: &tags,
                ..hud(&[], alpha, false, &[])
            };
            draw_hud(canvas, ui, &rig.fonts, &h, size, 1.0);
        });
    };
    hud_on("sd-stream-tags", &[1, 3], 1.0);
    hud_on("sd-stream-tags-fade", &[1, 3], 3.7);
    hud_on("sd-stream-tags-four", &[1, 2, 3, 4], 1.0);
    over_stream(rig, "sd-stream-lost", |canvas, ui, size| {
        let lost = hud(&[], 0.0, true, &[(1, 272)]);
        draw_hud(canvas, ui, &rig.fonts, &lost, size, 1.0);
    });

    rig.scene("sd-stream-nobody", || {
        let mut w = world(2, 4);
        w.sides.gone(2);
        let mut s = console();
        s.set_sides(&w.sides, w.ids[1], |_| None);
        let mut surface = rig.d.surface();
        frames(
            rig,
            &mut s,
            &mut surface,
            (&w.pads(1), false),
            CONSOLE_SETTLE,
        );
        rig.d.save(&mut surface, "sd-stream-nobody");
    });

    rig.scene("sd-stream-second", || {
        use pf_client_core::connect::ConnectOutcome;
        let w = world(2, 4);
        let list = [(w.ids[0], plays("Battlestation", Some("Aurora Drift")))];
        let mut s = console();
        s.set_sides(&w.sides, w.ids[1], |side| plays_in(&list, side));
        s.session_ended(ConnectOutcome::ConnectFailed("no decoder".into()));
        finish_motion(&mut s);
        let mut surface = rig.d.surface();
        frames(rig, &mut s, &mut surface, (&w.pads(2), false), SETTLE);
        rig.d.save(&mut surface, "sd-stream-second");
    });

    for (name, sheet) in [("sd-stream-ring", false), ("sd-stream-ring-sheet", true)] {
        over_stream(rig, name, |canvas, ui, (w, h)| {
            let ring = ring_open(rig, ui, (w, h), (0.5, 0.45), sheet);
            canvas.draw_image(ring, (0, 0), None);
        });
    }

    rig.scene("sd-stream-map", || {
        let case = Case::new(2, 2).playing(&[(0, plays("Living Room", Some("Ember Keep")))]);
        let mut m = Case {
            stream: true,
            ..case
        }
        .open(rig);
        m.save("sd-stream-map");
    });
}

/// A ring opened at `at` (shares of the part), settled, over a clear canvas: its picture.
pub(super) fn ring_open(
    rig: &Rig,
    ui: &Frame,
    (w, h): (u32, u32),
    at: (f32, f32),
    sheet: bool,
) -> skia_safe::Image {
    use crate::ring::Ring;
    use pf_client_core::ring::{RingFacts, RingInput};
    let facts = RingFacts {
        mode: (1920, 1080, 60),
        native_mode: (1920, 1080, 60),
        mic_available: true,
        ..RingFacts::default()
    };
    let mut ring = Ring::new();
    ring.set_facts(&facts);
    ring.offer_split(true);
    ring.input(RingInput::Toggle {
        x: at.0 * w as f32,
        y: at.1 * h as f32,
    });
    if sheet {
        ring.menu(MenuEvent::Confirm);
    }
    let mut surface = skia_safe::surfaces::raster_n32_premul((w as i32, h as i32)).unwrap();
    for _ in 0..90 {
        surface.canvas().clear(skia_safe::Color::TRANSPARENT);
        ring.render(surface.canvas(), ui, w, h, 1.0, &rig.fonts, 1.0 / 60.0);
    }
    surface.image_snapshot()
}

/// The split screen as one console and one stream draw it at the dump's size. `PF_DUMP_SIZE` is
/// the part; the Deck whole, its sides and the smallest sides are the sizes it is judged at.
#[test]
#[ignore]
fn dump_sides_map() {
    let rig = Rig::new(Dump::from_env((1280, 800)));
    for group in GROUPS {
        group(&rig);
    }
}

/// The dump's scenes, a group at a time, in the order it draws them.
pub(super) const GROUPS: [fn(&Rig); 4] = [maps, motion, compacts, streams];

/// The surface's pixels.
fn pixels(rig: &Rig, surface: &mut Surface) -> Vec<u8> {
    let (w, h) = (rig.d.w, rig.d.h);
    let info = skia_safe::ImageInfo::new_n32_premul((w, h), None);
    let mut px = vec![0u8; (w * h * 4) as usize];
    assert!(surface.read_pixels(&info, &mut px, (w * 4) as usize, (0, 0)));
    px
}

/// The map stands in full in its first frame, over a console and over a stream, with and without
/// Reduce Motion: it draws there what it draws settled.
#[test]
fn the_map_opens_settled() {
    crate::textprobe::set_bare(true);
    let sizes = [((1280, 800), None), ((640, 400), Some(0.9))];
    let ways = [(false, false), (false, true), (true, false), (true, true)];
    for ((size, scale), (stream, reduce)) in sizes.into_iter().flat_map(|s| ways.map(|w| (s, w))) {
        let rig = Rig::new(Dump::probe(size, scale));
        let mut m = Case {
            stream,
            reduce,
            ..Case::new(2, 2)
        }
        .open(&rig);
        // Without the backdrop nothing paints the ground: clear it, or the scrim stacks up.
        // The sheet's card is the largest rounded shape of the frame.
        let frame = |m: &mut Open, n: usize| {
            m.draw(n - 1);
            m.surface.canvas().clear(skia_safe::Color::TRANSPARENT);
            crate::theme::shapes::begin();
            m.draw(1);
            let area = |s: &crate::theme::shapes::Shape| s.rect.width() * s.rect.height();
            let card = (crate::theme::shapes::end().into_iter())
                .max_by(|a, b| area(a).total_cmp(&area(b)))
                .expect("the map draws its card");
            // A px in from the edge, which blends with what lies under it.
            let (rect, corner) = (card.rect.with_inset((1.0, 1.0)), card.corner - 1.0);
            let card = skia_safe::RRect::new_rect_xy(rect, corner, corner);
            (pixels(&rig, &mut m.surface), card)
        };
        let (first, card) = frame(&mut m, 1);
        let (settled, _) = frame(&mut m, SETTLE);
        let w = size.0 as usize;
        let inside =
            |i: &usize| card.contains(Rect::from_xywh((i % w) as f32, (i / w) as f32, 1.0, 1.0));
        // The console under it still moves. A stream's picture does not, so there the scrim counts.
        let moved = (first.chunks(4).zip(settled.chunks(4)).enumerate())
            .filter(|(i, (a, b))| a != b && (stream || inside(i)))
            .count();
        assert_eq!(
            moved, 0,
            "{size:?}, stream {stream}, reduce {reduce}: px that the first frame draws otherwise"
        );
    }
    crate::textprobe::set_bare(false);
}

/// The compact map's rise, each word's top per frame from the frame it is asked for.
fn rise(rig: &Rig, reduce: bool) -> Vec<Vec<(String, i32)>> {
    let w = world(2, 4);
    let mut pads = w.pads(2);
    pads.push(PadInfo {
        id: "9".into(),
        number: Some(3),
        side: None,
        ..w.pad(3)
    });
    let list = [(w.ids[0], plays("Battlestation", Some("Aurora Drift")))];
    let mut s = console();
    s.settings.reduce_motion = reduce;
    s.set_sides(&w.sides, w.ids[0], |side| plays_in(&list, side));
    let mut map = crate::Map::compact(&w.sides, 9, |side| plays_in(&list, side));
    let (width, height) = (rig.d.w as u32, rig.d.h as u32);
    let mut surface = rig.d.surface();
    frames(rig, &mut s, &mut surface, (&pads, false), CONSOLE_SETTLE);
    let mut tops = Vec::new();
    for _ in 0..SETTLE {
        frames(rig, &mut s, &mut surface, (&pads, false), 1);
        crate::textprobe::begin();
        s.draw_map(
            surface.canvas(),
            &mut map,
            width,
            height,
            &rig.fonts,
            &pads,
            STEP,
        );
        let runs = crate::textprobe::end();
        // A word is told where it is laid out: the card has the rise.
        let card = map.card().top;
        tops.push(
            runs.into_iter()
                .map(|r| (r.text, (r.y0 + card).round() as i32))
                .collect(),
        );
    }
    tops
}

/// The compact map rises into place without a frame that steps back, and under Reduce Motion
/// stands in place from its first frame.
#[test]
fn the_compact_map_rises_one_way() {
    crate::textprobe::set_bare(true);
    let rig = Rig::new(Dump::probe((1280, 800), None));
    let tops = rise(&rig, false);
    let last = tops.last().expect("frames");
    assert!(!last.is_empty(), "the compact map draws words");
    assert_ne!(tops[0], *last, "the map rises");
    for (i, pair) in tops.windows(2).enumerate() {
        assert_eq!(pair[1].len(), last.len(), "frame {}: the same words", i + 1);
        for (((text, a), (_, b)), (_, end)) in pair[0].iter().zip(&pair[1]).zip(last) {
            let step = b - a;
            let toward = step == 0 || (end - a).signum() == step.signum();
            assert!(
                toward,
                "frame {i}: {text:?} from {a} to {b}, away from {end}"
            );
        }
    }
    let reduced = rise(&rig, true);
    assert!(
        reduced.iter().all(|f| f == &reduced[0]),
        "under Reduce Motion it stands still"
    );
    crate::textprobe::set_bare(false);
}
