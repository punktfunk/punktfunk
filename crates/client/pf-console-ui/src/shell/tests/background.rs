//! Background, whose swatch in focus the whole console wears.

use super::*;
use crate::screens::style::{Part, StyleScreen};

/// What is only tried on comes off again, however a player leaves: with Back, with the shoulder
/// buttons, or up into the bar.
#[test]
fn a_background_that_was_not_chosen_comes_off_on_every_way_out() {
    let fonts = crate::theme::build_fonts().unwrap();
    let d = crate::dump::Dump::blind((1280, 800), Some(1.0));
    let ways: [&[MenuEvent]; 3] = [
        &[MenuEvent::Back],
        &[MenuEvent::JumpBack],
        &[MenuEvent::Move(MenuDir::Up); 8],
    ];
    for (way, still) in ways.iter().flat_map(|way| [(*way, false), (*way, true)]) {
        let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
        s.switch_tab(Tab::Settings);
        s.push_screen(Screen::Style(Hosted::of(StyleScreen::at(Part::Background))));
        s.settings.reduce_motion = still;
        s.fake_clock = Some((0.0, 1.0 / 60.0));
        let mut surface = d.surface();
        let mut frames = |s: &mut Shell| {
            for _ in 0..40 {
                s.render_in(surface.canvas(), &d.viewport(), &fonts, None, None, &[]);
            }
        };
        frames(&mut s);
        let stored = s.store.load().ui_palette;
        s.handle_menu(MenuEvent::Move(MenuDir::Down));
        frames(&mut s);
        assert_ne!(s.settings.ui_palette, stored, "it wears the one in focus");
        for ev in way {
            s.handle_menu(*ev);
            frames(&mut s);
        }
        assert_eq!(s.settings.ui_palette, stored, "{way:?}, {still}");
        assert_eq!(s.store.load().ui_palette, stored);
    }
}

/// From a dark background to a pale one and back the words stand out from what is behind them in every
/// frame: the background and the ink turn in the same one.
#[test]
fn words_stand_out_while_the_background_changes() {
    let fonts = crate::theme::build_fonts().unwrap();
    let d = crate::dump::Dump::probe((640, 400), None);
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    s.fake_clock = Some((0.0, 1.0 / 60.0));
    let mut surface = d.surface();
    let bright = |c: skia_safe::Color4f| {
        let linear = |v: f32| ((v + 0.055) / 1.055).powf(2.4);
        0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
    };
    let mut worst = |s: &mut Shell| {
        s.render_in(surface.canvas(), &d.viewport(), &fonts, None, None, &[]);
        let page = surface.image_snapshot();
        let px = page.peek_pixels().unwrap();
        let ink = bright(s.ui.ink(crate::theme::Tone::FULL));
        // In the margin, where only the background is.
        let field = [(6, 120), (6, 200), (6, 300), (633, 200)].map(|at| px.get_color(at));
        let stand = field.map(|c| {
            let field = bright(c.into());
            (ink.max(field) + 0.05) / (ink.min(field) + 0.05)
        });
        stand.into_iter().fold(f32::MAX, f32::min)
    };
    for id in ["oled", "paper", "violet", "sky", "oled"] {
        s.settings.ui_palette = id.into();
        for frame in 0..30 {
            let ratio = worst(&mut s);
            assert!(ratio > 4.5, "{id}, frame {frame}: {ratio} to 1");
        }
    }
}
