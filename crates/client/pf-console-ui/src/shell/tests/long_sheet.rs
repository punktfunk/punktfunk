//! The hosts sheet with more hosts than it shows: its rows run on behind the title and the legend.

use super::bar::{console, draw, go, home, open, press, retrace, settle, HELD};
use super::*;
use crate::theme::corner;

const SIZE: (i32, i32) = (1280, 800);
const NAMES: [&str; 9] = [
    "Living Room PC",
    "Office Tower",
    "Attic Server",
    "Kitchen Mini",
    "Workshop PC",
    "Guest Room PC",
    "Studio Tower",
    "Garage Box",
    "Spare Laptop",
];

/// The hosts sheet of a console on `palette` that has the first `n` of [`NAMES`], on the host in use.
/// `plain` is the reduced interface, where the trays alone blur.
fn hosts_sheet(n: usize, palette: &str, plain: bool) -> Shell {
    let (mut s, console) = console(home(), 2);
    s.settings.ui_palette = palette.into();
    let key = crate::platform::Platform::Desktop.facts().reduce_ui_key;
    s.settings.extra.insert(key.into(), plain.into());
    s.store.save(&s.settings);
    console.set_hosts(many(n, &s.hosts[0]));
    s.sync();
    open(&mut s, "host");
    s
}

/// `first`, and other hosts like it: `n` in all.
fn many(n: usize, first: &HostRow) -> Vec<HostRow> {
    let host = |(i, name): (usize, &&str)| HostRow {
        key: if i == 0 {
            first.key.clone()
        } else {
            format!("host{i}")
        },
        name: (*name).into(),
        online: i % 3 != 1,
        ..first.clone()
    };
    NAMES[..n].iter().enumerate().map(host).collect()
}

fn down(s: &mut Shell, steps: usize) {
    (0..steps).for_each(|_| _ = go(s, MenuDir::Down));
}

/// The light of each point of the next frame of `s`, 0–255.
fn light(s: &mut Shell) -> impl Fn(i32, i32) -> i32 + use<> {
    let d = Dump::probe(SIZE, None);
    let mut surface = d.surface();
    draw(s, &d, &mut surface, 1);
    let shot = surface.image_snapshot();
    move |x, y| {
        let map = shot.peek_pixels().unwrap();
        let c = map.get_color((x, y));
        i32::from(c.r()) + i32::from(c.g()) + i32::from(c.b())
    }
}

/// The card, and what the title and the legend leave the rows, from the top row at the list's start and
/// the last one at its end. `s` is at the start before and at the end after.
fn card(s: &mut Shell) -> (Rect, f32, f32) {
    let card = s.picture.around().modal_rect().expect("the card");
    let top = s.picture.place("host aa11").expect("the first row").top;
    down(s, NAMES.len());
    let foot = s.picture.place("add");
    (card, top, foot.expect("the last row").bottom)
}

/// Half way down, rows stand behind the title and behind the legend. What they add to the card there
/// has no letter's edge: a step from one point to the next is a small part of what it is where the
/// blur is off.
#[test]
fn a_long_sheet_blurs_its_rows_behind_its_words() {
    for palette in ["violet", "paper"] {
        let mut s = hosts_sheet(9, palette, false);
        let start = light(&mut s);
        let (card, top, foot) = card(&mut s);
        let end = light(&mut s);
        (0..5).for_each(|_| _ = go(&mut s, MenuDir::Up));
        let half = light(&mut s);
        crate::textprobe::set_bare(true);
        let sharp = light(&mut s);
        crate::textprobe::set_bare(false);
        // The rows' names and what is said of them, clear of the round corners.
        let across = card.left as i32 + 78..card.right as i32 - 30;
        // At its start the list leaves the title's band bare, and at its end the legend's.
        for (from, to, bare) in [(card.top, top, start), (foot, card.bottom, end)] {
            let (mut most, mut step, mut edge) = (0, 0, 0);
            for y in from as i32 + 2..to as i32 - 2 {
                // Between the words of the sheet itself.
                let plain = |x: &i32| (bare(*x, y) - bare(across.end, y)).abs() < 12;
                for x in across.clone().filter(|x| plain(x) && plain(&(x + 1))) {
                    most = most.max((half(x, y) - bare(x, y)).abs());
                    step = step.max((half(x + 1, y) - half(x, y)).abs());
                    edge = edge.max((sharp(x + 1, y) - sharp(x, y)).abs());
                }
            }
            assert!(most > 60, "{palette}: no row behind the words, {most}");
            assert!(step * 5 < edge, "{palette}: a step of {step}, sharp {edge}");
        }
    }
}

/// A row behind the title takes no press.
#[test]
fn the_title_of_a_long_sheet_keeps_a_press_from_the_rows() {
    let mut s = hosts_sheet(9, "violet", true);
    down(&mut s, 5);
    let card = s.picture.around().modal_rect().expect("the card");
    let at = s.picture.on();
    for y in [card.top + 20.0, card.bottom - 6.0] {
        for kind in [PointerKind::Move, PointerKind::Press] {
            let (x, y) = (f64::from(card.center_x()) + 60.0, f64::from(y));
            s.pointer(Pointer { x, y, kind });
        }
        settle(&mut s);
        assert!(s.sheet.is_some() && s.picture.on() == at, "at {y}");
    }
}

/// On its way down nine hosts and back up, the row in focus rests between the title and the legend, and
/// neither it nor the plate on it is blurred.
#[test]
fn each_row_of_a_long_sheet_rests_clear_of_the_trays() {
    let mut s = hosts_sheet(9, "violet", true);
    let (_, top, foot) = card(&mut s);
    let ways = [MenuDir::Up, MenuDir::Down].map(|way| [way; NAMES.len()]);
    let mut behind = false;
    for way in ways.as_flattened() {
        let on = go(&mut s, *way).expect("a row has focus");
        let row = s.picture.place(&on).unwrap();
        assert!(
            row.top >= top - 0.5 && row.bottom <= foot + 0.5,
            "{on}: {row:?}"
        );
        let with = light(&mut s);
        crate::textprobe::set_bare(true);
        crate::render::frame_begins();
        let without = light(&mut s);
        crate::textprobe::set_bare(false);
        assert_eq!(crate::render::cut_plates(), []);
        let same = |r: Rect| {
            let r = r.round();
            let mut all = (r.top..r.bottom).flat_map(|y| (r.left..r.right).map(move |x| (x, y)));
            all.all(|(x, y)| with(x, y) == without(x, y))
        };
        assert!(same(row), "{on} is blurred");
        behind |= !same(Rect {
            top: top - 20.0,
            bottom: top,
            ..row
        });
    }
    assert!(behind, "the trays are there");
}

/// Up goes back the way that Down came on Home, in Settings and in a long sheet too, wide and narrow,
/// however fast the steps come.
#[test]
fn up_goes_back_the_way_down_came_in_every_list() {
    for size in [SIZE, (640, 800), (640, 400)] {
        let d = Dump::blind(size, Some(1.0));
        let (mut rows, _console) = super::home::with_titles(&d, &[]);
        let (mut settings, _console) = console(home(), 2);
        settings.switch_tab(Tab::Settings);
        let mut sheet = hosts_sheet(9, "violet", false);
        for s in [&mut rows, &mut settings, &mut sheet] {
            draw(s, &d, &mut d.surface(), 40);
        }
        // Another size has closed it.
        if sheet.sheet.is_none() {
            open(&mut sheet, "host");
            settle(&mut sheet);
        }
        for (s, downs) in [(&mut rows, 3), (&mut settings, 9), (&mut sheet, 9)] {
            for frames in [1, HELD, 40] {
                retrace(s, downs, frames);
            }
        }
    }
}

/// A sheet that shows all of its hosts has no tray.
#[test]
fn a_sheet_that_fits_has_no_tray() {
    let mut s = hosts_sheet(4, "violet", true);
    let card = s.picture.around().modal_rect().expect("the card");
    // Clear of its edge and its corners, which what lies behind shows through.
    let card = card.with_inset((30.0, 2.0)).round();
    let with = light(&mut s);
    crate::textprobe::set_bare(true);
    let without = light(&mut s);
    crate::textprobe::set_bare(false);
    for y in card.top..card.bottom {
        assert!(
            (card.left..card.right).all(|x| with(x, y) == without(x, y)),
            "{y}"
        );
    }
}

/// The light around a card stays out of its trays: on a pale page the round corners of a scrolled sheet
/// are as dark as with the blur off, and the page around them is the same to the last bit.
#[test]
fn a_tray_takes_no_light_from_around_its_card() {
    use crate::blur::{set_style_override, Style};
    let mut s = hosts_sheet(9, "paper", true);
    // Past the row in use, whose last word stands near the corner.
    down(&mut s, 6);
    let card = s.picture.around().modal_rect().expect("the card").round();
    // The page moves by itself, so both frames are of one moment.
    let (now, _) = s.fake_clock.expect("a clock of the test's own");
    let mut shot = |style| {
        s.fake_clock = Some((now, 0.0));
        set_style_override(style);
        let shot = light(&mut s);
        set_style_override(None);
        shot
    };
    let (with, without) = (shot(None), shot(Some(Style::Off)));
    let round = corner::SHEET;
    let mut inside = 0;
    for (dx, dy) in (0..28).flat_map(|x| (0..28).map(move |y| (x, y))) {
        // How far the point is outside of the round corner, px.
        let from = |d: i32| round - (f64::from(d) + 0.5);
        let past = from(dx).hypot(from(dy)) - round;
        // At the right, where these rows have nothing.
        for y in [card.top + dy, card.bottom - 1 - dy] {
            let x = card.right - 1 - dx;
            let far = (with(x, y) - without(x, y)).abs();
            if past > 1.0 {
                assert_eq!(far, 0, "around the card at {x}, {y}");
            } else if past < -3.0 {
                inside = inside.max(far);
            }
        }
    }
    // Two steps a channel: the card's own light runs down it.
    assert!(inside <= 6, "the corner is {inside} lighter");
}

/// The menu of a preset over Settings, where it was opened from.
fn preset_menu() -> Shell {
    use crate::screens::preset::PresetMenu;
    let (mut s, _console) = console(home(), 2);
    settle(&mut s);
    s.switch_tab(Tab::Settings);
    settle(&mut s);
    down(&mut s, 2);
    let menu = PresetMenu::new("p1".into(), "Couch".into());
    s.push_screen(Screen::PresetMenu(Hosted::of(menu)));
    s
}

/// A sheet that was pushed as a screen stands over the page that it was opened from. That stays where it
/// is, dimmed, and keeps its place, but nothing reaches it: no step and no press. On the way there is one
/// focus plate, which goes to the sheet and back.
#[test]
fn a_pushed_sheet_stands_over_its_page() {
    let mut s = preset_menu();
    let page = s.stack[0].view().scope();
    let on = |s: &Shell| match &s.stack[0] {
        Screen::Settings(page) => page.peek().focused().map(|on| on.0),
        _ => unreachable!("Settings is under it"),
    };
    let was = on(&s);
    let d = Dump::blind(SIZE, None);
    for _ in 0..40 {
        crate::render::frame_begins();
        draw(&mut s, &d, &mut d.surface(), 1);
        assert_eq!(s.picture.strength(page), 1.0);
        let plates = crate::render::drawn();
        assert_eq!(plates.iter().filter(|p| p.shown > 0.0).count(), 1);
    }
    assert_eq!(s.picture.standing().len(), 2);
    assert_eq!(s.blur.get().strength, 0.0, "its frost has the blur");
    assert!(crate::blur::stacked() <= 2);
    down(&mut s, 1);
    for ev in [MenuEvent::JumpForward, MenuEvent::Move(MenuDir::Up)] {
        press(&mut s, ev);
        press(&mut s, ev);
        assert!(!s.on_bar() && s.tab == Tab::Settings, "{ev:?}");
    }
    assert_eq!(on(&s), was);
    // A press on the tabs is one beside the card: it closes the sheet.
    s.pointer(Pointer {
        x: 60.0,
        y: 40.0,
        kind: PointerKind::Press,
    });
    settle(&mut s);
    assert_eq!((s.stack.len(), s.tab), (1, Tab::Settings));
    assert_eq!(s.picture.standing(), [page]);
    assert_eq!(on(&s), was);
}

/// Back on the tab of each page opens the device's power as a sheet over that page, which stays where it
/// is. Its Back, and a press beside it, leave focus on the tab that it was opened from. Shut down asks once
/// more in the sheet, and only then acts and closes it.
#[test]
fn power_is_a_sheet_over_the_page_of_each_tab() {
    let (mut s, console) = console(home(), 2);
    console.set_device_actions(crate::screens::power::actions_for_test());
    settle(&mut s);
    let up = |s: &Shell| matches!(s.stack[..], [_, Screen::Power(_)]);
    let mut seen = Vec::new();
    loop {
        s.enter_bar();
        settle(&mut s);
        let (tab, on) = (s.tab, s.picture.on());
        if seen.contains(&tab) {
            break;
        }
        seen.push(tab);
        let page = s.stack[0].view().scope();
        for close in [true, false] {
            press(&mut s, MenuEvent::Back);
            assert!(up(&s), "{tab:?}");
            assert_eq!(s.picture.strength(page), 1.0, "{tab:?}");
            assert_eq!(s.picture.standing().len(), 2, "{tab:?}");
            match close {
                true => _ = press(&mut s, MenuEvent::Back),
                false => {
                    let (x, y, kind) = (60.0, 700.0, PointerKind::Press);
                    s.pointer(Pointer { x, y, kind });
                    settle(&mut s);
                }
            }
            assert_eq!((s.stack.len(), s.tab), (1, tab));
            let now = (s.on_bar(), s.picture.on());
            assert_eq!(now, (true, on.clone()), "{tab:?}, by Back: {close}");
        }
        press(&mut s, MenuEvent::JumpForward);
    }
    assert_eq!(seen.len(), crate::shell::TABS.len());
    s.bus.drain();
    press(&mut s, MenuEvent::Back);
    let last = |s: &mut Shell| {
        press(s, MenuEvent::Move(MenuDir::Down));
        s.focus_announcement().is_some_and(|on| on == "Shut down")
    };
    assert!((0..5).any(|_| last(&mut s)));
    press(&mut s, MenuEvent::Confirm);
    assert!(up(&s) && s.bus.drain().is_empty(), "it asks first");
    press(&mut s, MenuEvent::Confirm);
    let shut = ConsoleCmd::DevicePower {
        verb: crate::DeviceVerb::ShutDown,
        also_host: None,
    };
    assert!(s.stack.len() == 1 && s.bus.drain().contains(&shut));
}

/// No point of the screen carries more than two blurs. A sheet and the tray in it are two already, so
/// what lies under such a one has none: a page, the options of a title, another sheet.
#[test]
fn no_point_has_a_third_blur() {
    let mut seen = Vec::new();
    for (size, k) in [
        ((1280, 800), 1.0),
        ((640, 400), 0.9),
        ((534, 450), 0.9),
        ((640, 800), 1.0),
    ] {
        let d = Dump::blind(size, Some(k));
        let mut rests = |s: &mut Shell, name: &'static str| {
            draw(s, &d, &mut d.surface(), 60);
            seen.push((name, size, crate::blur::stacked()));
        };
        let mut s = hosts_sheet(9, "violet", false);
        rests(&mut s, "hosts");
        down(&mut s, 4);
        rests(&mut s, "hosts, scrolled");
        press(&mut s, MenuEvent::Secondary);
        rests(&mut s, "a host's options over the hosts");
        down(&mut s, 3);
        rests(&mut s, "a host's options, scrolled");

        let (mut s, console) = super::title::on_home(&d, &[], false);
        console.set_hosts(many(9, &s.hosts[0]));
        s.sync();
        s.handle_menu(MenuEvent::Secondary);
        rests(&mut s, "options");
        down(&mut s, 3);
        rests(&mut s, "options, scrolled");
        // A mouse reaches the bar over them.
        let chip = s.picture.around().stands("host").expect("the chip");
        s.pointer(Pointer {
            x: chip.center_x().into(),
            y: chip.center_y().into(),
            kind: PointerKind::Press,
        });
        assert!(s.sheet.is_some(), "{size:?}");
        rests(&mut s, "hosts over the options");
        down(&mut s, 4);
        rests(&mut s, "hosts over the options, scrolled");
    }
    let third: Vec<_> = seen.iter().filter(|s| s.2 > 2).collect();
    assert!(third.is_empty(), "{third:#?}");
    assert!(seen.iter().any(|s| s.2 == 2), "{seen:#?}");
}

/// The hosts sheet with nine hosts at its start, half way down and at its end. Variables as [`Dump`]
/// reads them.
#[test]
#[ignore]
fn dump_long_sheet() {
    let d = Dump::from_env(SIZE);
    let mut s = hosts_sheet(9, d.ground_id("violet"), false);
    for (name, steps) in [("start", 0), ("half", 4), ("end", 5)] {
        down(&mut s, steps);
        settle(&mut s);
        let mut surface = d.surface();
        draw(&mut s, &d, &mut surface, 1);
        d.save(&mut surface, &format!("sheet-hosts-{name}"));
    }
}
