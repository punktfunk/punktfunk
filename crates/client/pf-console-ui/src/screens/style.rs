//! How the console looks and sounds: one card per sound font, then one per palette, its field in
//! miniature. Reached from the Background and the Menu sounds rows, each at its own part.
//!
//! OK writes `ui_palette` or `menu_sounds` and saves. The shell recompiles the field on the next
//! frame, so a picked palette shows behind the cards. A step to a sound card plays in that
//! card's font. [`mod@view`] is what it looks like.

use crate::glyphs::{Hint, HintKey};
use crate::palette::PALETTES;
use crate::screens::{Ctx, Outbox, ScreenState};
use pf_client_core::menu_nav::MenuPulse;
use pf_client_core::menu_sound::Font;
use pf_l10n::{client, console};
use std::borrow::Cow;

mod view;

/// One of the screen's two groups of cards.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    Sounds,
    Background,
}

pub(crate) struct StyleScreen {
    /// Where it opens.
    part: Part,
    /// The card with focus.
    on: Option<Card>,
}

/// A card: a font, or a palette by its place in [`PALETTES`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Card {
    Sound(Font),
    Palette(usize),
}

pub(crate) enum Msg {
    /// Focus came to it.
    On(Card),
    Pick(Card),
}

impl StyleScreen {
    pub(crate) fn at(part: Part) -> StyleScreen {
        StyleScreen { part, on: None }
    }
}

/// What a font is called.
pub(crate) fn font_name(font: Font) -> &'static str {
    match font {
        Font::Original => client::player_menu_sounds_original(),
        Font::Click => client::player_menu_sounds_click(),
        Font::Tape => client::player_menu_sounds_tape(),
        Font::Chimes => client::player_menu_sounds_chimes(),
        Font::Bells => client::player_menu_sounds_bells(),
        Font::Bowls => client::player_menu_sounds_bowls(),
        Font::Nebula => client::player_menu_sounds_nebula(),
        Font::Eternal => client::player_menu_sounds_eternal(),
        Font::Signal => client::player_menu_sounds_signal(),
    }
}

impl ScreenState for StyleScreen {
    type Msg = Msg;

    fn step(&mut self, msg: Msg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let card = match msg {
            Msg::On(card) => {
                self.on = Some(card);
                fx.font = match card {
                    Card::Sound(font) => Some(font),
                    Card::Palette(_) => None,
                };
                return Some(MenuPulse::Move);
            }
            Msg::Pick(card) => card,
        };
        let changed = ctx.write(|c| {
            let (stored, id) = match card {
                Card::Sound(font) => (&mut c.settings.menu_sounds, font.id()),
                Card::Palette(i) => (&mut c.settings.ui_palette, PALETTES[i].id),
            };
            let changed = stored != id;
            *stored = id.to_string();
            changed
        });
        Some(if changed {
            MenuPulse::Confirm
        } else {
            MenuPulse::Boundary
        })
    }

    fn title(&self) -> String {
        console::console_style_title().into()
    }

    fn hints(&self, _ctx: &Ctx) -> Vec<Hint> {
        vec![
            Hint::new(HintKey::Confirm, pf_l10n::common::common_select()),
            Hint::new(HintKey::Back, pf_l10n::common::common_done()),
        ]
    }

    /// Original is silent without a controller that has a speaker, so its card says so.
    fn foot(&self, _ctx: &Ctx) -> Option<Cow<'static, str>> {
        Some(match self.on? {
            Card::Sound(Font::Original) => console::console_style_original_hint().into(),
            Card::Sound(_) => client::player_menu_sounds_hint().into(),
            Card::Palette(_) => client::player_ui_palette_hint().into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pointer::PointerKind::{self, Fling, Pan, PanStart, Press};
    use crate::screens::Nav;
    use crate::store::SettingsStore;
    use crate::testbed::Testbed;
    use crate::view::{Drawn, Hosted};
    use pf_client_core::menu_nav::{MenuDir, MenuEvent};
    use skia_safe::{Point, Rect};

    fn picker(chosen: &str) -> Testbed<Hosted<StyleScreen>> {
        let mut bed = Testbed::new(Hosted::of(StyleScreen::at(Part::Background)), &[]);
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
        let at = |bed: &mut Testbed<Hosted<StyleScreen>>, id: &str| {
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
        let across = |bed: &mut Testbed<Hosted<StyleScreen>>| {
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

    /// The sound fonts stand over the palettes, where the host plays them. A step plays in the
    /// font it lands on, a pick stores it, and a palette's card plays the font in force.
    #[test]
    fn a_sound_font_is_heard_before_it_is_picked() {
        let mut bed = Testbed::new(Hosted::of(StyleScreen::at(Part::Sounds)), &[]);
        bed.device.menu_sounds = true;
        bed.settle();
        assert_eq!(bed.focus().as_deref(), Some("sound-original"));
        assert_eq!(bed.spoken().as_deref(), Some("Original, selected"));
        let foot = |bed: &mut Testbed<Hosted<StyleScreen>>| bed.with(|s, ctx, _| s.foot(ctx));
        let silent = foot(&mut bed);
        assert_eq!(bed.go(MenuDir::Right), Some(MenuPulse::Move));
        assert_eq!(bed.fx.font.take(), Some(Font::Click));
        assert_ne!(foot(&mut bed), silent);
        assert_eq!(
            bed.store.load().menu_sounds,
            "original",
            "heard, not picked"
        );
        assert_eq!(bed.pad(MenuEvent::Confirm), Some(MenuPulse::Confirm));
        assert_eq!(bed.store.load().menu_sounds, "click");
        assert_eq!(bed.pad(MenuEvent::Confirm), Some(MenuPulse::Boundary));
        bed.go(MenuDir::Down);
        assert_eq!(bed.fx.font.take(), Some(Font::Bowls), "the card under it");
        // The ninth font stands alone in the last row, on the way down or not.
        while bed.focus().is_some_and(|id| id.starts_with("sound-")) {
            bed.go(MenuDir::Down);
        }
        assert!(PALETTES
            .iter()
            .any(|p| Some(p.id) == bed.focus().as_deref()));
        assert_eq!(
            bed.fx.font.take(),
            None,
            "a palette plays the font in force"
        );
        assert_eq!(bed.settings.ui_palette, "violet");
    }

    /// A theme that the desktop sets leaves no palette to pick, and a host without sound no font.
    #[test]
    fn each_part_shows_only_where_it_does_something() {
        let mut bed = picker("violet");
        assert_eq!(bed.with(|s, ctx, _| s.props(ctx).font), None);
        bed.device.menu_sounds = true;
        assert_eq!(
            bed.with(|s, ctx, _| s.props(ctx).font),
            Some(Font::Original)
        );
        assert!(bed.with(|s, ctx, _| s.props(ctx).palette.is_some()));
    }
}
