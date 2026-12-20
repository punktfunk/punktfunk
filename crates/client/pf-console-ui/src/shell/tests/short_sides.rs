//! The console in a side shorter or narrower than its screens are laid out for: what gives way
//! so that nothing is cut and nothing lies on anything.

use super::shell;
use crate::console::Viewport;
use crate::library::LibraryGame;
use crate::screens::library::LibraryScreen;
use crate::screens::Screen;
use crate::shell::{BOTTOM_BAND, TOP_BAND};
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
