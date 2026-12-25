//! Ignored eyeball dump of the controllers feature on the desktop's rules: the board, a
//! controller's menu, Change order, Add a controller, "Not showing?", the notices, a split
//! window's board, the host card and "Who plays" beside it, and the ring's Split screen row,
//! each in the states its code has, beside the tabs they stand next to.
//!
//! `PF_CONSOLE_DUMP=<dir> cargo test -p pf-console-ui --lib -- --ignored dump_sides_board`.
//! Size and scale follow [`Dump::from_env`] (1280x800 when unset); `PF_DUMP_LANG` and
//! `PF_DUMP_GROUND` as in [`crate::dump`]. A frame that cannot be drawn at the size prints
//! `dump: <scene> at <size>: <reason>` and the dump goes on. `PF_DUMP_ONLY=<text>` runs the
//! scenes whose name holds the text.

use super::board::{handled, trio};
use super::profile_gate::on_seats;
use super::shots::{answered, focus_row, focus_tile};
use super::{fake_home, finish_motion, test_options, Shell};
use crate::dump::Dump;
use crate::model::{
    BluetoothView, BtAdapter, BtStep, ConsoleBus, ConsoleShared, FoundPad, HostRow, OtherDevice,
};
use crate::screens::change_order::ChangeOrderScreen;
use crate::screens::home::HomeScreen;
use crate::screens::map::Plays;
use crate::screens::profiles::ProfilesScreen;
use crate::screens::settings::rows::{RowId, Section};
use crate::screens::{Pairs, Screen};
use crate::shell::{ConsoleOptions, Motion, Tab};
use crate::theme::Fonts;
use pf_client_core::menu_nav::{MenuDir, MenuEvent, PadBattery, PadInfo};
use pf_client_core::sides::{SideId, Sides, Who};
use pf_client_core::trust::Settings;
use punktfunk_core::config::GamepadPref;
use skia_safe::Surface;

/// The step every frame advances the clock by.
const STEP: f64 = 1.0 / 60.0;

/// The shell tests' three hosts under the dump's names: online and paired, asleep and paired,
/// and found but not saved.
fn hosts() -> Vec<HostRow> {
    let mut rows = super::hosts();
    for (row, name) in rows
        .iter_mut()
        .zip(["Battlestation", "Living Room", "Workshop"])
    {
        row.name = name.into();
    }
    rows
}

/// What one frame of the dump needs: the size and scale it draws at, and the fonts.
pub(super) struct Rig {
    d: Dump,
    fonts: Fonts,
    /// Frames rendered so far, for the dump's closing line.
    renders: std::cell::Cell<usize>,
}

/// A shell over the dump's hosts, with the shared library answered and the model the frames read.
type Made = (Shell, ConsoleShared, crate::library::LibraryShared);

/// A Controllers tab, settled, and the surface it was drawn on.
struct Board {
    s: Shell,
    console: ConsoleShared,
    surface: Surface,
}

impl Rig {
    pub(super) fn new(d: Dump) -> Rig {
        Rig {
            d,
            fonts: crate::theme::build_fonts().unwrap(),
            renders: std::cell::Cell::new(0),
        }
    }

    /// Runs one scene; a panic in it is a line of the dump, never the end of the dump.
    /// `PF_DUMP_ONLY=<text>` runs the scenes whose name holds the text.
    fn scene(&self, name: &str, f: impl FnOnce()) {
        if (std::env::var("PF_DUMP_ONLY")).is_ok_and(|only| !name.contains(&only)) {
            return;
        }
        let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        if let Err(payload) = ran {
            let owned = payload.downcast_ref::<String>().cloned();
            let said = owned.or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_string()));
            let (w, h) = (self.d.w, self.d.h);
            let why = said.unwrap_or_else(|| "panicked".into()).replace('\n', " ");
            crate::dump::say(format!("dump: {name} at {w}x{h}: {why}"));
        }
    }

    /// The options of a shell the dump draws: the pale ground when it asks, and `tweak`'s
    /// settings.
    fn options(&self, tweak: impl FnOnce(&mut Settings)) -> ConsoleOptions {
        let mut settings = Settings::default();
        self.d.ground(&mut settings);
        tweak(&mut settings);
        let mut opts = test_options();
        let store = crate::store::SnapshotStore::new(settings, Vec::new());
        opts.store = Some(std::sync::Arc::new(store));
        opts
    }

    /// A shell over `stack` and the dump's hosts, the clock fake.
    fn shell(&self, stack: Vec<Screen>) -> Made {
        self.made(stack, |_| {}, |_| {})
    }

    fn made(
        &self,
        stack: Vec<Screen>,
        tweak: impl FnOnce(&mut Settings),
        opts: impl FnOnce(&mut ConsoleOptions),
    ) -> Made {
        fake_home();
        let console = ConsoleShared::default();
        console.set_hosts(hosts());
        let library = crate::library::LibraryShared::default();
        let mut options = self.options(tweak);
        opts(&mut options);
        let bus = ConsoleBus::default();
        let mut s = Shell::new(console.clone(), library.clone(), bus, options, stack).unwrap();
        s.fake_clock = Some((100.0, STEP));
        answered(&mut s, &library);
        (s, console, library)
    }

    /// `n` frames over `pads`; the chip names the first controller.
    fn draw(&self, s: &mut Shell, surface: &mut Surface, pads: &[PadInfo], n: usize) {
        let first = pads.first();
        let (name, pref) = first.map_or((None, None), |p| (Some(p.name.as_str()), Some(p.pref)));
        self.renders.set(self.renders.get() + n);
        // The backdrop's CPU shader is most of a frame; only the last frames show it, and none
        // on a thread that skips it.
        let bare = crate::textprobe::bare();
        for i in 0..n {
            crate::textprobe::set_bare(bare || i + 2 < n);
            let viewport = self.d.viewport();
            s.render_in(surface.canvas(), &viewport, &self.fonts, name, pref, pads);
        }
        crate::textprobe::set_bare(bare);
    }

    /// Frames until no transition runs, then the springs' settling frames.
    fn settle(&self, s: &mut Shell, surface: &mut Surface, pads: &[PadInfo]) {
        for _ in 0..200 {
            if matches!(s.motion, Motion::None) {
                break;
            }
            self.draw(s, surface, pads, 1);
        }
        self.draw(s, surface, pads, 45);
    }

    /// `n` frames over `pads` on a new surface, saved as `name`.
    fn shot(&self, name: &str, s: &mut Shell, pads: &[PadInfo], n: usize) {
        let mut surface = self.d.surface();
        self.draw(s, &mut surface, pads, n);
        self.d.save(&mut surface, name);
    }

    /// The Controllers tab over `pads`, as the Hosts tab hands over to it. `prep` sets the
    /// device and the model before the first frame.
    fn board(&self, pads: &[PadInfo], prep: impl FnOnce(&mut Shell, &ConsoleShared)) -> Board {
        let (mut s, console, _library) = self.shell(vec![Screen::Home(HomeScreen::new())]);
        prep(&mut s, &console);
        let mut surface = self.d.surface();
        self.draw(&mut s, &mut surface, pads, 8);
        // A low battery raises its own notice; the board is the frame.
        s.toast = None;
        assert!(s.switch_tab(Tab::Players));
        self.settle(&mut s, &mut surface, pads);
        Board {
            s,
            console,
            surface,
        }
    }

    /// Presses `ev` `n` times, then settles.
    fn press(&self, b: &mut Board, pads: &[PadInfo], ev: MenuEvent, n: usize) {
        for _ in 0..n {
            b.s.handle_menu(ev);
            self.draw(&mut b.s, &mut b.surface, pads, 3);
        }
        self.settle(&mut b.s, &mut b.surface, pads);
    }

    /// What is on the surface now, saved as `name`.
    fn keep(&self, b: &mut Board, name: &str) {
        self.d.save(&mut b.surface, name);
    }

    /// A screen over the board by the way a person gets there: OK on the focused card, the
    /// transition seated, the springs settled.
    fn open(&self, b: &mut Board, pads: &[PadInfo]) {
        b.s.handle_menu(MenuEvent::Confirm);
        finish_motion(&mut b.s);
        self.settle(&mut b.s, &mut b.surface, pads);
    }
}

fn right() -> MenuEvent {
    MenuEvent::Move(MenuDir::Right)
}

fn down() -> MenuEvent {
    MenuEvent::Move(MenuDir::Down)
}

/// Controllers as a couch holds them: the trio, then three more, numbered 4 to 6.
fn couch() -> Vec<PadInfo> {
    let base = trio()[1].clone();
    let more = [
        (
            "4",
            "Xbox Elite Controller",
            "045e:0b00",
            GamepadPref::XboxElite,
        ),
        (
            "5",
            "8BitDo Ultimate",
            "2dc8:3106",
            GamepadPref::EightBitDoUltimate2,
        ),
        ("6", "DualShock 4", "054c:09cc", GamepadPref::DualShock4),
    ];
    let mut pads: Vec<PadInfo> = trio().to_vec();
    for (i, (id, name, ids, pref)) in more.into_iter().enumerate() {
        pads.push(PadInfo {
            id: id.into(),
            name: name.into(),
            key: format!("{ids}:{name}"),
            pref,
            number: Some(4 + i as u8),
            ..base.clone()
        });
    }
    pads
}

/// The keyboard and the mouse the host sees, folded into one card on the board.
fn others() -> Vec<OtherDevice> {
    ["keyboard", "mouse"]
        .map(|kind| OtherDevice {
            name: format!("Desk {kind}"),
            kind: kind.into(),
            detail: String::new(),
        })
        .to_vec()
}

/// What a side streams.
fn plays(host: &str, game: Option<&str>, profile: Option<&str>) -> Plays {
    Plays {
        host: host.into(),
        game: game.map(str::to_string),
        profile: profile.map(str::to_string),
        fp_hex: "aa11".into(),
        profile_id: profile.map(str::to_lowercase),
    }
}

/// Controllers 1 to 3 with the handles `Sides` knows them by, each of a kind of its own.
fn sided() -> Vec<PadInfo> {
    let kinds = [
        GamepadPref::DualSense,
        GamepadPref::SwitchPro,
        GamepadPref::XboxOne,
    ];
    (handled().into_iter().zip(kinds))
        .map(|(pad, pref)| PadInfo { pref, ..pad })
        .collect()
}

/// Four controllers numbered 1 to 4, their ids the handles `Sides` knows them by.
fn four() -> Vec<PadInfo> {
    let mut pads = sided();
    let fourth = PadInfo {
        id: "4".into(),
        name: "Xbox Elite Controller".into(),
        key: "045e:0b00:Xbox Elite Controller".into(),
        pref: GamepadPref::XboxElite,
        number: Some(4),
        ..pads[2].clone()
    };
    pads.push(fourth);
    pads
}

/// A window of `pads` controllers on one side, then one more side cut for each controller in
/// `opens`; the sides in the order they opened, the keyboard's first.
fn split(pads: u32, opens: &[u32]) -> (Sides, Vec<SideId>) {
    let mut sides = Sides::new(4);
    for pad in 1..=pads {
        sides.came_into_use(pad);
    }
    let mut ids = vec![sides.keyboard()];
    for pad in opens {
        ids.push(sides.open(Who::Pad(*pad)).expect("a side opens"));
    }
    (sides, ids)
}

/// One battery reading.
fn charge(percent: u8) -> Option<PadBattery> {
    Some(PadBattery {
        percent,
        charging: false,
    })
}

/// A list of controllers found in pairing mode.
fn found(n: usize) -> Vec<FoundPad> {
    let all = [
        (
            "bt-1",
            "DualShock 4 Wireless Controller",
            GamepadPref::DualShock4,
        ),
        ("bt-2", "8BitDo Ultimate", GamepadPref::EightBitDoUltimate2),
        ("bt-3", "Joy-Con Pair", GamepadPref::JoyConPair),
    ];
    (all.into_iter().take(n))
        .map(|(id, name, pref)| FoundPad {
            id: id.into(),
            name: name.into(),
            pref,
        })
        .collect()
}

/// The text a frame draws, one run each.
fn text_of(
    s: &mut Shell,
    rig: &Rig,
    surface: &mut Surface,
    pads: &[PadInfo],
) -> Vec<crate::textprobe::Run> {
    crate::textprobe::begin();
    rig.draw(s, surface, pads, 1);
    crate::textprobe::end()
}

/// The dump's scenes, a group at a time, in the order it draws them.
pub(super) const GROUPS: [fn(&Rig); 12] = [
    neighbours,
    board_states,
    board_focus,
    board_sides,
    menus,
    change_order,
    add_controller,
    help,
    toasts,
    host_cards,
    who_plays,
    ring,
];

/// Ignored eyeball dump of every controllers screen and state.
#[test]
#[ignore]
fn dump_sides_board() {
    let started = std::time::Instant::now();
    let rig = Rig::new(Dump::from_env((1280, 800)));
    for group in GROUPS {
        group(&rig);
    }
    let secs = started.elapsed().as_secs();
    println!("time: {} renders in {secs} s", rig.renders.get());
}

/// The tabs the Controllers tab stands beside, for comparison.
fn neighbours(rig: &Rig) {
    rig.scene("nb-hosts", || {
        let (mut s, _c, _l) = rig.shell(vec![Screen::Home(HomeScreen::new())]);
        rig.shot("nb-hosts", &mut s, &[], 60);
    });
    rig.scene("nb-host-menu", || {
        let (mut s, _c, _l) = rig.shell(vec![Screen::Home(HomeScreen::new())]);
        let mut surface = rig.d.surface();
        rig.settle(&mut s, &mut surface, &[]);
        s.handle_menu(MenuEvent::Secondary);
        finish_motion(&mut s);
        rig.settle(&mut s, &mut surface, &[]);
        rig.d.save(&mut surface, "nb-host-menu");
    });
    rig.scene("nb-games", || {
        let (mut s, _c, _library) = rig.shell(vec![Screen::Home(HomeScreen::new())]);
        let mut surface = rig.d.surface();
        rig.settle(&mut s, &mut surface, &[]);
        assert!(s.switch_tab(Tab::Games));
        rig.settle(&mut s, &mut surface, &[]);
        rig.d.save(&mut surface, "nb-games");
    });
    rig.scene("nb-settings", || {
        let (mut s, _c, _l) = rig.shell(vec![Screen::Home(HomeScreen::new())]);
        let mut surface = rig.d.surface();
        rig.settle(&mut s, &mut surface, &[]);
        assert!(s.switch_tab(Tab::Settings));
        rig.settle(&mut s, &mut surface, &[]);
        focus_row(&mut s, Section::General, RowId::Palette);
        rig.settle(&mut s, &mut surface, &[]);
        rig.d.save(&mut surface, "nb-settings");
    });
    // Quick actions opens the ring's editor; OK on a disc there opens the catalogue's sheet.
    rig.scene("nb-settings-picker", || {
        let (mut s, _c, _l) = rig.shell(vec![Screen::Home(HomeScreen::new())]);
        let mut surface = rig.d.surface();
        rig.settle(&mut s, &mut surface, &[]);
        assert!(s.switch_tab(Tab::Settings));
        rig.settle(&mut s, &mut surface, &[]);
        focus_row(&mut s, Section::Input, RowId::QuickActions);
        s.handle_menu(MenuEvent::Confirm);
        finish_motion(&mut s);
        rig.settle(&mut s, &mut surface, &[]);
        s.handle_menu(MenuEvent::Confirm);
        rig.settle(&mut s, &mut surface, &[]);
        rig.d.save(&mut surface, "nb-settings-picker");
    });
}

/// The board with one side: the four states it always had, then every other count and card.
fn board_states(rig: &Rig) {
    let mut three = trio();
    three[1].acting = true;
    three[2].battery = charge(15);
    let mut resting = trio();
    resting[1].acting = true;
    resting[2].number = None;
    let mut held = trio();
    held[2].acting = true;
    held[1].held = Some(272);
    // Steam numbers its own pads, so the rules give them none.
    let steam = ["4", "5"].map(|id| PadInfo {
        name: "Steam Virtual Gamepad".into(),
        key: "28de:11ff:Steam Virtual Gamepad".into(),
        id: id.into(),
        pref: GamepadPref::Xbox360,
        steam_virtual: true,
        forwarded: true,
        detail: "28de:11ff \u{b7} gamepad \u{b7} dpad".into(),
        ..Default::default()
    });
    // The chip: a controller's name and its charge for one, its tag for two or more, a mark on
    // the tag of a low one; none for nobody.
    let mut one = [trio()[0].clone()];
    one[0].battery = charge(80);
    let mut one_low = [trio()[0].clone()];
    one_low[0].battery = charge(12);
    let mut two = [trio()[0].clone(), trio()[1].clone()];
    two[0].battery = charge(55);
    two[1].acting = true;
    let mut full = couch();
    full[4].battery = charge(8);
    let boards: [(&str, Vec<PadInfo>, bool); 11] = [
        ("pn-board-three", three.to_vec(), false),
        ("pn-board-resting", resting.to_vec(), false),
        ("pn-board-held", held.to_vec(), false),
        ("pn-board-steam", steam.to_vec(), false),
        ("pn-board-one", one.to_vec(), false),
        ("pn-board-one-low", one_low.to_vec(), false),
        ("pn-board-two", two.to_vec(), false),
        ("pn-board-none", Vec::new(), false),
        ("pn-board-couch", couch(), true),
        ("pn-board-couch-low", full, true),
        ("pn-board-couch-bare", couch(), false),
    ];
    for (name, pads, folded) in boards {
        rig.scene(name, || {
            let mut b = rig.board(&pads, |_, console| {
                if folded {
                    console.set_other_devices(others());
                }
            });
            rig.keep(&mut b, name);
            // The first card is focused on a board that has just opened.
            if name == "pn-board-couch" {
                rig.keep(&mut b, "pn-board-focus-first");
            }
        });
    }
}

/// Focus on each kind of card, the pointer on one, and a card pressed.
fn board_focus(rig: &Rig) {
    let pads = couch();
    rig.scene("pn-board-focus-last-pad", || {
        let mut b = rig.board(&pads, |_, c| c.set_other_devices(others()));
        rig.press(&mut b, &pads, right(), pads.len() - 1);
        rig.keep(&mut b, "pn-board-focus-last-pad");
    });
    // After the last controller: Add a controller, then the folded devices.
    rig.scene("pn-board-focus-add", || {
        let mut b = rig.board(&pads, |_, c| c.set_other_devices(others()));
        rig.press(&mut b, &pads, right(), pads.len());
        rig.keep(&mut b, "pn-board-focus-add");
    });
    rig.scene("pn-board-focus-others", || {
        let mut b = rig.board(&pads, |_, c| c.set_other_devices(others()));
        rig.press(&mut b, &pads, right(), pads.len() + 1);
        rig.keep(&mut b, "pn-board-focus-others");
    });
    // "Not showing?" is the device's own card: Android's grants.
    let android = |s: &mut Shell, c: &ConsoleShared| {
        s.device.platform = crate::platform::Platform::Android;
        c.set_other_devices(others());
    };
    rig.scene("pn-board-focus-not-showing", || {
        let mut b = rig.board(&pads, android);
        rig.press(&mut b, &pads, right(), pads.len() + 2);
        rig.keep(&mut b, "pn-board-focus-not-showing");
    });
    rig.scene("pn-board-android-first", || {
        let mut b = rig.board(&pads[..2], android);
        rig.keep(&mut b, "pn-board-android-first");
    });
    // A controller the search found, its card offering to pair.
    rig.scene("pn-board-found", || {
        let here = |s: &mut Shell, _: &ConsoleShared| s.device.pairs = Pairs::Here;
        let one = &pads[..1];
        let mut b = rig.board(one, here);
        rig.press(&mut b, one, right(), 1);
        b.s.handle_menu(MenuEvent::Confirm);
        b.console.set_bluetooth(BluetoothView {
            adapter: BtAdapter::Searching,
            found: found(1),
            pair: None,
        });
        rig.settle(&mut b.s, &mut b.surface, one);
        rig.press(&mut b, one, MenuEvent::Move(MenuDir::Left), 1);
        rig.keep(&mut b, "pn-board-found");
    });
    // The pointer on a card the focus is not on: hover focuses it, so the frame shows where.
    rig.scene("pn-board-hover", || {
        let mut b = rig.board(&pads, |_, _| {});
        let runs = text_of(&mut b.s, rig, &mut b.surface, &pads);
        let name = runs
            .iter()
            .find(|r| r.text == pads[1].name)
            .expect("the second card's name");
        // The left of the name, which a window too small for the card still shows.
        let (x, y) = (
            f64::from(name.x0) + 10.0,
            f64::from(name.y0 + name.y1) / 2.0,
        );
        let hover = crate::pointer::Pointer {
            x,
            y: y - 100.0,
            kind: crate::pointer::PointerKind::Move,
        };
        assert!(b.s.pointer(hover), "the pointer lands on the card");
        rig.draw(&mut b.s, &mut b.surface, &pads, 30);
        rig.keep(&mut b, "pn-board-hover");
    });
    // OK held on the focused card: the plate dips; a hold would open the menu, so it stays short.
    rig.scene("pn-board-pressed", || {
        let mut b = rig.board(&pads, |_, _| {});
        b.s.ok(true);
        rig.draw(&mut b.s, &mut b.surface, &pads, 12);
        rig.keep(&mut b, "pn-board-pressed");
    });
}

/// The board grouped by side.
fn board_sides(rig: &Rig) {
    // Two sides: this one (the right) plays the console and holds controller 2; the left holds
    // 1 and 3 and plays a game.
    let pads = sided();
    let two = |this_is_right: bool, left_plays: bool, right_plays: bool| {
        move |s: &mut Shell, _: &ConsoleShared| {
            let (sides, ids) = split(3, &[2]);
            let (left, right) = (ids[0], ids[1]);
            let this = if this_is_right { right } else { left };
            s.set_sides(&sides, this, |side| {
                if side == left && left_plays {
                    Some(plays("Battlestation", Some("Aurora Drift"), Some("Anna")))
                } else if side == right && right_plays {
                    Some(plays("Living Room", None, Some("Ben")))
                } else {
                    None
                }
            });
        }
    };
    rig.scene("pn-sides-two", || {
        let mut b = rig.board(&pads, two(true, true, false));
        rig.keep(&mut b, "pn-sides-two");
    });
    rig.scene("pn-sides-two-both-play", || {
        let mut b = rig.board(&pads, two(true, true, true));
        rig.keep(&mut b, "pn-sides-two-both-play");
    });
    rig.scene("pn-sides-two-console-only", || {
        let mut b = rig.board(&pads, two(true, false, false));
        rig.keep(&mut b, "pn-sides-two-console-only");
    });
    rig.scene("pn-sides-two-no-game", || {
        // The left side plays a host with no game named and no profile.
        let mut b = rig.board(&pads, |s, _| {
            let (sides, ids) = split(3, &[2]);
            s.set_sides(&sides, ids[1], |side| {
                (side == ids[0]).then(|| plays("Battlestation", None, None))
            });
        });
        rig.keep(&mut b, "pn-sides-two-no-game");
    });
    rig.scene("pn-sides-two-second-group", || {
        let mut b = rig.board(&pads, two(true, true, false));
        rig.press(&mut b, &pads, right(), 1);
        rig.keep(&mut b, "pn-sides-two-second-group");
    });
    // A controller that came into use during the split has no side until it picks one.
    rig.scene("pn-sides-picking", || {
        let mut b = rig.board(&pads, |s, _| {
            let (mut sides, ids) = split(2, &[2]);
            sides.came_into_use(3);
            s.set_sides(&sides, ids[1], |side| {
                (side == ids[0]).then(|| plays("Battlestation", Some("Aurora Drift"), Some("Anna")))
            });
        });
        rig.keep(&mut b, "pn-sides-picking");
    });
    // The side nobody is on: no controller and not the keyboard, so its console says so.
    rig.scene("pn-sides-nobody", || {
        let (mut s, _c, library) = rig.shell(vec![Screen::Home(HomeScreen::new())]);
        let (mut sides, ids) = split(1, &[2]);
        sides.gone(2);
        s.set_sides(&sides, ids[1], |_| None);
        rig.shot("pn-sides-nobody", &mut s, &[], 60);
        has_titles(&library);
    });
    rig.scene("pn-sides-three", || {
        let mut b = rig.board(&pads, |s, _| {
            let (sides, ids) = split(3, &[2, 3]);
            s.set_sides(&sides, ids[1], |side| {
                (side == ids[0]).then(|| plays("Battlestation", Some("Aurora Drift"), Some("Anna")))
            });
        });
        rig.keep(&mut b, "pn-sides-three");
    });
    let quad = four();
    // Four sides, two of them playing; the last-group scene is the same board scrolled.
    let four_sides = |s: &mut Shell, _: &ConsoleShared| {
        let (sides, ids) = split(4, &[2, 3, 4]);
        s.set_sides(&sides, ids[3], |side| {
            if side == ids[0] {
                Some(plays("Battlestation", Some("Aurora Drift"), Some("Anna")))
            } else if side == ids[1] {
                Some(plays("Living Room", Some("Ember Keep"), Some("Ben")))
            } else {
                None
            }
        });
    };
    rig.scene("pn-sides-four", || {
        let mut b = rig.board(&quad, four_sides);
        rig.keep(&mut b, "pn-sides-four");
    });
    rig.scene("pn-sides-four-last-group", || {
        let mut b = rig.board(&quad, four_sides);
        rig.press(&mut b, &quad, right(), 3);
        rig.keep(&mut b, "pn-sides-four-last-group");
    });
}

/// A controller's menu.
fn menus(rig: &Rig) {
    let pads = trio();
    // The board's second card is the Xbox pad, on Bluetooth.
    let open = |prep: &dyn Fn(&mut Shell, &ConsoleShared)| {
        let mut b = rig.board(&pads, prep);
        rig.press(&mut b, &pads, right(), 1);
        rig.open(&mut b, &pads);
        b
    };
    rig.scene("pn-menu-open", || {
        let mut b = open(&|_, _| {});
        rig.keep(&mut b, "pn-menu-open");
    });
    // Its last row is Forget; OK once arms it.
    rig.scene("pn-menu-last-row", || {
        let mut b = open(&|_, _| {});
        rig.press(&mut b, &pads, down(), 8);
        rig.keep(&mut b, "pn-menu-last-row");
    });
    rig.scene("pn-menu-forget-armed", || {
        let mut b = open(&|_, _| {});
        rig.press(&mut b, &pads, down(), 8);
        b.s.handle_menu(MenuEvent::Confirm);
        rig.settle(&mut b.s, &mut b.surface, &pads);
        rig.keep(&mut b, "pn-menu-forget-armed");
    });
    // Another side plays: numbers hold still, so no Player and no Change order.
    rig.scene("pn-menu-game-runs", || {
        let mut b = open(&|s, _| {
            let (sides, ids) = split(3, &[2]);
            s.set_sides(&sides, ids[1], |side| {
                (side == ids[0]).then(|| plays("Battlestation", Some("Aurora Drift"), Some("Anna")))
            });
        });
        rig.keep(&mut b, "pn-menu-game-runs");
    });
    // Where the console pairs, a Bluetooth controller offers Turn off.
    rig.scene("pn-menu-turn-off", || {
        let mut b = open(&|s, _| s.device.pairs = Pairs::Here);
        rig.press(&mut b, &pads, down(), 4);
        rig.keep(&mut b, "pn-menu-turn-off");
    });
    // A resting controller's menu has no tag; a held one's tag is dimmed.
    let mut resting = trio();
    resting[1].number = None;
    rig.scene("pn-menu-resting", || {
        let mut b = rig.board(&resting, |_, _| {});
        rig.press(&mut b, &resting, right(), 1);
        rig.open(&mut b, &resting);
        rig.keep(&mut b, "pn-menu-resting");
    });
    let mut held = trio();
    held[1].held = Some(90);
    rig.scene("pn-menu-held", || {
        let mut b = rig.board(&held, |_, _| {});
        rig.press(&mut b, &held, right(), 1);
        rig.open(&mut b, &held);
        rig.keep(&mut b, "pn-menu-held");
    });
}

/// Change order, and the two menu frames the dump always had.
fn change_order(rig: &Rig) {
    use crate::screens::pad_menu::{PadMenuScreen, Row};
    // The menu with its rows named, as the first dump drew it.
    rig.scene("pn-menu-player", || {
        let pads = trio();
        let rows = vec![Row::Player, Row::Identify, Row::ChangeOrder, Row::Forget];
        let menu = Screen::PadMenu(crate::view::Hosted::of(PadMenuScreen::new(&pads[1], rows)));
        let (mut s, _c, _l) = rig.shell(vec![Screen::Home(HomeScreen::new()), menu]);
        rig.shot("pn-menu-player", &mut s, &pads, 60);
    });
    // Six players, the focused one in the middle: the row of tags at its widest.
    rig.scene("pn-menu-six", || {
        let more = [
            ("Xbox Elite Controller", GamepadPref::XboxElite),
            ("DUALSHOCK 4 Wireless Controller", GamepadPref::DualShock4),
            ("8BitDo Ultimate 2", GamepadPref::EightBitDoUltimate2),
        ];
        let mut pads = trio().to_vec();
        for (i, (name, pref)) in more.into_iter().enumerate() {
            pads.push(PadInfo {
                id: (i + 4).to_string(),
                name: name.into(),
                pref,
                number: Some(i as u8 + 4),
                ..pads[0].clone()
            });
        }
        let rows = vec![Row::Player, Row::Identify, Row::ChangeOrder, Row::Forget];
        let menu = Screen::PadMenu(crate::view::Hosted::of(PadMenuScreen::new(&pads[2], rows)));
        let (mut s, _c, _l) = rig.shell(vec![Screen::Home(HomeScreen::new()), menu]);
        rig.shot("pn-menu-six", &mut s, &pads, 60);
    });
    let waiting = |n: u8| {
        trio().map(|p| PadInfo {
            waits_on: Some(n),
            ..p
        })
    };
    let order = || Screen::ChangeOrder(crate::view::Hosted::of(ChangeOrderScreen));
    // Player 1 pressed; the worker waits on Player 2.
    rig.scene("pn-change-order", || {
        let pads = waiting(2);
        let (mut s, _c, _l) = rig.shell(vec![Screen::Home(HomeScreen::new()), order()]);
        rig.shot("pn-change-order", &mut s, &pads, 60);
    });
    rig.scene("pn-order-waits-1", || {
        let pads = waiting(1);
        let (mut s, _c, _l) = rig.shell(vec![Screen::Home(HomeScreen::new()), order()]);
        rig.shot("pn-order-waits-1", &mut s, &pads, 60);
    });
    rig.scene("pn-order-waits-3", || {
        let pads = waiting(3);
        let (mut s, _c, _l) = rig.shell(vec![Screen::Home(HomeScreen::new()), order()]);
        rig.shot("pn-order-waits-3", &mut s, &pads, 60);
    });
    // Everyone has pressed: the number it waits on is past the last controller.
    rig.scene("pn-order-all-in", || {
        let pads = waiting(4);
        let (mut s, _c, _l) = rig.shell(vec![Screen::Home(HomeScreen::new()), order()]);
        rig.shot("pn-order-all-in", &mut s, &pads, 60);
    });
    rig.scene("pn-order-keep-focused", || {
        let pads = waiting(2);
        let (mut s, _c, _l) = rig.shell(vec![Screen::Home(HomeScreen::new()), order()]);
        let mut surface = rig.d.surface();
        rig.draw(&mut s, &mut surface, &pads, 60);
        s.handle_menu(right());
        rig.draw(&mut s, &mut surface, &pads, 60);
        rig.d.save(&mut surface, "pn-order-keep-focused");
    });
    // Eight controllers, more than one row holds in a narrow side; the worker waits on 4.
    rig.scene("pn-order-eight", || {
        let more = [
            ("Xbox Elite Controller", GamepadPref::XboxElite),
            ("DUALSHOCK 4 Wireless Controller", GamepadPref::DualShock4),
            ("8BitDo Ultimate 2", GamepadPref::EightBitDoUltimate2),
            ("Steam Controller", GamepadPref::SteamController2),
            ("Switch 2 Pro Controller", GamepadPref::Switch2Pro),
        ];
        let mut pads = waiting(4).to_vec();
        for (i, (name, pref)) in more.into_iter().enumerate() {
            pads.push(PadInfo {
                id: (i + 4).to_string(),
                name: name.into(),
                pref,
                number: Some(i as u8 + 4),
                ..pads[0].clone()
            });
        }
        let (mut s, _c, _l) = rig.shell(vec![Screen::Home(HomeScreen::new()), order()]);
        rig.shot("pn-order-eight", &mut s, &pads, 60);
    });
    // With two sides on the window.
    let two_sides = |waits: u8, name: &'static str| {
        rig.scene(name, || {
            let pads = waiting(waits);
            let (mut s, _c, _l) = rig.shell(vec![Screen::Home(HomeScreen::new()), order()]);
            let (sides, ids) = split(3, &[2]);
            s.set_sides(&sides, ids[1], |side| {
                (side == ids[0]).then(|| plays("Battlestation", Some("Aurora Drift"), Some("Anna")))
            });
            rig.shot(name, &mut s, &pads, 60);
        });
    };
    two_sides(1, "pn-order-two-sides-waits-1");
    two_sides(3, "pn-order-two-sides-waits-3");
}

/// Add a controller, in every state its card and its found cards have.
fn add_controller(rig: &Rig) {
    let pads = trio();
    let one = &pads[..1];
    let here = |s: &mut Shell, _: &ConsoleShared| s.device.pairs = Pairs::Here;
    // The board's Add card, focused; open it when `open`, with what the adapter reports.
    let on_add = |name: &str,
                  prep: &dyn Fn(&mut Shell, &ConsoleShared),
                  open: bool,
                  view: Option<BluetoothView>,
                  back: usize| {
        rig.scene(name, || {
            let mut b = rig.board(one, prep);
            rig.press(&mut b, one, right(), 1);
            if open {
                b.s.handle_menu(MenuEvent::Confirm);
            }
            if let Some(view) = view {
                b.console.set_bluetooth(view);
            }
            rig.settle(&mut b.s, &mut b.surface, one);
            // Back along the found cards, to the one the frame is about.
            rig.press(&mut b, one, MenuEvent::Move(MenuDir::Left), back);
            rig.keep(&mut b, name);
        });
    };
    let view = |adapter, found, pair| BluetoothView {
        adapter,
        found,
        pair,
    };
    on_add("pn-add-closed", &here, false, None, 0);
    // Another side plays: a search can slow its game, and the card warns before OK.
    on_add(
        "pn-add-closed-warns",
        &|s, _| {
            s.device.pairs = Pairs::Here;
            let (sides, ids) = split(1, &[2]);
            s.set_sides(&sides, ids[1], |side| {
                (side == ids[0]).then(|| plays("Battlestation", Some("Aurora Drift"), Some("Anna")))
            });
        },
        false,
        None,
        0,
    );
    on_add("pn-add-closed-where-settings", &|_, _| {}, false, None, 0);
    on_add(
        "pn-add-closed-where-steam",
        &|s, _| s.device.pairs = Pairs::Steam,
        false,
        None,
        0,
    );
    on_add(
        "pn-add-searching",
        &here,
        true,
        Some(view(BtAdapter::Searching, Vec::new(), None)),
        0,
    );
    let searching = |n: usize, pair| Some(view(BtAdapter::Searching, found(n), pair));
    on_add("pn-add-found-one", &here, true, searching(1, None), 0);
    on_add("pn-add-found-several", &here, true, searching(3, None), 2);
    let pair = |step| Some(("bt-1".to_string(), step));
    on_add(
        "pn-add-pairing",
        &here,
        true,
        searching(3, pair(BtStep::Pairing)),
        3,
    );
    on_add(
        "pn-add-connecting",
        &here,
        true,
        searching(3, pair(BtStep::Connecting)),
        3,
    );
    on_add(
        "pn-add-paired",
        &here,
        true,
        searching(3, pair(BtStep::Done)),
        3,
    );
    on_add(
        "pn-add-failed",
        &here,
        true,
        searching(3, pair(BtStep::Failed)),
        3,
    );
    on_add(
        "pn-add-off",
        &here,
        true,
        Some(view(BtAdapter::Off, Vec::new(), None)),
        0,
    );
    on_add(
        "pn-add-no-adapter",
        &here,
        true,
        Some(view(BtAdapter::NoAdapter, Vec::new(), None)),
        0,
    );
    on_add(
        "pn-add-blocked",
        &here,
        true,
        Some(view(BtAdapter::Blocked, Vec::new(), None)),
        0,
    );
    // A search that ran out its time: found nothing, and OK searches again.
    rig.scene("pn-add-nothing-found", || {
        let mut b = rig.board(one, here);
        rig.press(&mut b, one, right(), 1);
        b.s.handle_menu(MenuEvent::Confirm);
        b.console
            .set_bluetooth(view(BtAdapter::Searching, Vec::new(), None));
        rig.draw(&mut b.s, &mut b.surface, one, 10);
        b.console
            .set_bluetooth(view(BtAdapter::On, Vec::new(), None));
        rig.settle(&mut b.s, &mut b.surface, one);
        rig.keep(&mut b, "pn-add-nothing-found");
    });
    // The search that found controllers and then ended keeps them listed.
    rig.scene("pn-add-found-ended", || {
        let mut b = rig.board(one, here);
        rig.press(&mut b, one, right(), 1);
        b.s.handle_menu(MenuEvent::Confirm);
        b.console
            .set_bluetooth(view(BtAdapter::Searching, found(2), None));
        rig.draw(&mut b.s, &mut b.surface, one, 10);
        b.console.set_bluetooth(view(BtAdapter::On, found(2), None));
        rig.settle(&mut b.s, &mut b.surface, one);
        rig.keep(&mut b, "pn-add-found-ended");
    });
}

/// "Not showing?": Android's grants, and Apple's Steam Controller switch.
fn help(rig: &Rig) {
    use crate::platform::Platform;
    let pads = trio();
    let opened = |prep: &dyn Fn(&mut Shell, &ConsoleShared)| {
        let mut b = rig.board(&pads, prep);
        // The card sits after every controller and Add a controller.
        rig.press(&mut b, &pads, right(), pads.len() + 1);
        rig.open(&mut b, &pads);
        assert!(
            matches!(b.s.stack.last(), Some(Screen::Grants(_))),
            "the grants open"
        );
        b
    };
    let android = |s: &mut Shell, _: &ConsoleShared| s.device.platform = Platform::Android;
    rig.scene("pn-help-android", || {
        let mut b = opened(&android);
        rig.keep(&mut b, "pn-help-android");
    });
    rig.scene("pn-help-android-last-row", || {
        let mut b = opened(&android);
        rig.press(&mut b, &pads, down(), 3);
        rig.keep(&mut b, "pn-help-android-last-row");
    });
    // A phone: the Steam Controller switch and, with access refused, the Settings app's row.
    let phone = |s: &mut Shell, _: &ConsoleShared| {
        s.device.platform = Platform::Apple;
        s.device.screen = Some(crate::shell::DeviceScreen {
            full: (2868, 1320),
            safe: (2700, 1320),
        });
    };
    rig.scene("pn-help-apple-switch-on", || {
        let mut b = opened(&phone);
        rig.keep(&mut b, "pn-help-apple-switch-on");
    });
    rig.scene("pn-help-apple-switch-off", || {
        let mut b = opened(&phone);
        crate::screens::settings::rows::set_extra_bool(
            &mut b.s.settings,
            "android.sc2_capture",
            false,
        );
        rig.settle(&mut b.s, &mut b.surface, &pads);
        rig.keep(&mut b, "pn-help-apple-switch-off");
    });
    rig.scene("pn-help-apple-refused", || {
        let mut b = opened(&phone);
        b.console.set_bluetooth_off(true);
        rig.settle(&mut b.s, &mut b.surface, &pads);
        rig.keep(&mut b, "pn-help-apple-refused");
    });
    rig.scene("pn-help-apple-refused-settings-row", || {
        let mut b = opened(&phone);
        b.console.set_bluetooth_off(true);
        rig.settle(&mut b.s, &mut b.surface, &pads);
        rig.press(&mut b, &pads, down(), 1);
        rig.keep(&mut b, "pn-help-apple-refused-settings-row");
    });
}

/// The notices the feature raises, one settled frame each, and a run of one arriving.
fn toasts(rig: &Rig) {
    let pads = trio();
    let two = [
        pads[0].clone(),
        PadInfo {
            acting: true,
            ..pads[1].clone()
        },
    ];
    let alone = [pads[0].clone()];
    // A second controller comes into use: the board, then its notice, its tag leading.
    rig.scene("pn-toast-joined", || {
        let mut b = rig.board(&alone, |_, _| {});
        rig.draw(&mut b.s, &mut b.surface, &two, 40);
        assert!(b.s.toast.is_some(), "the second controller raised a notice");
        rig.keep(&mut b, "pn-toast-joined");
    });
    rig.scene("pn-toast-low-battery", || {
        let mut b = rig.board(&two, |_, _| {});
        let mut low = two.clone();
        low[1].battery = charge(15);
        rig.draw(&mut b.s, &mut b.surface, &low, 40);
        assert!(b.s.toast.is_some(), "a low battery raised a notice");
        rig.keep(&mut b, "pn-toast-low-battery");
    });
    // A controller whose side closed lands on this one; its number says so.
    rig.scene("pn-toast-landed", || {
        let handled = sided();
        let (sides, ids) = split(3, &[2]);
        let mut b = rig.board(&handled, |s, _| {
            s.set_sides(&sides, ids[0], |_| None);
        });
        let mut after = sides.clone();
        after.close(ids[1]);
        b.s.set_sides(&after, ids[0], |_| None);
        rig.draw(&mut b.s, &mut b.surface, &handled, 40);
        assert!(b.s.toast.is_some(), "a landed controller raised a notice");
        rig.keep(&mut b, "pn-toast-landed");
    });
    // Where the console cannot pair, OK on Add a controller says where.
    for (name, pairs) in [
        ("pn-toast-pair-where-settings", Pairs::Elsewhere),
        ("pn-toast-pair-where-steam", Pairs::Steam),
    ] {
        rig.scene(name, || {
            let mut b = rig.board(&alone, |s, _| s.device.pairs = pairs);
            rig.press(&mut b, &alone, right(), 1);
            b.s.handle_menu(MenuEvent::Confirm);
            rig.draw(&mut b.s, &mut b.surface, &alone, 40);
            assert!(b.s.toast.is_some(), "the card said where to pair");
            rig.keep(&mut b, name);
        });
    }
    // The notice arriving, at 1/60 s steps since it was raised, and under Reduce Motion.
    for (prefix, reduce) in [("pn-toast-run", false), ("pn-toast-run-rm", true)] {
        rig.scene(prefix, || {
            let (mut s, _c, _l) = rig.made(
                vec![Screen::Home(HomeScreen::new())],
                |settings| settings.reduce_motion = reduce,
                |_| {},
            );
            let mut surface = rig.d.surface();
            rig.draw(&mut s, &mut surface, &alone, 30);
            assert!(s.switch_tab(Tab::Players));
            rig.settle(&mut s, &mut surface, &alone);
            s.toast = None;
            // Its arrival, then its leaving at the end of its four seconds and the bar's return.
            let at = [
                0usize, 2, 4, 6, 8, 12, 16, 24, 228, 232, 234, 236, 238, 240, 244,
            ];
            for step in 0..=244 {
                rig.draw(&mut s, &mut surface, &two, 1);
                if step == 0 {
                    assert!(s.toast.is_some(), "the second controller raised a notice");
                }
                if at.contains(&step) {
                    rig.d.save(&mut surface, &format!("{prefix}-{step:02}"));
                }
            }
        });
    }
    // The same on a remote in Settings: the explainer leaves the foot band for the toast.
    for (prefix, reduce) in [
        ("pn-toast-run-remote", false),
        ("pn-toast-run-remote-rm", true),
    ] {
        rig.scene(prefix, || {
            let (mut s, _c, _l) = rig.made(
                vec![Screen::Home(HomeScreen::new())],
                |settings| settings.reduce_motion = reduce,
                |_| {},
            );
            s.device.platform = crate::platform::Platform::Android;
            s.note_input_source(crate::console::InputSource::Keys);
            let mut surface = rig.d.surface();
            rig.draw(&mut s, &mut surface, &alone, 30);
            assert!(s.switch_tab(Tab::Settings));
            rig.settle(&mut s, &mut surface, &alone);
            rig.draw(&mut s, &mut surface, &alone, 30);
            let failed = "Connection timed out".to_string();
            s.session_ended(pf_client_core::connect::ConnectOutcome::ConnectFailed(
                failed,
            ));
            let at = [
                0usize, 2, 4, 6, 8, 12, 16, 24, 228, 232, 234, 236, 238, 240, 244,
            ];
            for step in 0..=244 {
                rig.draw(&mut s, &mut surface, &alone, 1);
                if step == 0 {
                    assert!(s.toast.is_some(), "the failed connect raised a notice");
                }
                if at.contains(&step) {
                    rig.d.save(&mut surface, &format!("{prefix}-{step:02}"));
                }
            }
        });
    }
}

/// The Hosts tab where a card says which side already plays on it.
fn host_cards(rig: &Rig) {
    // The left side plays on Living Room, which is up: a side cannot play on a host that
    // sleeps. The frames are the focus on its card and on the card before it.
    let (hosts, plays) = (
        hosts(),
        plays("Living Room", Some("Aurora Drift"), Some("Anna")),
    );
    let joined = || {
        let (mut s, console, library) = rig.shell(vec![Screen::Home(HomeScreen::new())]);
        let mut rows = hosts.clone();
        (rows[1].online, rows[1].can_wake) = (true, false);
        console.set_hosts(rows);
        let (sides, ids) = split(2, &[2]);
        s.set_sides(&sides, ids[1], |side| {
            (side == ids[0]).then(|| Plays {
                fp_hex: "bb22".into(),
                ..plays.clone()
            })
        });
        answered(&mut s, &library);
        (s, library)
    };
    rig.scene("pn-host-joins", || {
        let (mut s, library) = joined();
        rig.shot("pn-host-joins", &mut s, &[], 60);
        has_titles(&library);
    });
    rig.scene("pn-host-joins-focused", || {
        let (mut s, library) = joined();
        let mut surface = rig.d.surface();
        rig.settle(&mut s, &mut surface, &[]);
        focus_tile(&mut s, Some("bb22"));
        // The shell asks for the focused host's library once the focus has rested.
        for _ in 0..60 {
            if library.req().host == "bb22" {
                break;
            }
            rig.draw(&mut s, &mut surface, &[], 1);
        }
        assert_eq!(
            library.req().host,
            "bb22",
            "the shell asked for its library"
        );
        answered(&mut s, &library);
        rig.settle(&mut s, &mut surface, &[]);
        rig.d.save(&mut surface, "pn-host-joins-focused");
        has_titles(&library);
    });
}

/// Fails the scene unless its console holds the library's titles: a Hosts tab behind a side
/// with none shows a spinner under its cards.
fn has_titles(library: &crate::library::LibraryShared) {
    let (phase, games) = library.shelf_for_test();
    let ready = matches!(phase, crate::library::LibraryPhase::Ready);
    assert!(
        ready && !games.is_empty(),
        "the console has its library's titles"
    );
}

/// "Who plays": a profile in use by another side, marked.
fn who_plays(rig: &Rig) {
    rig.scene("pn-who", || {
        let (mut s, console, _l) = rig.made(
            vec![Screen::Home(HomeScreen::new())],
            |_| {},
            |opts| opts.profiles = true,
        );
        let row = hosts()[0].clone();
        let (sides, ids) = split(2, &[2]);
        s.set_sides(&sides, ids[1], |side| {
            (side == ids[0]).then(|| plays("Battlestation", Some("Aurora Drift"), Some("Anna")))
        });
        let mut surface = rig.d.surface();
        rig.draw(&mut s, &mut surface, &[], 10);
        s.start_connect(crate::shell::ConnectIntent::to_host(&row, None));
        console.set_profiles("aa11", on_seats(&[("anna", "Anna"), ("ben", "Ben")]));
        s.sync();
        assert!(
            matches!(s.stack.last(), Some(Screen::Profiles(_))),
            "the picker is up"
        );
        finish_motion(&mut s);
        rig.settle(&mut s, &mut surface, &[]);
        rig.d.save(&mut surface, "pn-who");
        // Anna is the circle the left side plays as; focus on it shows the note.
        s.handle_menu(right());
        rig.settle(&mut s, &mut surface, &[]);
        rig.d.save(&mut surface, "pn-who-marked-focused");
    });
    // Without a split the same picker has no mark, for comparison.
    rig.scene("pn-who-one-side", || {
        let (mut s, console, _l) = rig.made(
            vec![Screen::Home(HomeScreen::new())],
            |_| {},
            |opts| opts.profiles = true,
        );
        let row = hosts()[0].clone();
        let mut surface = rig.d.surface();
        rig.draw(&mut s, &mut surface, &[], 10);
        s.start_connect(crate::shell::ConnectIntent::to_host(&row, None));
        console.set_profiles("aa11", on_seats(&[("anna", "Anna"), ("ben", "Ben")]));
        s.sync();
        finish_motion(&mut s);
        rig.settle(&mut s, &mut surface, &[]);
        rig.d.save(&mut surface, "pn-who-one-side");
    });
    let _ = ProfilesScreen::switch;
}

/// The ring's sheet with its Split screen row focused, over a flat ground: the ring is drawn
/// over a stream, which a test has none of.
fn ring(rig: &Rig) {
    rig.scene("pn-ring", || {
        use crate::theme::{Frame, Ink};
        let mut ring = crate::ring::Ring::new();
        ring.set_facts(&pf_client_core::ring::RingFacts {
            mode: (1920, 1080, 60),
            native_mode: (1920, 1080, 60),
            mic_available: true,
            ..Default::default()
        });
        ring.offer_split(true);
        let (w, h) = (rig.d.w, rig.d.h);
        ring.input(pf_client_core::ring::RingInput::Toggle {
            x: w as f32 / 2.0,
            y: h as f32 / 2.0,
        });
        let p = crate::palette::palette(rig.d.ground_id("violet"));
        let ui = Frame::new(Ink::of(p), false, false, 0.0);
        let k = rig.d.k() as f32;
        let mut surface = rig.d.surface();
        let frames = |ring: &mut crate::ring::Ring, n: usize, surface: &mut Surface| {
            for _ in 0..n {
                let (r, g, b) = p.ground;
                let ground = skia_safe::Color4f::new(r as f32, g as f32, b as f32, 1.0);
                surface.canvas().clear(ground.to_color());
                ring.render(
                    surface.canvas(),
                    &ui,
                    w as u32,
                    h as u32,
                    k,
                    &rig.fonts,
                    STEP,
                );
            }
        };
        frames(&mut ring, 60, &mut surface);
        rig.d.save(&mut surface, "pn-ring-open");
        // The centre opens the sheet; Down from the first row is Split screen.
        ring.menu(MenuEvent::Confirm);
        frames(&mut ring, 60, &mut surface);
        rig.d.save(&mut surface, "pn-ring-sheet");
        ring.menu(down());
        frames(&mut ring, 60, &mut surface);
        rig.d.save(&mut surface, "pn-ring-split-focused");
    });
}

/// A game's title longer than any cell of the map.
const LONG_GAME: &str = "Aurora Drift: The Long Way Home Edition";

/// A size px, and its scale where it is not the one the height picks.
type Size = ((i32, i32), Option<f64>);

/// The least sizes: least-quarter, least-half and deck-quarter.
const LEAST: [Size; 3] = [
    ((534, 450), Some(0.9)),
    ((534, 450), None),
    ((640, 400), Some(0.9)),
];

/// One scene drawn at a least size: its text, the scale it drew at, the chip's left edge, and the
/// numbers of this side's own players.
struct Least {
    scene: &'static str,
    k: f64,
    runs: Vec<crate::textprobe::Run>,
    chip: Option<f32>,
    own: Vec<u8>,
}

/// `s`'s frame as `scene`, from its text `runs`.
fn least(scene: &'static str, s: &Shell, runs: Vec<crate::textprobe::Run>) -> Least {
    let this = s.split.as_ref().map(|split| split.this);
    let own = (s.pads.iter())
        .filter(|p| this.is_some() && p.side == this)
        .filter_map(|p| p.number)
        .collect();
    Least {
        scene,
        k: s.last_k,
        runs,
        chip: s.chip_rect().map(|r| r.left),
        own,
    }
}

/// The text of the scenes whose words must stand whole at the least sizes: the tab row, the
/// hint bar and the chip over a board of four sides, its headings, a toast, and the map as a
/// sheet with its title, sentences and hints.
fn least_words(rig: &Rig) -> Vec<Least> {
    use super::dump_sides_map::{self as map, Case};
    let mut seen = Vec::new();
    let quad = four();
    let four_sides = |s: &mut Shell, _: &ConsoleShared| {
        let (sides, ids) = split(4, &[2, 3, 4]);
        s.set_sides(&sides, ids[3], |side| {
            (side == ids[0]).then(|| plays("Battlestation", Some("Aurora Drift"), Some("Anna")))
        });
    };
    let mut b = rig.board(&quad, four_sides);
    let runs = text_of(&mut b.s, rig, &mut b.surface, &quad);
    seen.push(least("the board of four sides", &b.s, runs));
    rig.press(&mut b, &quad, right(), 3);
    let runs = text_of(&mut b.s, rig, &mut b.surface, &quad);
    seen.push(least("its last group", &b.s, runs));
    let pads = trio();
    let alone = [pads[0].clone()];
    let two = [
        pads[0].clone(),
        PadInfo {
            acting: true,
            ..pads[1].clone()
        },
    ];
    let mut b = rig.board(&alone, |_, _| {});
    rig.draw(&mut b.s, &mut b.surface, &two, 40);
    assert!(b.s.toast.is_some(), "the second controller raised a notice");
    let runs = text_of(&mut b.s, rig, &mut b.surface, &two);
    seen.push(least("a toast", &b.s, runs));
    let maps = map::Rig::new(Dump::probe((rig.d.w, rig.d.h), rig.d.scale));
    let (mut two, mut says) = (Case::new(2, 2), Case::new(4, 4));
    let game = map::plays("Living Room", Some(LONG_GAME));
    two.plays = vec![(two.world.ids[1], game.clone())];
    says.plays = vec![
        (says.world.ids[1], game),
        (says.world.ids[2], map::plays("Living Room", None)),
    ];
    for (scene, case) in [("the map of four sides", says), ("of two", two)] {
        let mut m = case.open(&maps);
        m.draw(map::SETTLE);
        let runs = m.words();
        seen.push(least(scene, &m.s, runs));
    }
    // The question a second stream asks, as the console's screen title.
    use pf_client_core::connect::ConnectOutcome;
    let w = map::world(2, 4);
    let list = [(w.ids[0], map::plays("Battlestation", Some("Aurora Drift")))];
    let mut s = map::console();
    s.set_sides(&w.sides, w.ids[1], |side| map::plays_in(&list, side));
    s.session_ended(ConnectOutcome::ConnectFailed("no decoder".into()));
    finish_motion(&mut s);
    let mut surface = maps.d.surface();
    map::frames(
        &maps,
        &mut s,
        &mut surface,
        (&w.pads(2), false),
        map::SETTLE,
    );
    crate::textprobe::begin();
    map::frames(&maps, &mut s, &mut surface, (&w.pads(2), false), 1);
    seen.push(least(
        "a second stream's question",
        &s,
        crate::textprobe::end(),
    ));
    seen
}

/// A heading's note cut to `room` px: the rule lets it stand while half of it, its profile's
/// dot included, fits.
fn half_a_note(fonts: &Fonts, note: &str, room: f32, k: f64) -> bool {
    use crate::widgets::heading::{width, Kind};
    let (full, text) = (
        width(fonts, Kind::Group, true, note, k),
        width(fonts, Kind::Group, false, note, k),
    );
    f64::from(room) + (full - text) >= full / 2.0 - 1.0
}

/// What `check` finds wrong in each scene at each least size, in every language.
fn at_least_sizes(sizes: &[Size], check: fn(&Rig, &str, &Least) -> String) -> String {
    crate::textprobe::set_bare(true);
    let mut report = String::new();
    for lang in ["en", "de", "es", "fr", "it", "pt-BR"] {
        pf_l10n::with_language(lang, || {
            for &(size, scale) in sizes {
                let rig = Rig::new(Dump::probe(size, scale));
                for l in least_words(&rig) {
                    let ((w, h), k) = (size, l.k);
                    let wrong = check(&rig, lang, &l);
                    for line in wrong.lines() {
                        report += &format!("{lang} {w}x{h} k {k}, {}: {line}\n", l.scene);
                    }
                }
            }
        });
    }
    crate::textprobe::set_bare(false);
    report
}

/// A tab's title.
fn tab(text: &str) -> bool {
    crate::shell::TABS.iter().any(|t| t.name() == text)
}

/// Text other than the tabs cut or overlaid. Two cuts follow a rule: a heading's note while half
/// of it shows, and a game's title in a cell of the map, which is data of any length.
fn words(rig: &Rig, _lang: &str, l: &Least) -> String {
    let note = pf_l10n::console::console_board_plays_as("Anna", "Battlestation");
    let w = rig.d.w as f32;
    let shown = |r: &&crate::textprobe::Run| r.x1 > 0.0 && r.x0 < w && !tab(&r.text);
    let shown: Vec<_> = l.runs.iter().filter(shown).collect();
    let mut wrong = String::new();
    for (i, what) in super::pseudo::problems(&shown) {
        wrong += &format!("{:?} {what}\n", shown[i].text);
    }
    for r in shown.iter().filter(|r| r.cut) {
        let head = r.text.trim_end_matches('…');
        let room = r.box_w.unwrap_or(r.x1 - r.x0);
        let rule = (note.starts_with(head) && half_a_note(&rig.fonts, &note, room, l.k))
            || LONG_GAME.starts_with(head);
        if !rule {
            wrong += &format!("{:?}\n", r.text);
        }
    }
    wrong
}

/// The tab row: each tab stands whole or is left out whole, and in English at these widths
/// (475 dp and more) all four stand. Before a tab is left out the chip gives way to its least:
/// no name, no mark and one tag, this side's own. A pushed screen draws no tab row.
fn tab_row(_rig: &Rig, lang: &str, l: &Least) -> String {
    let line = |r: &&crate::textprobe::Run| r.y1 < (70.0 * l.k) as f32;
    let tabs: Vec<_> = l
        .runs
        .iter()
        .filter(line)
        .filter(|r| tab(&r.text))
        .collect();
    if tabs.is_empty() {
        return String::new();
    }
    let chip = l.chip.unwrap_or(f32::INFINITY);
    let mut wrong = String::new();
    let mut whole = 0;
    for r in tabs {
        // A clip's bounds stand a pixel out for antialiasing.
        let (left, right) = (r.clip).map_or((0.0, chip), |c| (c.left + 1.0, c.right - 1.0));
        let shown = r.x0 >= left.max(0.0) && r.x1 <= right.min(chip);
        let hidden = r.x0 >= right - 1.0 || r.x1 <= left + 1.0;
        if !(shown || hidden) {
            wrong += &format!("{:?} is cut: {:.0}..{:.0}\n", r.text, r.x0, r.x1);
        }
        whole += usize::from(shown);
    }
    if lang == "en" && whole != crate::shell::TABS.len() {
        wrong += &format!("{whole} tabs stand whole\n");
    }
    let on_chip: Vec<_> = l
        .runs
        .iter()
        .filter(line)
        .filter(|r| r.x0 >= chip)
        .collect();
    let tags: Vec<u8> = on_chip.iter().filter_map(|r| r.text.parse().ok()).collect();
    let named = on_chip.iter().any(|r| r.text.parse::<u8>().is_err());
    let least =
        !named && tags.len() <= 1 && tags.iter().all(|t| l.own.is_empty() || l.own.contains(t));
    if whole < crate::shell::TABS.len() && !least {
        wrong += &format!("a tab is left out while the chip shows {on_chip:?}\n");
    }
    wrong
}

/// At the least sizes, in every language: the hint bar, the chip, the board's headings, a
/// toast, the map's sentences and hints and a screen's title stand whole and clear of each other.
#[test]
fn words_stand_whole_at_the_least_sizes() {
    let report = at_least_sizes(&LEAST, words);
    assert!(report.is_empty(), "\n{report}");
}

/// The tab row in the languages and scenes `short_sides` leaves open: the board of four sides,
/// the map over the console, a toast, at every least size and in a side 475 dp wide.
#[test]
fn the_tab_row_stands_whole_at_the_least_sizes() {
    let narrowest = ((534, 900), None);
    let report = at_least_sizes(&[LEAST[0], LEAST[1], LEAST[2], narrowest], tab_row);
    assert!(report.is_empty(), "\n{report}");
}

/// Where each controller's name stands on the board, px from the left.
fn names_at(runs: &[crate::textprobe::Run], pads: &[PadInfo]) -> Vec<(String, i32)> {
    let named = |r: &&crate::textprobe::Run| pads.iter().any(|p| p.name == r.text);
    (runs.iter().filter(named))
        .map(|r| (r.text.clone(), r.x0.round() as i32))
        .collect()
}

/// A side's group of three cards stands whole at 1080p while the row runs past the side: the
/// focus moves through the group and no frame moves the board sideways.
#[test]
fn the_board_holds_still_while_its_group_stands_whole() {
    crate::textprobe::set_bare(true);
    let rig = Rig::new(Dump::probe((1920, 1080), None));
    let pads = four();
    let two_sides = |s: &mut Shell, _: &ConsoleShared| {
        let (sides, ids) = split(4, &[2]);
        s.set_sides(&sides, ids[1], |_| None);
    };
    let mut b = rig.board(&pads, two_sides);
    rig.press(&mut b, &pads, right(), 1);
    let runs = text_of(&mut b.s, &rig, &mut b.surface, &pads);
    let past = runs.iter().any(|r| r.x1 > 1920.0);
    assert!(past, "the row runs past the side's right edge");
    let still = names_at(&runs, &pads);
    assert_eq!(still.len(), 4, "every card shows: {still:?}");
    for step in 1..=2 {
        b.s.handle_menu(right());
        for frame in 0..30 {
            let now = names_at(&text_of(&mut b.s, &rig, &mut b.surface, &pads), &pads);
            assert_eq!(now, still, "step {step}, frame {frame}: the board moved");
        }
    }
    crate::textprobe::set_bare(false);
}
