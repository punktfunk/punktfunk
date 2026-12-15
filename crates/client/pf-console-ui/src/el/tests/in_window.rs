//! Every screen built as an element tree keeps its focused element in the window. A pad walks
//! focus over each one at four of the sizes the console is judged at, and once a move has
//! settled, the focus plate, which rests on the focused element, lies inside the window.
//! [`FAILING`] counts the places that rest outside today. A count that changes either way
//! fails the check, so the list only shrinks.

use crate::console::Viewport;
use crate::library::{LibraryGame, LibraryShared};
use crate::model::{ConsoleBus, ConsoleShared, HostRow};
use crate::screens::home::HomeScreen;
use crate::screens::library::LibraryScreen;
use crate::screens::palette::PaletteScreen;
use crate::screens::players::PlayersScreen;
use crate::screens::profiles::{ProfileBook, ProfilesScreen};
use crate::screens::{ConnectIntent, ProfileAsk, Screen};
use crate::shell::{ConsoleOptions, Shell};
use crate::store::SnapshotStore;
use pf_client_core::menu_nav::{MenuDir, MenuEvent, MenuPulse, PadInfo};
use pf_client_core::profiles::ListedProfile;
use pf_client_core::trust::Settings;
use punktfunk_core::config::GamepadPref;
use skia_safe::Rect;
use std::sync::Arc;

/// Screens and sizes where focus rests outside the window today: on how many places, and why.
const FAILING: &[(&str, &str, usize, &str)] = &[
    ("Games, grid", "710x800", 2, BAR),
    ("Games, shelf", "710x800", 2, BAR),
    ("Games, grid", "780x1688 at k 2", 5, BAR),
    ("Games, shelf", "780x1688 at k 2", 5, BAR),
    (
        "Home",
        "780x1688 at k 2",
        1,
        "the Details button under a host ends a pixel past the right edge",
    ),
    (
        "Tab strip",
        "780x1688 at k 2",
        1,
        "the tabs are wider than the window, and the strip does not scroll",
    ),
];

const BAR: &str = "the bar's last pills sit past the right edge, and the bar does not scroll";

/// Layout at a fractional scale rounds an edge by up to half a pixel, so a plate flush with
/// the window may rest that far outside it.
const SLACK: f32 = 1.0;

/// A window in pixels and its pixels per dp; `None` leaves the scale to the shell.
struct Size(&'static str, u32, u32, Option<f64>);

const SIZES: [Size; 4] = [
    Size("1280x800", 1280, 800, None),
    Size("710x800", 710, 800, None),
    Size("960x540 at k 0.9", 960, 540, Some(0.9)),
    Size("780x1688 at k 2", 780, 1688, Some(2.0)),
];

/// What a walk starts from: the screen over Home, the settings, whether the host lists
/// games, and the pads plugged in.
struct Setup {
    top: Option<Screen>,
    settings: Settings,
    games: bool,
    pads: Vec<PadInfo>,
}

impl Setup {
    fn home() -> Setup {
        Setup {
            top: None,
            settings: Settings::default(),
            games: false,
            pads: Vec::new(),
        }
    }

    fn over_home(top: Screen) -> Setup {
        Setup {
            top: Some(top),
            ..Setup::home()
        }
    }
}

#[test]
fn home_keeps_focus_in_the_window() {
    check(
        "Home",
        |w| w.under_each(),
        || Setup {
            games: true,
            ..Setup::home()
        },
    );
}

#[test]
fn the_tab_strip_keeps_focus_in_the_window() {
    check(
        "Tab strip",
        |w| w.strip(),
        || Setup {
            games: true,
            ..Setup::home()
        },
    );
}

#[test]
fn the_games_grid_keeps_focus_in_the_window() {
    check("Games, grid", |w| w.lines(), || games_in("grid"));
}

#[test]
fn the_games_shelf_keeps_focus_in_the_window() {
    check("Games, shelf", |w| w.lines(), || games_in("shelf"));
}

fn games_in(view: &str) -> Setup {
    Setup {
        settings: Settings {
            library_view: view.into(),
            ..Settings::default()
        },
        games: true,
        ..Setup::over_home(Screen::Library(LibraryScreen::new(&hosts()[0])))
    }
}

#[test]
fn who_plays_keeps_focus_in_the_window() {
    check(
        "Who plays",
        |w| w.lines(),
        || {
            let h = &hosts()[0];
            let ask = ProfileAsk::of(h).expect("a paired host");
            let intent = ConnectIntent::to_host(h, None);
            let screen = ProfilesScreen::before(intent, ask, profiles(), None, None);
            Setup::over_home(Screen::Profiles(screen))
        },
    );
}

#[test]
fn host_and_profile_keeps_focus_in_the_window() {
    check(
        "Host and profile",
        |w| w.under_each(),
        || {
            let h = &hosts()[0];
            let book = ProfileBook::with(&h.fp_hex, profiles());
            Setup::over_home(Screen::Profiles(ProfilesScreen::games(h, &hosts(), &book)))
        },
    );
}

#[test]
fn background_keeps_focus_in_the_window() {
    check(
        "Background",
        |w| w.lines(),
        || Setup::over_home(Screen::Palette(PaletteScreen::new("violet"))),
    );
}

#[test]
fn controllers_keeps_focus_in_the_window() {
    check(
        "Controllers",
        |w| w.lines(),
        || Setup {
            pads: pads(),
            ..Setup::over_home(Screen::Players(PlayersScreen::new()))
        },
    );
}

/// Walks `name` at every size and compares where focus rests outside with [`FAILING`].
fn check(name: &str, walk: fn(&mut Walk), setup: impl Fn() -> Setup) {
    let fonts = crate::theme::build_fonts().unwrap();
    crate::textprobe::set_bare(true);
    let mut wrong = Vec::new();
    for size in &SIZES {
        let mut w = Walk::new(setup(), size, &fonts);
        walk(&mut w);
        assert!(
            w.seen.len() > 1,
            "{name} at {}: the walk met {:?}",
            size.0,
            w.seen
        );
        let listed = FAILING.iter().find(|f| f.0 == name && f.1 == size.0);
        let listed = listed.map_or(0, |f| f.2);
        if w.out.len() != listed {
            let (n, out) = (w.out.len(), w.out.join("\n  "));
            let size = size.0;
            wrong.push(format!(
                "{name} at {size}: {n} outside, {listed} listed\n  {out}"
            ));
        }
    }
    crate::textprobe::set_bare(false);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// One shell walked by the pad at one size.
struct Walk<'a> {
    s: Shell,
    size: &'a Size,
    pads: Vec<PadInfo>,
    fonts: &'a crate::theme::Fonts,
    surface: skia_safe::Surface,
    moves: usize,
    /// Where focus rests now, counted in `seen`.
    at: usize,
    /// The plate on it.
    plate: Rect,
    /// What focus has rested on, as a screen reader names it.
    seen: Vec<String>,
    /// Each place focus rested outside the window, and where.
    out: Vec<String>,
}

impl<'a> Walk<'a> {
    /// Half a second a frame: every spring and fade the console runs ends within a few.
    fn new(setup: Setup, size: &'a Size, fonts: &'a crate::theme::Fonts) -> Walk<'a> {
        let library = LibraryShared::default();
        crate::screens::settings::tests::fake_home();
        let console = ConsoleShared::default();
        console.set_hosts(hosts());
        let mut opts = ConsoleOptions::desktop("deck".into(), false);
        opts.store = Some(Arc::new(SnapshotStore::new(setup.settings, Vec::new())));
        opts.profiles = false;
        let stack = [Some(Screen::Home(HomeScreen::new())), setup.top];
        let stack = stack.into_iter().flatten().collect();
        let s = Shell::new(console, library.clone(), ConsoleBus::default(), opts, stack).unwrap();
        let surface = skia_safe::surfaces::raster_n32_premul((size.1 as i32, size.2 as i32));
        let mut w = Walk {
            s,
            size,
            pads: setup.pads,
            fonts,
            surface: surface.expect("a raster surface"),
            moves: 0,
            at: 0,
            plate: Rect::default(),
            seen: Vec::new(),
            out: Vec::new(),
        };
        w.s.fake_clock = Some((100.0, 0.5));
        // The first frame asks the host for its games; the answer comes as a host's would.
        w.frame();
        if setup.games {
            library.set_games(&library.req(), games());
        }
        w.rest();
        w
    }

    fn frame(&mut self) -> Vec<Rect> {
        let Size(_, w, h, scale) = *self.size;
        let viewport = Viewport {
            scale,
            ..Viewport::plain(w, h)
        };
        let canvas = self.surface.canvas();
        (self.s).render_in(canvas, &viewport, self.fonts, None, None, &self.pads);
        self.s.ui.el.drawn.borrow().clone()
    }

    /// Frames until the plates hold still, then each must lie in the window.
    fn rest(&mut self) {
        let mut last = self.frame();
        for _ in 0..40 {
            let plates = self.frame();
            if plates != last {
                last = plates;
                continue;
            }
            let said = self.s.focus_announcement().unwrap_or_default();
            let (w, h) = (self.size.1 as f32, self.size.2 as f32);
            let out = |r: &&Rect| {
                r.left < -SLACK || r.top < -SLACK || r.right > w + SLACK || r.bottom > h + SLACK
            };
            let known = self
                .out
                .iter()
                .any(|o| o.starts_with(&format!("{said:?} ")));
            if let Some(r) = plates.iter().find(out).filter(|_| !known) {
                let at = (r.left, r.top, r.right, r.bottom);
                self.out
                    .push(format!("{said:?} rests at {at:?} px in {w} x {h}"));
            }
            self.plate = plates.first().copied().unwrap_or_default();
            self.at = match self.seen.iter().position(|s| *s == said) {
                Some(i) => i,
                None => {
                    self.seen.push(said);
                    self.seen.len() - 1
                }
            };
            return;
        }
        panic!("the plates never hold still at {}", self.size.0);
    }

    /// One press; true when focus moved, and then it has come to rest.
    fn step(&mut self, dir: MenuDir) -> bool {
        self.moves += 1;
        assert!(self.moves < 800, "the walk does not end at {}", self.size.0);
        let pulse = self.s.handle_menu(MenuEvent::Move(dir));
        let moved = matches!(pulse, Some(MenuPulse::Move));
        if moved {
            self.rest();
        }
        moved
    }

    /// Each line from the top down, end to end.
    fn lines(&mut self) {
        self.top();
        self.line();
        self.below();
    }

    /// Each target of the top line in turn, and every line under it: for a screen whose top
    /// line picks what shows below. Focus starts on that line's first target, and Up from
    /// below lands on the top line, if not always on the target it left.
    fn under_each(&mut self) {
        self.top();
        let row = self.plate;
        let mut done = Vec::new();
        loop {
            if !done.contains(&self.at) {
                done.push(self.at);
                self.below();
                while !same_row(self.plate, row) {
                    assert!(self.step(MenuDir::Up), "Up never returns to the top line");
                }
            } else if !self.side(MenuDir::Right) {
                return;
            }
        }
    }

    /// Up to the screen's top line. The tab strip above a root is not the screen's.
    fn top(&mut self) {
        while self.step(MenuDir::Up) {
            if self.s.at_root() {
                assert!(self.step(MenuDir::Down), "Down never leaves the tab strip");
                return;
            }
        }
    }

    /// The line focus is on, start to end.
    fn line(&mut self) {
        while self.side(MenuDir::Left) {}
        while self.side(MenuDir::Right) {}
    }

    /// The line under focus, then each line below it that holds something new.
    fn below(&mut self) {
        if !self.step(MenuDir::Down) {
            return;
        }
        self.line();
        let mut seen = self.seen.len();
        while self.step(MenuDir::Down) && self.seen.len() > seen {
            self.line();
            seen = self.seen.len();
        }
    }

    /// A press along a line. One that leaves the line's row counts as refused, and focus
    /// heads back up or down to the row.
    fn side(&mut self, dir: MenuDir) -> bool {
        let was = self.plate;
        if !self.step(dir) {
            return false;
        }
        if same_row(self.plate, was) {
            return true;
        }
        let up = self.plate.center_y() > was.center_y();
        self.step(if up { MenuDir::Up } else { MenuDir::Down });
        false
    }

    /// Up from the root onto the tab strip, then along it end to end.
    fn strip(&mut self) {
        while !self.s.at_root() {
            assert!(self.step(MenuDir::Up), "Up never reaches the tab strip");
        }
        self.line();
    }
}

/// Whether `a` sits in the row of `b`: its middle within half of `b`'s height.
fn same_row(a: Rect, b: Rect) -> bool {
    (a.center_y() - b.center_y()).abs() <= b.height() / 2.0
}

fn hosts() -> Vec<HostRow> {
    let host = |key: &str, name: &str, paired, online| HostRow {
        fp_hex: key.into(),
        addr: "10.0.0.20".into(),
        paired,
        online,
        ..HostRow::fixture(key, name)
    };
    vec![
        host("aa11", "Living Room PC", true, true),
        HostRow {
            can_wake: true,
            ..host("bb22", "Office Tower", true, false)
        },
        HostRow {
            saved: false,
            ..host("10.0.0.30:9777", "steambox", false, true)
        },
    ]
}

/// A launcher and six titles, each played a day apart: the band of recent play is wider than
/// a narrow window.
fn games() -> Vec<LibraryGame> {
    let titles = [
        "Steam",
        "Hades II",
        "Elden Ring",
        "Hollow Knight",
        "Celeste",
        "Tunic",
        "Portal 2",
    ];
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let played = |ago: u64| {
        Some(pf_client_core::library::GameStats {
            last_played_unix_ms: now - ago,
            ..Default::default()
        })
    };
    (titles.iter().enumerate())
        .map(|(i, t)| LibraryGame {
            id: format!("steam:{i}"),
            title: (*t).to_string(),
            store: "steam".into(),
            launcher: i == 0,
            stats: (i > 0).then(|| played(i as u64 * 86_400_000)).flatten(),
            ..Default::default()
        })
        .collect()
}

fn profiles() -> Vec<ListedProfile> {
    let names = ["Ben", "Mia Rossi", "Kid", "Guest", "Ana"];
    (names.iter().enumerate())
        .map(|(i, name)| ListedProfile {
            id: format!("p{i}"),
            display_name: (*name).into(),
            ..Default::default()
        })
        .collect()
}

fn pads() -> Vec<PadInfo> {
    let pad = |name: &str, id: &str, pref| PadInfo {
        name: name.into(),
        key: format!("{id}:{name}"),
        pref,
        steam_virtual: false,
        battery: None,
        detail: format!("{id} · gamepad · dpad"),
        forwarded: true,
        rumble: true,
        audio: false,
    };
    vec![
        pad(
            "Xbox Wireless Controller",
            "045e:0b13",
            GamepadPref::Xbox360,
        ),
        pad(
            "DualSense Wireless Controller",
            "054c:0ce6",
            GamepadPref::DualSense,
        ),
    ]
}
