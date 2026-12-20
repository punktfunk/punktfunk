//! The console in a side shorter or narrower than its screens are laid out for: what gives way
//! so that nothing is cut and nothing lies on anything.

use super::board::player;
use super::shell;
use crate::console::Viewport;
use crate::library::LibraryGame;
use crate::screens::library::LibraryScreen;
use crate::screens::Screen;
use crate::shell::{BOTTOM_BAND, TABS, TOP_BAND};
use crate::textprobe::Run;
use pf_client_core::menu_nav::{MenuDir, MenuEvent, PadInfo};

/// A side `w` × `h` px shorter than its window: it draws at the side's least scale.
fn side(w: u32, h: u32) -> Viewport {
    Viewport {
        scale: Some(crate::theme::SIDE_FLOOR),
        ..Viewport::plain(w, h)
    }
}

fn games() -> Vec<LibraryGame> {
    (0..12)
        .map(|i| LibraryGame {
            id: format!("g{i}"),
            title: format!("Title {i}"),
            store: "steam".into(),
            ..Default::default()
        })
        .collect()
}

/// `frames` frames of `s` in `vp`, then the text runs of one more.
fn frames(s: &mut crate::shell::Shell, vp: &Viewport, pads: &[PadInfo], n: usize) -> Vec<Run> {
    let fonts = crate::theme::build_fonts().unwrap();
    let size = (vp.width as i32, vp.height as i32);
    let mut surface = skia_safe::surfaces::raster_n32_premul(size).unwrap();
    for _ in 0..n {
        s.render_in(surface.canvas(), vp, &fonts, Some("Xbox"), None, pads);
    }
    crate::textprobe::begin();
    s.render_in(surface.canvas(), vp, &fonts, Some("Xbox"), None, pads);
    crate::textprobe::end()
}

/// Games in the Steam Deck's quartered side (444 dp high): the focused-title band gives way and
/// every line focus walks onto stands whole, plate included, between the tabs and the hint bar.
/// At the Deck's whole height the band names the focused card.
#[test]
fn a_short_side_shows_the_focused_item_whole_and_no_band_over_it() {
    let host = super::hosts()[0].clone();
    let (mut s, _console, library) = shell(vec![Screen::Library(LibraryScreen::new(&host))]);
    library.set_games(&library.req(), games());
    s.fake_clock = Some((100.0, 1.0 / 60.0));
    let vp = side(640, 400);
    let k = crate::theme::SIDE_FLOOR;
    let (top, foot) = ((TOP_BAND * k) as f32, (400.0 - BOTTOM_BAND * k) as f32);
    for step in 0..6 {
        frames(&mut s, &vp, &[], 90);
        let Some(Screen::Library(l)) = s.stack.last() else {
            panic!("Games is on top");
        };
        assert_eq!(l.pinned(k), (0.0, 0.0), "step {step}: the band gives way");
        let (plate, _) = l.plate_vs_focus().expect("focus rests on an item");
        assert!(
            plate.top >= top && plate.bottom <= foot,
            "step {step}: the plate {plate:?} runs out of {top}..{foot}"
        );
        s.handle_menu(MenuEvent::Move(MenuDir::Down));
    }
    frames(&mut s, &Viewport::plain(1280, 800), &[], 90);
    let Some(Screen::Library(l)) = s.stack.last() else {
        panic!("Games is on top");
    };
    assert_ne!(l.pinned(1.0), (0.0, 0.0), "a whole Deck keeps the band");
}

/// The four root tabs' runs on the strip's line, and the chip's left edge: the side's right edge
/// where no chip shows.
fn strip(s: &crate::shell::Shell, runs: &[Run], k: f64) -> (Vec<Run>, f32) {
    strip_named(s, runs, k, "en")
}

/// [`strip`], the tabs named in `lang`.
fn strip_named(s: &crate::shell::Shell, runs: &[Run], k: f64, lang: &str) -> (Vec<Run>, f32) {
    let names: Vec<&str> = pf_l10n::with_language(lang, || TABS.map(|t| t.name()).to_vec());
    let line = |r: &&Run| r.y1 < (70.0 * k) as f32;
    let tab = |r: &&Run| names.contains(&r.text.as_str());
    let tabs = runs.iter().filter(line).filter(tab).cloned().collect();
    (tabs, s.chip_rect.map_or(f32::MAX, |c| c.left))
}

/// Four players in the least quartered side (593 dp wide): the chip gives way, first its mark,
/// and every tab stands whole left of it. In a side 475 dp wide the tabs' air tightens, and in
/// English all four still stand whole. Where the tabs are wider still (German), the chip goes
/// where that lets them fit, else the strip scrolls, and a tab it cannot show whole it leaves
/// out, never cut.
#[test]
fn the_chip_gives_way_and_no_tab_loses_a_letter() {
    let (mut s, _console, _library) =
        shell(vec![Screen::Home(crate::screens::home::HomeScreen::new())]);
    s.fake_clock = Some((100.0, 1.0 / 60.0));
    let pads: Vec<PadInfo> = (1..=4).map(|n| player(&format!("Pad {n}"), n)).collect();
    let runs = frames(&mut s, &side(534, 450), &pads, 30);
    let (tabs, chip) = strip(&s, &runs, crate::theme::SIDE_FLOOR);
    assert_eq!(tabs.len(), TABS.len(), "every tab shows: {tabs:?}");
    assert!(tabs.iter().all(|r| r.x1 <= chip), "a tab under the chip");

    for lang in ["en", "de"] {
        // Hosts first, then Settings: a scrolling strip goes one way, then the other.
        for tab in [crate::shell::Tab::Hosts, crate::shell::Tab::Settings] {
            let _ = s.switch_tab(tab);
            let (runs, name) = pf_l10n::with_language(lang, || {
                let runs = frames(&mut s, &Viewport::plain(534, 900), &pads, 60);
                (runs, tab.name())
            });
            let (tabs, chip) = strip_named(&s, &runs, 1.125, lang);
            assert!(tabs.iter().any(|r| r.text == name), "{lang}: {tab:?} shows");
            let mut whole = 0;
            // A clip's bounds stand a pixel out for antialiasing.
            for r in &tabs {
                let (left, right) = r
                    .clip
                    .map_or((0.0, chip), |c| (c.left + 1.0, c.right - 1.0));
                let shown = r.x0 >= left.max(0.0) && r.x1 <= right.min(chip);
                let hidden = r.x0 >= right - 1.0 || r.x1 <= left + 1.0;
                assert!(
                    shown || hidden,
                    "{lang}: {} is cut: {}..{}",
                    r.text,
                    r.x0,
                    r.x1
                );
                whole += usize::from(shown);
            }
            if lang == "en" {
                assert_eq!(whole, TABS.len(), "every tab stands whole: {tabs:?}");
            }
        }
    }
}

/// A pushed screen has no tab row, so its chip stays whole beside the title: a controller's
/// menu with six players and Change order with eight, at 640 dp and at 593 dp. The chip is as
/// wide as in a side twice as wide, and no line of the title runs under it or ends cut.
#[test]
fn beside_a_title_the_chip_stays_whole() {
    use crate::screens::change_order::ChangeOrderScreen;
    use crate::screens::pad_menu::{PadMenuScreen, Row};
    let k = crate::theme::SIDE_FLOOR;
    let sizes = [
        (Viewport::plain(640, 800), Viewport::plain(1280, 800)),
        (side(534, 450), side(1068, 450)),
    ];
    for players in [6, 8] {
        let pads: Vec<PadInfo> = (1..=players)
            .map(|n| player(&format!("Pro Controller {n}"), n))
            .collect();
        let screen = || match players {
            6 => Screen::PadMenu(PadMenuScreen::new(&pads[2], vec![Row::Player, Row::Forget])),
            _ => Screen::ChangeOrder(ChangeOrderScreen::new()),
        };
        for (narrow, wide) in &sizes {
            let home = Screen::Home(crate::screens::home::HomeScreen::new());
            let (mut s, _console, _library) = shell(vec![home, screen()]);
            s.fake_clock = Some((100.0, 1.0 / 60.0));
            frames(&mut s, wide, &pads, 30);
            let whole = s.chip_rect.expect("a chip").width();
            let runs = frames(&mut s, narrow, &pads, 30);
            let chip = s.chip_rect.expect("a chip");
            let at = narrow.width;
            assert_eq!(
                chip.width(),
                whole,
                "{players} players at {at} px: the chip gave way"
            );
            for r in runs.iter().filter(|r| r.y1 < (TOP_BAND * k) as f32) {
                assert!(!r.text.ends_with('\u{2026}'), "cut: {:?}", r.text);
                let beside = r.y0 < chip.bottom && r.y1 > chip.top;
                assert!(
                    !beside || r.x0 >= chip.left || r.x1 <= chip.left,
                    "{:?} runs under the chip",
                    r.text
                );
            }
        }
    }
}

/// The hint bar and a toast in its band never show in one frame, from the toast's arrival
/// to the bar's return, at 444 dp and at 800 dp: with motion the bar leaves, then the toast
/// lands; under Reduce Motion the first frame already shows the toast alone.
#[test]
fn a_toast_and_the_hint_bar_never_cross() {
    for (reduce, vp) in [false, true]
        .into_iter()
        .flat_map(|r| [(r, side(640, 400)), (r, Viewport::plain(1280, 800))])
    {
        let (mut s, _console, _library) =
            shell(vec![Screen::Home(crate::screens::home::HomeScreen::new())]);
        s.settings.reduce_motion = reduce;
        s.fake_clock = Some((100.0, 1.0 / 60.0));
        frames(&mut s, &vp, &[], 2);
        s.show_toast("Xbox Wireless Controller is Player 2".into());
        let mut landed = false;
        for step in 0..300 {
            frames(&mut s, &vp, &[], 0);
            let t = s.t();
            let (bar, toast) = (1.0 - s.toast_on_bar(t), s.toast_landed(t));
            assert!(
                bar == 0.0 || toast == 0.0,
                "{reduce}, frame {step}: {bar} and {toast}"
            );
            if reduce && step == 0 {
                assert_eq!((bar, toast), (0.0, 1.0), "one frame swaps them");
            }
            landed |= toast == 1.0;
        }
        assert!(s.toast.is_none(), "{reduce}: the toast ended");
        assert!(landed, "{reduce}: the toast landed");
    }
}

/// On a remote the explainer stands in the foot band and a toast takes the band from it: in
/// Settings at 444, 500, 600 and 800 dp, while the toast shows the explainer has left, and the
/// toast's pill meets no other word nor the row a word stands on (a 50 dp band across, inside
/// the word's clip). The
/// explainer is a recorded picture: its words are known by their message, its share by the
/// shell's.
#[test]
fn a_remote_toast_lands_on_no_word() {
    let k = crate::theme::SIDE_FLOOR;
    for (vp, k) in [
        (side(640, 400), k),
        (side(534, 450), k),
        (side(960, 540), k),
        (Viewport::plain(1280, 800), 1.0),
    ] {
        let (mut s, _console, _library) =
            shell(vec![Screen::Home(crate::screens::home::HomeScreen::new())]);
        s.fake_clock = Some((100.0, 1.0 / 60.0));
        s.device.platform = crate::platform::Platform::Android;
        s.note_input_source(crate::console::InputSource::Keys);
        assert!(s.switch_tab(crate::shell::Tab::Settings));
        frames(&mut s, &vp, &[], 30);
        let toast = "Couldn't connect to the host";
        s.show_toast(toast.into());
        let mut seen = false;
        for step in 0..300 {
            let runs = frames(&mut s, &vp, &[], 0);
            if s.toast_landed(s.t()) == 0.0 {
                continue;
            }
            assert_eq!(
                s.toast_on_bar(s.t()),
                1.0,
                "frame {step}: the explainer still shows"
            );
            let Some(t) = runs.iter().find(|r| r.text == toast) else {
                continue;
            };
            seen = true;
            // The pill round the words: its height, and its lead mark before them.
            let (mid, half) = ((t.y0 + t.y1) / 2.0, (17.0 * k) as f32);
            let pill = (
                t.x0 - (40.0 * k) as f32,
                mid - half,
                t.x1 + (16.0 * k) as f32,
                mid + half,
            );
            let explainer = pf_l10n::client::player_start_in_hint();
            let words = |r: &&Run| r.text != toast && !explainer.contains(r.text.trim());
            for r in runs.iter().filter(words) {
                let (cy, row) = ((r.y0 + r.y1) / 2.0, (25.0 * k) as f32);
                let clip = r.clip.map_or((f32::MIN, f32::MAX), |c| (c.top, c.bottom));
                let band = ((cy - row).max(clip.0), (cy + row).min(clip.1));
                let apart = band.1 <= pill.1 || band.0 >= pill.3;
                assert!(
                    apart,
                    "{}x{}, frame {step}: the toast lies on {:?}",
                    vp.width, vp.height, r.text
                );
            }
        }
        assert!(seen, "{}x{}: the toast shows", vp.width, vp.height);
    }
}

/// What scrolls up under a title band fades out before the title's words: the Background
/// picker scrolled to its last row draws the band above the fade as it draws with nothing
/// scrolled under it.
#[test]
fn a_title_band_hides_what_scrolls_under_it() {
    use crate::screens::palette::PaletteScreen;
    let fonts = crate::theme::build_fonts().unwrap();
    let last = crate::palette::PALETTES.last().unwrap().id;
    let band = |id: &str| {
        let picker = Screen::Palette(PaletteScreen::new(id));
        let home = Screen::Home(crate::screens::home::HomeScreen::new());
        let (mut s, _console, _library) = shell(vec![home, picker]);
        s.settings.reduce_motion = true;
        s.fake_clock = Some((100.0, 1.0 / 60.0));
        let mut surface = skia_safe::surfaces::raster_n32_premul((640, 400)).unwrap();
        for _ in 0..60 {
            s.render_in(
                surface.canvas(),
                &side(640, 400),
                &fonts,
                Some("Xbox"),
                None,
                &[],
            );
        }
        // The band from the top down to the fade's whole part: 88 − 36 dp at 0.9.
        let rows = (52.0 * crate::theme::SIDE_FLOOR) as i32;
        let info = skia_safe::ImageInfo::new_n32_premul((640, rows), None);
        let mut px = vec![0u8; (640 * rows * 4) as usize];
        assert!(surface.read_pixels(&info, &mut px, 640 * 4, (0, 0)));
        px
    };
    let (top, bottom) = (band(""), band(last));
    let differ = top
        .chunks(4)
        .zip(bottom.chunks(4))
        .filter(|(a, b)| a != b)
        .count();
    assert_eq!(
        differ, 0,
        "{differ} px of the band show what scrolled under it"
    );
}

/// A title longer than its room beside the chip takes the section size, and wraps where that
/// too is longer: no line of it ends cut.
#[test]
fn a_long_title_beside_the_chip_is_never_cut() {
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((640, 400)).unwrap();
    let ui = crate::theme::Frame::default();
    let title = "Couldn't start a second stream on this side";
    for (tag, max_w) in [(None, 420.0), (None, 240.0), (Some(1), 240.0)] {
        let tag = tag.map(crate::widgets::Tag::player);
        crate::textprobe::begin();
        let k = crate::theme::SIDE_FLOOR;
        super::super::render::screen_title(
            surface.canvas(),
            &ui,
            &fonts,
            title,
            tag,
            None,
            max_w,
            k,
        );
        let runs = crate::textprobe::end();
        let right = (ui.edge(k) + max_w) as f32;
        assert!(!runs.is_empty());
        for r in &runs {
            assert!(!r.text.ends_with('\u{2026}'), "cut: {:?}", r.text);
            assert!(r.x1 <= right + 1.0, "{:?} runs past the chip", r.text);
        }
    }
}

/// Settings at 600 dp (a quarter of a 1080p TV) and at 800 dp, the focus deep in a section: the
/// rows stay between the section strip and the explainer, so no row's words meet the strip's
/// or the explainer's.
#[test]
fn settings_rows_meet_neither_the_strip_nor_the_explainer() {
    for vp in [side(960, 540), Viewport::plain(1280, 800)] {
        let (mut s, _console, _library) =
            shell(vec![Screen::Home(crate::screens::home::HomeScreen::new())]);
        s.fake_clock = Some((100.0, 1.0 / 60.0));
        assert!(s.switch_tab(crate::shell::Tab::Settings));
        frames(&mut s, &vp, &[], 30);
        for _ in 0..5 {
            s.handle_menu(MenuEvent::Move(MenuDir::Down));
            frames(&mut s, &vp, &[], 10);
        }
        let runs = frames(&mut s, &vp, &[], 60);
        // Every line between the shell's tabs and the hint bar, as much as its clip shows.
        let k = crate::theme::scale_for(f64::from(vp.height)).max(0.9);
        let (top, bottom) = (
            (TOP_BAND * k) as f32,
            (f64::from(vp.height) - BOTTOM_BAND * k) as f32,
        );
        let shown: Vec<(&str, f32, f32, f32, f32)> = (runs.iter())
            .map(|r| {
                let c = r.clip.unwrap_or(skia_safe::Rect::new(0.0, 0.0, 1e6, 1e6));
                (
                    r.text.as_str(),
                    r.x0,
                    r.x1,
                    r.y0.max(c.top),
                    r.y1.min(c.bottom),
                )
            })
            .filter(|&(_, _, _, y0, y1)| y1 > y0 && y0 > top && y1 < bottom)
            .collect();
        assert!(shown.len() > 8, "{}: rows show", vp.height);
        for (i, a) in shown.iter().enumerate() {
            for b in &shown[i + 1..] {
                let meets = a.1 < b.2 && a.2 > b.1 && a.3 < b.4 && a.4 > b.3;
                assert!(!meets, "{}: {:?} meets {:?}", vp.height, a.0, b.0);
            }
        }
    }
}

/// The side sizes where text meets a soft edge first: deck-quarter and least-quarter.
const SHORT: [(u32, u32); 2] = [(640, 400), (534, 450)];

/// What is wrong with `lines` in a frame of `runs` `h` px high: a line cut, overlaid or out of
/// the band between the tabs and the hint bar, where no soft edge lies.
fn unsettled(runs: &[Run], lines: &[&Run], h: u32, k: f64) -> String {
    let (top, foot) = (
        (TOP_BAND * k) as f32,
        (f64::from(h) - BOTTOM_BAND * k) as f32,
    );
    let all: Vec<&Run> = runs.iter().collect();
    let mut wrong = String::new();
    for (i, what) in super::pseudo::problems(&all) {
        if lines.iter().any(|l| std::ptr::eq(*l, all[i])) {
            wrong += &format!("{:?} {what}; ", all[i].text);
        }
    }
    for l in lines {
        if l.cut || l.y0 < top || l.y1 > foot {
            wrong += &format!(
                "{:?} at {:.0}..{:.0} of {top}..{foot}; ",
                l.text, l.y0, l.y1
            );
        }
    }
    wrong
}

/// The runs that draw `text`, one after another in drawing order, one line each.
fn said<'a>(runs: &'a [Run], text: &str) -> Vec<&'a Run> {
    let words = |t: &str| t.split_whitespace().collect::<Vec<_>>().join(" ");
    let want = words(text);
    for i in 0..runs.len() {
        let mut joined = String::new();
        for (j, r) in runs.iter().enumerate().skip(i) {
            joined = words(&format!("{joined} {}", r.text));
            if joined == want {
                return runs[i..=j].iter().collect();
            }
            if !want.starts_with(&joined) {
                break;
            }
        }
    }
    Vec::new()
}

/// Settings in a short side, in the five languages besides English: the focused row's explainer
/// stands whole under the rows, on no row and clear of the hint bar, for each row focus walks.
#[test]
fn a_short_side_keeps_each_explainer_whole() {
    crate::textprobe::set_bare(true);
    let k = crate::theme::SIDE_FLOOR;
    let mut report = String::new();
    for lang in ["de", "es", "fr", "it", "pt-BR"] {
        pf_l10n::with_language(lang, || {
            for (w, h) in SHORT {
                let (mut s, _console, _library) =
                    shell(vec![Screen::Home(crate::screens::home::HomeScreen::new())]);
                s.fake_clock = Some((100.0, 1.0 / 60.0));
                assert!(s.switch_tab(crate::shell::Tab::Settings));
                for step in 0..8 {
                    s.handle_menu(MenuEvent::Move(MenuDir::Down));
                    let runs = frames(&mut s, &side(w, h), &[], 30);
                    let Some(Screen::Settings(st)) = s.stack.last() else {
                        panic!("Settings is on top");
                    };
                    let detail = st.detail_for_test().to_owned();
                    let lines = said(&runs, &detail);
                    let wrong = match lines.is_empty() {
                        true if !detail.is_empty() => format!("{detail:?} is not drawn"),
                        _ => unsettled(&runs, &lines, h, k),
                    };
                    if !wrong.is_empty() {
                        report += &format!("{lang} {w}x{h} row {step}: {wrong}\n");
                    }
                }
            }
        });
    }
    crate::textprobe::set_bare(false);
    assert!(report.is_empty(), "\n{report}");
}

/// Games in a short side with nothing to show and while it loads, in six languages: the state's
/// words stand whole between the tabs and the hint bar, or a spinner stands alone.
#[test]
fn a_short_side_keeps_the_library_state_whole() {
    crate::textprobe::set_bare(true);
    let k = crate::theme::SIDE_FLOOR;
    let host = super::hosts()[0].clone();
    let mut report = String::new();
    for lang in ["en", "de", "es", "fr", "it", "pt-BR"] {
        pf_l10n::with_language(lang, || {
            let words = [
                pf_l10n::client::lib_empty_title(),
                pf_l10n::client::lib_empty_body(),
                pf_l10n::client::lib_loading(),
            ];
            for (w, h) in SHORT {
                for empty in [true, false] {
                    let screen = Screen::Library(LibraryScreen::new(&host));
                    let (mut s, _console, library) = shell(vec![screen]);
                    if empty {
                        library.set_games(&library.req(), Vec::new());
                    }
                    s.fake_clock = Some((100.0, 1.0 / 60.0));
                    let runs = frames(&mut s, &side(w, h), &[], 60);
                    let lines: Vec<&Run> = words.iter().flat_map(|t| said(&runs, t)).collect();
                    // A spinner short of room for its line stands alone.
                    let wrong = match lines.is_empty() {
                        true if empty => "no state is drawn".into(),
                        _ => unsettled(&runs, &lines, h, k),
                    };
                    if !wrong.is_empty() {
                        report += &format!("{lang} {w}x{h} empty {empty}: {wrong}\n");
                    }
                }
            }
        });
    }
    crate::textprobe::set_bare(false);
    assert!(report.is_empty(), "\n{report}");
}

/// `n` frames of `s` in `vp` with the pad named in full on the chip, then the text runs of one
/// more, on a surface that keeps no pixels.
fn named_frames(
    s: &mut crate::shell::Shell,
    vp: &Viewport,
    pads: &[PadInfo],
    n: usize,
) -> Vec<Run> {
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::null((vp.width as i32, vp.height as i32)).unwrap();
    let (name, pref) = (
        Some("Xbox Wireless Controller"),
        Some(punktfunk_core::config::GamepadPref::Xbox360),
    );
    for _ in 0..n {
        s.render_in(surface.canvas(), vp, &fonts, name, pref, pads);
    }
    crate::textprobe::begin();
    s.render_in(surface.canvas(), vp, &fonts, name, pref, pads);
    crate::textprobe::end()
}

/// Where a run of the top screen's title ends and how many lines it takes, and every run
/// drawn under the band that is no part of the title, the chip or the hint bar: a frame of
/// `s` in `vp` with the pad named in full on the chip.
fn title_and_the_rest(s: &mut crate::shell::Shell, vp: &Viewport) -> (f32, usize, Vec<Run>) {
    let runs = named_frames(s, vp, &[], 40);
    let title = s.stack.last().unwrap().view().title();
    let k = (f64::from(vp.height) / 800.0).max(vp.scale.unwrap_or(0.0));
    let x = s.ui.edge(k) as f32;
    let words = |r: &Run| title.contains(r.text.trim()) && (r.x0 - x).abs() < 2.0;
    let lines: Vec<&Run> = runs.iter().filter(|r| words(r)).collect();
    let foot = lines.iter().map(|r| r.y1).fold(0.0, f32::max);
    let mut tops: Vec<i32> = lines.iter().map(|r| (r.y0 / 4.0) as i32).collect();
    tops.dedup();
    let rest = runs
        .iter()
        .filter(|r| !words(r) && !r.text.contains("Xbox"))
        .filter(|r| r.y0 < vp.height as f32 - (BOTTOM_BAND * k) as f32)
        .cloned()
        .collect();
    (foot, tops.len(), rest)
}

/// A title takes two lines at most, and nothing of its screen stands beside or on a line of it:
/// the content's words and its focus plates start under the title's last line. The profile
/// pickers and Host and profile, whose titles wrap where a side is narrow, at 475x800 dp and
/// in the short sides.
#[test]
fn nothing_stands_beside_a_title() {
    use crate::model::ProfilesAnswer;
    use crate::screens::profiles::ProfilesScreen;
    use pf_client_core::profiles::{ListedProfile, ProfilePick};
    let tall_narrow = Viewport {
        scale: Some(1.125),
        ..Viewport::plain(534, 900)
    };
    let sizes = [
        tall_narrow,
        side(640, 400),
        side(534, 450),
        side(960, 540),
        Viewport::plain(1280, 800),
    ];
    let listed: Vec<ListedProfile> = ["Ben", "Mia Rossi", "Kid"]
        .iter()
        .map(|n| ListedProfile {
            id: n.to_lowercase(),
            display_name: (*n).into(),
            ..Default::default()
        })
        .collect();
    let answer = ProfilesAnswer::Listed(listed.clone());
    for vp in sizes {
        let at = |name: &str| format!("{}x{} at {:?}, {name}", vp.width, vp.height, vp.scale);
        let check = |s: &mut crate::shell::Shell, name: &str| {
            let (foot, lines, rest) = title_and_the_rest(s, &vp);
            assert!(lines <= 2, "{}: the title takes {lines} lines", at(name));
            for r in &rest {
                assert!(
                    r.y0 >= foot,
                    "{}: {:?} stands at {}..{} beside the title, which ends at {foot}",
                    at(name),
                    r.text,
                    r.y0,
                    r.y1
                );
            }
            for d in crate::el::drawn() {
                assert!(
                    d.plate.top >= foot,
                    "{}: a plate starts at {} against the title, which ends at {foot}",
                    at(name),
                    d.plate.top
                );
            }
        };
        let mut rows = super::hosts();
        rows[0].profile = Some(ProfilePick {
            id: "theo".into(),
            display_name: "Theo".into(),
            remember: true,
            ..Default::default()
        });
        let (mut s, _console, _library) =
            shell(vec![Screen::Home(crate::screens::home::HomeScreen::new())]);
        s.fake_clock = Some((100.0, 1.0 / 60.0));
        let intent = crate::screens::ConnectIntent::to_host(&rows[0], None);
        let ask = intent.ask.clone().unwrap();
        let gone = Some("Theo".to_string());
        let pick = ProfilesScreen::before(intent, ask, listed.clone(), gone, None);
        s.stack.push(Screen::Profiles(pick));
        check(&mut s, "the connect picker");
        s.profiles.learn("aa11", &answer);
        let switch = ProfilesScreen::switch(&rows[0], &s.profiles).unwrap();
        s.stack.push(Screen::Profiles(switch));
        check(&mut s, "the switch");
        let games = ProfilesScreen::games(&rows[0], &rows, &s.profiles);
        s.stack.push(Screen::Profiles(games));
        check(&mut s, "Host and profile");
    }
}

/// One controller, its charge full and then low, two players and none, in a side 475 dp wide and
/// in the short sides: the tab row starts on the page margin and every tab stands whole left
/// of the chip. The chip gives way first.
#[test]
fn the_tab_row_starts_on_the_margin_beside_any_chip() {
    use pf_client_core::menu_nav::PadBattery;
    let tall_narrow = Viewport {
        scale: Some(1.125),
        ..Viewport::plain(534, 900)
    };
    let sizes = [
        tall_narrow,
        side(640, 400),
        side(534, 450),
        side(960, 540),
        Viewport::plain(1280, 800),
    ];
    let charged = |percent| {
        let mut pad = player("Xbox Wireless Controller", 1);
        pad.battery = Some(PadBattery {
            percent,
            charging: false,
        });
        vec![pad]
    };
    let two = vec![player("Pad 1", 1), player("Pad 2", 2)];
    for vp in sizes {
        let k = (f64::from(vp.height) / 800.0).max(vp.scale.unwrap_or(0.0));
        for (what, pads) in [
            ("full", charged(80)),
            ("low", charged(12)),
            ("two", two.clone()),
        ] {
            let (mut s, _console, _library) =
                shell(vec![Screen::Home(crate::screens::home::HomeScreen::new())]);
            s.fake_clock = Some((100.0, 1.0 / 60.0));
            assert!(s.switch_tab(crate::shell::Tab::Players));
            let runs = named_frames(&mut s, &vp, &pads, 60);
            let at = format!("{}x{} at {:?}, {what}", vp.width, vp.height, vp.scale);
            let names = TABS.map(|t| t.name());
            let line = |r: &&Run| r.y1 < (70.0 * k) as f32;
            let tabs: Vec<&Run> = runs
                .iter()
                .filter(line)
                .filter(|r| names.contains(&r.text.as_str()))
                .collect();
            let chip = s.chip_rect.map_or(vp.width as f32, |c| c.left);
            assert_eq!(tabs.len(), TABS.len(), "{at}: every tab shows: {tabs:?}");
            let first = tabs.iter().map(|r| r.x0).fold(f32::MAX, f32::min);
            let margin = s.ui.edge(k) as f32;
            assert!(
                (first - margin).abs() < 1.5,
                "{at}: the tabs start at {first}, the margin is {margin}"
            );
            for r in &tabs {
                assert!(
                    !r.cut && r.x1 <= chip,
                    "{at}: {:?} ends at {} by the chip at {chip}",
                    r.text,
                    r.x1
                );
            }
        }
    }
}

/// A push draws the incoming title and the chip beside it in their settled shape from its
/// first frame: into the pairing screen at 475x800 dp, the title's words and the chip's name
/// stand in the same place on every frame of the push and on the first settled frame.
#[test]
fn a_push_keeps_the_title_and_the_chip_in_shape() {
    let vp = Viewport {
        scale: Some(1.125),
        ..Viewport::plain(534, 900)
    };
    let (mut s, _console, _library) =
        shell(vec![Screen::Home(crate::screens::home::HomeScreen::new())]);
    s.fake_clock = Some((100.0, 1.0 / 60.0));
    named_frames(&mut s, &vp, &[], 30);
    let host = super::hosts()[2].clone();
    let offer = crate::screens::pair::Offer::Any;
    let pair = crate::screens::pair::PairScreen::new(&host, "deck", offer);
    s.push_screen(Screen::Pair(pair));
    let title = s.stack.last().unwrap().view().title();
    let x = s.ui.edge(1.125) as f32;
    let mut shapes = Vec::new();
    loop {
        let moving = !matches!(s.motion, crate::shell::Motion::None);
        let runs = named_frames(&mut s, &vp, &[], 0);
        let at = |r: &Run| [r.x0, r.y0, r.x1, r.y1].map(|v| v.round() as i32);
        let title_at = (runs.iter())
            .filter(|r| title.contains(r.text.trim()) && (r.x0 - x).abs() < 2.0)
            .map(at)
            .collect::<Vec<_>>();
        let chip_at = (runs.iter())
            .filter(|r| r.text.contains("Xbox"))
            .map(at)
            .collect::<Vec<_>>();
        shapes.push((title_at, chip_at));
        if !moving {
            break;
        }
    }
    assert!(shapes.len() > 2, "the push draws: {shapes:?}");
    assert!(
        shapes
            .iter()
            .all(|s| *s == shapes[shapes.len() - 1] && s.1.len() == 1),
        "the title's and the chip's name's boxes over the push: {shapes:?}"
    );
}
