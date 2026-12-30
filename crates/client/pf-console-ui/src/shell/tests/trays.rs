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

/// What has focus rests between the trays on every page with rows that run on under them, all the way
/// down it and back up.
#[test]
fn what_has_focus_is_clear_of_the_trays() {
    let mut under = Vec::new();
    for (size, k) in [
        ((1280, 800), 1.0),
        ((710, 800), 1.0),
        ((960, 540), 0.9),
        ((780, 1688), 2.0),
    ] {
        let d = Dump::blind(size, Some(k));
        let mut surface = d.surface();
        for page in ["settings", "host", "background"] {
            let mut s = settings("violet");
            draw(&mut s, &d, &mut surface, 1);
            let part = crate::screens::style::Part::Background;
            match page {
                "host" => {
                    let host = crate::screens::card_menu::CardMenu::host_details(&s.hosts[0]);
                    s.push_screen(Screen::CardMenu(Hosted::of(host)));
                }
                "background" => s.push_screen(Screen::Style(Hosted::of(
                    crate::screens::style::StyleScreen::at(part),
                ))),
                _ => {}
            }
            settle(&mut s);
            for way in [[MenuDir::Down; 24], [MenuDir::Up; 24]].as_flattened() {
                go(&mut s, *way);
                if s.on_bar() {
                    break;
                }
                let on = match s.stack.last_mut() {
                    Some(Screen::Settings(page)) => page.tree().focused(),
                    Some(Screen::CardMenu(page)) => page.tree().focused(),
                    Some(Screen::Style(page)) => page.tree().focused(),
                    _ => None,
                };
                let (id, at) = on.expect("something has focus");
                let (top, foot) = s.reach.get();
                // All of it is on whole pixels.
                let from = (TOP_BAND * k) as f32 + top - 1.0;
                let to = size.1 as f32 - (BOTTOM_BAND * k) as f32 - foot + 1.0;
                // A page's sections stand on the tray.
                if id != "sections" && (at.top < from || at.bottom > to) {
                    under.push(format!(
                        "{page} {size:?} {way:?} {id}: {at:?}, {from} to {to}"
                    ));
                }
            }
        }
    }
    assert!(under.is_empty(), "{}", under.join("\n"));
}

/// On a narrow screen a page's words stand over the legend and its rows run on under them, so the shell's
/// tray reaches up over all of the words, on every page that has them.
#[test]
fn the_words_over_the_legend_stand_on_the_tray_of_every_page() {
    let grants = || Screen::Grants(Hosted::of(crate::screens::grants::Grants::default()));
    // From the first section of a host's page to the next: they stand over its rows, or beside them.
    let over = [MenuDir::Up, MenuDir::Right].as_slice();
    let beside = [MenuDir::Left, MenuDir::Down, MenuDir::Right].as_slice();
    for (size, k, next) in [((780, 1688), 2.0, over), ((710, 800), 1.0, beside)] {
        let d = Dump::blind(size, Some(k));
        let mut surface = d.surface();
        for page in ["host", "grants"] {
            let mut s = settings("violet");
            draw(&mut s, &d, &mut surface, 1);
            // The rows it shows are those of Android.
            s.device.platform = crate::platform::Platform::Android;
            let host = crate::screens::card_menu::CardMenu::host_details(&s.hosts[0]);
            s.push_screen(match page {
                "host" => Screen::CardMenu(Hosted::of(host)),
                _ => grants(),
            });
            settle(&mut s);
            if page == "host" {
                next.iter().for_each(|way| _ = go(&mut s, *way));
            }
            let mut met = 0;
            for _ in 0..4 {
                go(&mut s, MenuDir::Down);
                let all = match s.stack.last_mut() {
                    Some(Screen::CardMenu(page)) => page.tree().stand(),
                    Some(Screen::Grants(page)) => page.tree().stand(),
                    _ => panic!("{page} has left"),
                };
                let words = all.into_iter().find(|(_, id, ..)| id == "explainer");
                let Some((_, _, words, _)) = words else {
                    continue;
                };
                met += 1;
                let tray = size.1 as f32 - (BOTTOM_BAND * k) as f32 - s.reach.get().1;
                assert!(tray <= words.top, "{page} at {size:?}: {tray}, {words:?}");
            }
            assert!(met > 0, "{page} at {size:?} has no words there");
        }
    }
}

/// What scrolls on under the legend is fully blurred from the top edge of the legend's capsule down, on a
/// wide screen and on a phone with a bar of its own at the foot. Over the capsule the blur sets in where
/// the tray does, with nothing.
#[test]
fn the_legend_lies_on_the_full_blur() {
    let fonts = crate::theme::build_fonts().unwrap();
    for ((w, h), foot) in [((1280, 800), 0.0), ((390, 844), 0.0), ((390, 844), 34.0)] {
        let viewport = crate::console::Viewport {
            width: w,
            height: h,
            insets: crate::console::Insets {
                bottom: foot,
                ..Default::default()
            },
            scale: Some(1.0),
        };
        let mut s = settings("violet");
        let mut surface = Dump::blind((w as i32, h as i32), None).surface();
        let mut frames = |s: &mut Shell, n| {
            for _ in 0..n {
                crate::render::frame_begins();
                let pref = Some(GamepadPref::Xbox360);
                s.render_in(surface.canvas(), &viewport, &fonts, Some("Pad"), pref, &[]);
            }
        };
        frames(&mut s, 40);
        for _ in 0..4 {
            s.handle_menu(MenuEvent::Move(MenuDir::Down));
        }
        frames(&mut s, 60);
        let legend = s.picture.around().heard("legend")[0].0;
        let at = |y: f32| crate::blur::sigma_at((legend.center_x() as i32, y as i32));
        let (top, full) = (legend.top, at(h as f32 - 1.0));
        assert!(full >= 14.0, "{w}x{h}: {full}");
        for y in [top.ceil(), legend.center_y(), legend.bottom] {
            assert!(
                (at(y) - full).abs() < 0.01,
                "{w}x{h}, {foot} at the foot: at {y} of {legend:?}"
            );
        }
        let starts = h as f32 - foot - s.reach.get().1 - BOTTOM_BAND as f32;
        assert!(at(starts + 1.0) < 1.0 && at(starts - 1.0) == 0.0);
        assert!(at((starts + top) / 2.0) < 0.6 * full, "it grows on the way");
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

/// A sheet of a page with a title dims all of the screen alike in each frame, also the band that the
/// title stands on, where the field covers what scrolls up.
#[test]
fn a_sheet_dims_the_title_band_as_the_page() {
    use crate::screens::ring_editor::RingEditorScreen;
    let fonts = crate::theme::build_fonts().unwrap();
    let d = Dump::probe((1280, 800), Some(1.0));
    let (mut s, _console, _library) = super::shell(vec![Screen::Home(HomeScreen::new())]);
    s.settings.ui_palette = "paper".into();
    s.settings.reduce_motion = true;
    s.store.save(&s.settings);
    let editor = RingEditorScreen::new(Default::default());
    s.push_screen(Screen::RingEditor(Hosted::of(editor)));
    s.fake_clock = Some((0.0, 1.0 / 60.0));
    let mut surface = d.surface();
    // In the margin of the page, beside its title and beside its rows.
    let mut light = |s: &mut Shell| {
        s.render_in(surface.canvas(), &d.viewport(), &fonts, None, None, &[]);
        let shot = surface.image_snapshot();
        let map = shot.peek_pixels().unwrap();
        [40, 70, 300].map(|y| f32::from(map.get_color((6, y)).g()))
    };
    let bare = (0..60).map(|_| light(&mut s)).last().unwrap();
    s.handle_menu(MenuEvent::Confirm);
    let mut least = 1.0_f32;
    for n in 0..40 {
        let now = light(&mut s);
        let [band, edge, page] = [0, 1, 2].map(|i| now[i] / bare[i]);
        assert!((band - page).abs() < 0.03, "{n}: {band} over {page}");
        assert!((edge - page).abs() < 0.03, "{n}: {edge} over {page}");
        least = least.min(page);
    }
    assert!(least < 0.7, "the sheet is up: {least}");
}

/// So do the options of a title in Games, on a wide screen and on a phone, where Games stands under the
/// tabs and where it was opened from a host and has a title.
#[test]
fn a_sheet_in_games_dims_the_bar_as_the_page() {
    use crate::screens::home::tests::gallery;
    for (size, pushed) in [
        ((1280, 800), false),
        ((390, 844), false),
        ((1280, 800), true),
        ((390, 844), true),
    ] {
        let (mut s, _console) = console(home(), 1);
        s.settings.ui_palette = "paper".into();
        s.settings.reduce_motion = true;
        s.store.save(&s.settings);
        let d = Dump::probe(size, Some(1.0));
        let mut surface = d.surface();
        draw(&mut s, &d, &mut surface, 40);
        if pushed {
            s.push_screen(Screen::Library(LibraryScreen::new(&hosts()[0])));
        } else {
            s.switch_tab(Tab::Games);
        }
        draw(&mut s, &d, &mut surface, 2);
        s.library.set_games(&s.library.req(), gallery::games(&[]));
        draw(&mut s, &d, &mut surface, 60);
        // In the margin: in the bar, at its foot, under its tray and in the page.
        let mut light = |s: &mut Shell| {
            draw(s, &d, &mut surface, 1);
            let shot = surface.image_snapshot();
            let map = shot.peek_pixels().unwrap();
            [10, 40, 70, 100, 130, 400].map(|y| f32::from(map.get_color((4, y)).g()))
        };
        let bare = light(&mut s);
        s.handle_menu(MenuEvent::Secondary);
        for n in 0..40 {
            let now = light(&mut s);
            let share: Vec<_> = now.iter().zip(bare).map(|(now, bare)| now / bare).collect();
            let page = share[5];
            let alike = share.iter().all(|s| (s - page).abs() < 0.03);
            assert!(alike, "{size:?}, pushed {pushed}, frame {n}: {share:?}");
            assert!(n < 39 || page < 0.7, "the sheet is up: {page}");
        }
    }
}
