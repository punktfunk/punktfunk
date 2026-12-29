//! The shell's trays over whole pages: what lies under them, blurred, and never a colour.

use super::bar::{console, draw, go, home, settle};
use super::*;
use crate::render::{Look, Painter};
use crate::screens::licenses::LicensesScreen;
use crate::view::shell::Field;

const SIZE: (i32, i32) = (1280, 800);
/// Beside every row of a page, px from both sides of the screen: only the background is there.
const BESIDE: i32 = 6;

/// The console on Settings, on `palette`.
fn settings(palette: &str) -> Shell {
    let (mut s, _console) = console(home(), 1);
    s.settings.ui_palette = palette.into();
    s.store.save(&s.settings);
    s.switch_tab(Tab::Settings);
    s
}

fn licences() -> Screen {
    Screen::Licenses(Hosted::of(LicensesScreen::new(&mut Outbox::default())))
}

/// How far the last frame, on `surface`, is from the background alone at the most, 0–255, in the lower
/// quarter and the upper quarter of the screen beside the rows.
fn off_the_field(s: &Shell, surface: &mut skia_safe::Surface) -> u8 {
    let (w, h) = SIZE;
    let mut alone = skia_safe::surfaces::raster_n32_premul(SIZE).unwrap();
    let look = Look {
        t: s.t(),
        ..Look::STILL
    };
    let fonts = crate::theme::test_fonts(&[]);
    let all = Rect::from_wh(w as f32, h as f32);
    Field(s.scene()).paint(alone.canvas(), &s.ui, &fonts, all, s.last_k, &look);
    let (frame, field) = (surface.peek_pixels().unwrap(), alone.peek_pixels().unwrap());
    let rows = (0..h / 4).chain(h - h / 4..h);
    let off = rows.flat_map(|y| [BESIDE, w - BESIDE].map(|x| (x, y)));
    let off = off.map(|at| {
        let (a, b) = (frame.get_color(at), field.get_color(at));
        let far = [(a.r(), b.r()), (a.g(), b.g()), (a.b(), b.b())];
        far.map(|(a, b)| a.abs_diff(b)).into_iter().max().unwrap()
    });
    off.max().unwrap()
}

/// The background glows on under both trays, as it does with no tray there: in Settings, where an
/// explainer stands over the rows at the foot, and on the licences.
#[test]
fn a_tray_has_no_colour_of_its_own() {
    let d = Dump::probe(SIZE, None);
    for palette in ["violet", "sky", "paper"] {
        let mut s = settings(palette);
        let mut surface = d.surface();
        settle(&mut s);
        for page in ["settings", "licences"] {
            (0..8).for_each(|_| _ = go(&mut s, MenuDir::Down));
            draw(&mut s, &d, &mut surface, 1);
            let off = off_the_field(&s, &mut surface);
            assert!(off < 4, "{palette}, {page}: {off}");
            s.push_screen(licences());
            for frame in 0..8 {
                draw(&mut s, &d, &mut surface, 3);
                let off = off_the_field(&s, &mut surface);
                assert!(off < 4, "{palette}, frame {frame} after {page}: {off}");
            }
        }
    }
}

/// How far the trays reach in at the top and at the foot in each frame of `act`, until the page rests.
fn walk(s: &mut Shell, act: impl FnOnce(&mut Shell)) -> Vec<(f32, f32)> {
    let d = Dump::blind(SIZE, None);
    let mut surface = d.surface();
    let mut frames = vec![s.reach.get()];
    act(s);
    for _ in 0..90 {
        draw(s, &d, &mut surface, 1);
        frames.push(s.reach.get());
        assert_eq!(s.blur.get().strength, 1.0, "no sheet is open");
    }
    frames
}

/// While one page takes the place of another the trays go from where they reached to where they will,
/// never past either and never back, so that no band of blur comes and goes.
#[test]
fn a_tray_never_flashes_on_a_push_or_a_pop() {
    let details = |s: &Shell| {
        let menu = crate::screens::card_menu::CardMenu::host_details(&s.hosts[0]);
        Screen::CardMenu(Hosted::of(menu))
    };
    let style = || {
        let style = crate::screens::style::StyleScreen::at(crate::screens::style::Part::Background);
        Screen::Style(Hosted::of(style))
    };
    for page in ["licences", "details", "background"] {
        let mut s = settings("violet");
        settle(&mut s);
        (0..8).for_each(|_| _ = go(&mut s, MenuDir::Down));
        let to = match page {
            "licences" => licences(),
            "details" => details(&s),
            _ => style(),
        };
        let push = walk(&mut s, |s| s.push_screen(to));
        let pop = walk(&mut s, |s| _ = s.handle_menu(MenuEvent::Back));
        for (way, frames) in [("push", push), ("pop", pop)] {
            for at in [|r: &(f32, f32)| r.0, |r: &(f32, f32)| r.1] {
                let far: Vec<f32> = frames.iter().map(at).collect();
                let on = (far[far.len() - 1] - far[0]).signum();
                let back = far.windows(2).find(|w| (w[1] - w[0]) * on < -0.01);
                assert_eq!(back, None, "{page} {way}: {far:?}");
            }
        }
    }
}

/// The trays for a look: Settings at the top of its list and half way down, the licences, how those come,
/// and Home on its rows and as one picture. Variables as [`Dump`] reads them.
#[test]
#[ignore]
fn dump_trays() {
    use super::home::{save, with_picture, with_titles};
    let d = Dump::from_env(SIZE);
    let shot = |s: &mut Shell, name: &str| {
        let mut surface = d.surface();
        draw(s, &d, &mut surface, 1);
        d.save(&mut surface, name);
    };
    let down = |s: &mut Shell, steps| (0..steps).for_each(|_| _ = go(s, MenuDir::Down));
    let mut s = settings(d.ground_id("violet"));
    settle(&mut s);
    shot(&mut s, "tray-settings-top");
    down(&mut s, 5);
    shot(&mut s, "tray-settings-half");
    s.push_screen(licences());
    for frame in 1..8 {
        shot(&mut s, &format!("tray-licences-comes-{frame}"));
    }
    down(&mut s, 3);
    shot(&mut s, "tray-licences");
    let (mut s, _console) = with_titles(&d, &[]);
    settle(&mut s);
    down(&mut s, 2);
    save(&mut s, &d, "tray-home-rows");
    let (mut s, _console) = with_picture(&d, &[]);
    save(&mut s, &d, "tray-home-picture");
    down(&mut s, 1);
    save(&mut s, &d, "tray-home-picture-down");
}
