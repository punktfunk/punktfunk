//! Background picker: one card per palette, its field in miniature. Reached from the
//! Interface section's Background row.
//!
//! OK writes `ui_palette` and saves; the shell recompiles the field on the next frame, so the
//! pick shows behind the cards. [`mod@view`] is what it looks like.

use crate::glyphs::{Hint, HintKey};
use crate::palette::PALETTES;
use crate::screens::{Ctx, Outbox, ScreenState};
use pf_client_core::menu_nav::MenuPulse;

mod view;

pub(crate) struct PaletteScreen;

/// The palette at this place in [`PALETTES`] was picked.
pub(crate) struct Pick(usize);

impl ScreenState for PaletteScreen {
    type Msg = Pick;

    fn step(&mut self, Pick(i): Pick, ctx: &mut Ctx, _: &mut Outbox) -> Option<MenuPulse> {
        let id = PALETTES[i].id;
        let changed = ctx.write(|c| {
            let changed = c.settings.ui_palette != id;
            c.settings.ui_palette = id.to_string();
            changed
        });
        Some(if changed {
            MenuPulse::Confirm
        } else {
            MenuPulse::Boundary
        })
    }

    fn title(&self) -> String {
        pf_l10n::console::console_palette_title().into()
    }

    fn hints(&self, _ctx: &Ctx) -> Vec<Hint> {
        vec![
            Hint::new(HintKey::Confirm, pf_l10n::common::common_select()),
            Hint::new(HintKey::Back, pf_l10n::common::common_done()),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pointer::PointerKind::{self, Fling, Pan, PanStart, Press};
    use crate::screens::Nav;
    use crate::store::SettingsStore;
    use crate::testbed::Testbed;
    use crate::view::Hosted;
    use pf_client_core::menu_nav::{MenuDir, MenuEvent};
    use skia_safe::{Point, Rect};

    fn picker(chosen: &str) -> Testbed<Hosted<PaletteScreen>> {
        let mut bed = Testbed::new(Hosted::of(PaletteScreen), &[]);
        bed.settings.ui_palette = chosen.into();
        bed.store.save(&bed.settings);
        bed.settle();
        bed
    }

    /// Opens on the palette in force. A pick lands in the store, the same pick is a thud.
    #[test]
    fn confirm_saves_the_focused_palette_once() {
        let mut bed = picker("graphite");
        assert_eq!(bed.focus().as_deref(), Some("graphite"));
        assert_eq!(bed.spoken().as_deref(), Some("Graphite, dark, selected"));
        assert!(matches!(
            bed.pad(MenuEvent::Confirm),
            Some(MenuPulse::Boundary)
        ));
        bed.go(MenuDir::Left);
        let next = bed.focus().unwrap();
        assert_ne!(next, "graphite");
        assert!(matches!(
            bed.pad(MenuEvent::Confirm),
            Some(MenuPulse::Confirm)
        ));
        assert_eq!(bed.store.load().ui_palette, next);
        bed.frames(1);
        assert_eq!(
            bed.focus(),
            Some(next),
            "the pick moves the check, not focus"
        );
        bed.pad(MenuEvent::Back);
        assert!(matches!(bed.fx.nav, Some(Nav::Pop)));
        let first = picker("chartreuse").focus();
        assert_eq!(first.as_deref(), Some(PALETTES[0].id), "none is in force");
    }

    /// A finger focuses a card and then picks it. It takes the grid along 1:1.
    #[test]
    fn a_finger_picks_a_card_with_its_second_press() {
        let mut bed = picker("violet");
        let at = |bed: &mut Testbed<Hosted<PaletteScreen>>, id: &str| {
            let r = bed.place(id);
            Point::new(r.center_x(), r.center_y())
        };
        for chosen in ["violet", "oled"] {
            let card = at(&mut bed, "oled");
            bed.point(card, Press);
            assert_eq!(bed.focus().as_deref(), Some("oled"));
            assert_eq!(bed.settings.ui_palette, chosen);
        }
        let from = at(&mut bed, "oled");
        let dy = -150.0;
        let drag: [PointerKind; 3] = [
            PanStart { horizontal: false },
            Pan { dx: 0.0, dy },
            Fling { vx: 0.0, vy: 0.0 },
        ];
        for kind in drag {
            bed.point(from, kind);
        }
        bed.frames(1);
        assert_eq!(at(&mut bed, "oled").y - from.y, dy as f32);
    }

    /// As many cards across as fit, two at least, and focus stays on its card as they regroup.
    #[test]
    fn a_narrower_console_regroups_the_cards() {
        let mut bed = picker("graphite");
        bed.go(MenuDir::Left);
        let on = bed.focus();
        let across = |bed: &mut Testbed<Hosted<PaletteScreen>>| {
            let top = bed.place(PALETTES[0].id).top;
            let beside = PALETTES.iter().filter(|p| bed.place(p.id).top == top);
            beside.count()
        };
        assert_eq!(across(&mut bed), 4);
        bed.rect = Rect::from_xywh(0.0, 0.0, 390.0, 800.0);
        bed.settle();
        assert_eq!(across(&mut bed), 2);
        assert_eq!(bed.focus(), on);
    }
}
