//! A sentence names a button as the pad in hand engraves it, or as the hint bar draws the key.

use crate::glyphs::GlyphStyle;
use crate::screens::{Ctx, ScreenView};
use crate::theme::{Fonts, Frame};
use pf_client_core::menu_nav::PadInfo;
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

/// The test ends on the wire's B: a Switch Pro pad engraves it A, a DualSense draws a circle.
#[test]
fn the_input_test_names_the_button_it_ends_on() {
    for (pref, name) in [
        (GamepadPref::SwitchPro, "A"),
        (GamepadPref::DualSense, "Circle"),
        (GamepadPref::XboxOne, "B"),
    ] {
        // The pad under test decides, whatever drives the legend.
        let text = drawn(GlyphStyle::Keyboard, |canvas, page, fonts, ctx| {
            let test = crate::screens::input_test::InputTestScreen::new("7", pref);
            crate::view::Hosted::of(test).render(canvas, page, 1.0, 0.0, fonts, ctx);
        });
        let line = c::console_pad_test_finish_hold(name);
        assert!(text.iter().any(|t| t.contains(&line)), "{pref:?}: {text:?}");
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

/// A pad's menu names that pad's own back button for the test it opens.
#[test]
fn a_pads_menu_names_its_own_back_button() {
    let pad = PadInfo {
        name: "Pad".into(),
        key: "pad".into(),
        pref: GamepadPref::SwitchPro,
        forwarded: true,
        ..Default::default()
    };
    let rows = vec![crate::screens::pad_menu::Row::Test];
    let menu = crate::screens::pad_menu::PadMenuScreen::new(&pad, rows);
    let note = with_legend(GlyphStyle::Letters, |ctx| menu.note(ctx));
    let line = c::console_pad_test_finish_hold("A");
    assert!(note.contains(&line), "{note}");
}

/// A settings hint names the confirm button as the hint bar draws it.
#[test]
fn a_settings_hint_names_the_confirm_button_in_the_legend() {
    use crate::screens::settings::rows::{detail, RowId};
    for (glyphs, name) in [
        (GlyphStyle::Shapes, "Cross"),
        (GlyphStyle::Nintendo, "B"),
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
    use pf_client_core::overlay_actions::{OverlayConfig, RingPlatform};
    for (glyphs, confirm, lift) in [
        (GlyphStyle::Nintendo, "B", "X"),
        (GlyphStyle::Shapes, "Cross", "Triangle"),
        (GlyphStyle::Letters, "A", "Y"),
    ] {
        let text = drawn(glyphs, |canvas, page, fonts, ctx| {
            let mut editor =
                crate::screens::ring_editor::RingEditorScreen::new(ctx, Default::default());
            editor.render(canvas, page, 1.0, 0.0, fonts, ctx);
        });
        let lead = c::console_ring_editor_hint(confirm, lift);
        assert!(text.contains(&lead), "{glyphs:?}: {text:?}");

        let text = drawn(glyphs, |canvas, _, fonts, ctx| {
            let mut cfg = OverlayConfig::platform_default(RingPlatform::Desktop);
            cfg.ring[0] = None;
            let mut ring = crate::ring::Ring::new();
            ring.set_facts(&pf_client_core::ring::RingFacts {
                overlay_actions: cfg.to_json(),
                ..Default::default()
            });
            ring.edit_at(640.0, 400.0);
            ring.render(canvas, ctx.ui, 1280, 800, 1.0, fonts, 1.0);
        });
        let empty = c::console_ring_slot_empty_edit(confirm);
        assert!(text.contains(&empty), "{glyphs:?}: {text:?}");
    }
}
