//! A sentence names a button as the pad in hand engraves it, or as the hint bar draws the key.

use super::*;
use crate::glyphs::GlyphStyle;
use crate::screens::Ctx;
use crate::theme::{Fonts, Frame};
use crate::view::Hosted;
use pf_l10n::console as c;
use punktfunk_core::config::GamepadPref;
use skia_safe::{Canvas, Rect};

/// `f` with a context whose frame's legend is `glyphs`.
fn with_legend<R>(glyphs: GlyphStyle, f: impl FnOnce(&mut Ctx) -> R) -> R {
    let mut settings = pf_client_core::trust::Settings::default();
    let lib = crate::library::LibraryShared::default();
    let ui = Frame {
        glyphs,
        ..Frame::default()
    };
    f(&mut Ctx {
        ui: &ui,
        ..Ctx::test(&mut settings, &lib)
    })
}

/// The text `draw` puts down on a 1280×800 page, through [`with_legend`].
fn drawn(glyphs: GlyphStyle, draw: impl FnOnce(&Canvas, Rect, &Fonts, &mut Ctx)) -> Vec<String> {
    let fonts = crate::theme::build_fonts().unwrap();
    let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
    crate::textprobe::begin();
    with_legend(glyphs, |ctx| {
        draw(surface.canvas(), Rect::from_wh(1280.0, 800.0), &fonts, ctx)
    });
    crate::textprobe::end()
        .into_iter()
        .map(|r| r.text)
        .collect()
}

/// The test ends on the east button: a Switch Pro pad engraves it A, a DualSense draws a circle.
#[test]
fn the_input_test_names_the_button_it_ends_on() {
    use crate::screens::ScreenState;
    for (pref, name) in [
        (GamepadPref::SwitchPro, "A"),
        (GamepadPref::DualSense, "Circle"),
        (GamepadPref::XboxOne, "B"),
    ] {
        // The pad under test decides, whatever drives the legend.
        let test = crate::screens::input_test::InputTestScreen::new("7", pref);
        let said = with_legend(GlyphStyle::Keyboard, |ctx| test.title_line(ctx));
        let line = c::console_pad_test_finish_hold(name);
        assert!(
            said.as_ref().is_some_and(|t| t.contains(&line)),
            "{pref:?}: {said:?}"
        );
    }
}

/// The last pressed button reads as the drawing labels it; one it does not label keeps its id.
#[test]
fn the_input_test_names_the_last_pressed_button_as_engraved() {
    for (pref, pressed, name) in [
        (GamepadPref::SwitchPro, "B", "A"),
        (GamepadPref::SwitchPro, "X", "Y"),
        (GamepadPref::SwitchPro, "LB", "LB"),
        (GamepadPref::XboxOne, "B", "B"),
        (GamepadPref::DualSense, "B", "B"),
    ] {
        let text = drawn(GlyphStyle::Letters, |canvas, page, fonts, ctx| {
            let test = crate::screens::input_test::InputTestScreen::new("7", pref);
            let mut test = crate::view::Hosted::of(test);
            let state = crate::model::PadTestState {
                held: vec![pressed.into()],
                ..Default::default()
            };
            let read = crate::screens::input_test::Frame(Some(state));
            test.tell(read, ctx, &mut Default::default());
            test.render(canvas, page, 1.0, 0.0, fonts, ctx);
        });
        let line = c::console_pad_test_last_pressed(name);
        assert!(text.contains(&line), "{pref:?} {pressed}: {text:?}");
    }
}

/// A settings hint names the confirm button as the hint bar draws it.
#[test]
fn a_settings_hint_names_the_confirm_button_in_the_legend() {
    use crate::screens::settings::rows::{detail, RowId};
    for (glyphs, name) in [
        (GlyphStyle::Shapes, "Cross"),
        (GlyphStyle::Nintendo, "A"),
        (GlyphStyle::Keyboard, "Enter"),
        (GlyphStyle::Remote, "OK"),
        (GlyphStyle::Letters, "A"),
    ] {
        let shown = with_legend(glyphs, |ctx| detail(RowId::AdvancedChanged, ctx));
        assert_eq!(
            shown,
            c::console_prefs_advanced_changed_hint(name),
            "{glyphs:?}"
        );
    }
}

/// The ring editor's lead and an empty slot's line name the buttons as the hint bar draws them.
#[test]
fn the_ring_editor_names_its_buttons_in_the_legend() {
    for (glyphs, confirm, lift) in [
        (GlyphStyle::Nintendo, "A", "Y"),
        (GlyphStyle::Shapes, "Cross", "Triangle"),
        (GlyphStyle::Letters, "A", "Y"),
    ] {
        let text = drawn(glyphs, |canvas, page, fonts, ctx| {
            ctx.settings.overlay_actions =
                r#"{"v":2,"ring":[null,"stats","mic","keyboard","guide","qam"]}"#.into();
            let editor = crate::screens::ring_editor::RingEditorScreen::new(Default::default());
            Hosted::of(editor).render(canvas, page, 1.0, 0.0, fonts, ctx);
        });
        let lead = c::console_ring_editor_hint(confirm, lift);
        assert!(text.contains(&lead), "{glyphs:?}: {text:?}");
        let empty = c::console_ring_slot_empty_edit(confirm);
        assert!(text.contains(&empty), "{glyphs:?}: {text:?}");
    }
}

/// A page ends over the legend. A phone has no Back button, so Back stands there to tap, and a remote's
/// legend is empty and leaves its room to the page.
#[test]
fn a_page_ends_over_back_on_a_phone() {
    let foot = |tv: bool| {
        let d = Dump::blind((1280, 800), Some(1.0));
        let mut surface = d.surface();
        let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
        s.device.platform = crate::platform::Platform::Apple;
        s.device.tv = tv;
        let fonts = crate::theme::test_fonts(&[]);
        for _ in 0..3 {
            s.render_in(surface.canvas(), &d.viewport(), &fonts, None, None, &[]);
        }
        assert_eq!(s.glyphs, GlyphStyle::Remote);
        let page = s.stack[0].view().scope();
        800.0 - f64::from(s.picture.room(page).expect("Home stands").bottom)
    };
    assert_eq!(foot(false), BOTTOM_BAND);
    assert_eq!(foot(true), crate::theme::EDGE_INSET);
}

/// A pad sends its buttons by their place. A Nintendo pad's A is its east button, which an
/// Xbox pad calls B: the console confirms on it, and goes back on the south one.
#[test]
fn a_nintendo_pad_is_read_by_its_letters() {
    use MenuEvent::{Back, Confirm, JumpBack, Secondary, Tertiary};
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    let sent = [Confirm, Back, Secondary, Tertiary, JumpBack];
    for (kind, read) in [
        (
            GamepadPref::SwitchPro,
            [Back, Confirm, Tertiary, Secondary, JumpBack],
        ),
        (
            GamepadPref::Switch2GameCube,
            [Back, Confirm, Tertiary, Secondary, JumpBack],
        ),
        (GamepadPref::XboxOne, sent),
        (GamepadPref::DualSense, sent),
    ] {
        s.pad_kind = Some(kind);
        assert_eq!(sent.map(|ev| s.by_letters(ev)), read, "{kind:?}");
    }
    s.pad_kind = None;
    assert_eq!(sent.map(|ev| s.by_letters(ev)), sent, "no pad");
}

/// The legend and the reading come from the one family: the button the legend names for
/// Confirm is the one that confirms.
#[test]
fn the_console_confirms_on_the_button_its_legend_names() {
    let (mut s, _console, _library) = shell(vec![Screen::Home(HomeScreen::new())]);
    let d = Dump::blind((1280, 800), Some(1.0));
    let mut surface = d.surface();
    let fonts = crate::theme::test_fonts(&[]);
    let kind = Some(GamepadPref::SwitchPro);
    s.note_input_source(crate::console::InputSource::Pad);
    s.render_in(
        surface.canvas(),
        &d.viewport(),
        &fonts,
        Some("Pad"),
        kind,
        &[],
    );
    assert_eq!(s.glyphs, GlyphStyle::Nintendo);
    let named = crate::glyphs::button_name(crate::glyphs::HintKey::Confirm, s.glyphs);
    assert_eq!(named, "A");
    // The pad's A is east, and sends Back.
    assert_eq!(s.by_letters(MenuEvent::Back), MenuEvent::Confirm);
}
