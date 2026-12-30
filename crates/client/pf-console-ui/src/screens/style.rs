//! How the console looks, and how its menus sound: a page for each, reached from the Background and
//! the Menu sounds rows.
//!
//! The console wears the background in focus for as long as focus is on it, and plays the font in
//! focus. OK writes `ui_palette` or `menu_sounds` and saves. [`mod@view`] is what they look like.

use crate::glyphs::{Hint, HintKey};
use crate::palette::PALETTES;
use crate::screens::{Ctx, Outbox, ScreenState};
use pf_client_core::menu_nav::MenuPulse;
use pf_client_core::menu_sound::Font;
use pf_l10n::{client, common};
use std::cell::Cell;

mod view;

/// Which of the two pages it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    Sounds,
    Background,
}

pub(crate) struct StyleScreen {
    part: Part,
    /// The font with focus.
    font: Option<Font>,
    /// The stored background, while the console wears another one that has focus.
    stored: Option<String>,
    /// How strong the last frame drew the page, 0–1. It goes once that falls.
    strength: Cell<f32>,
}

/// What a person can pick: a font, or a palette by its place in [`PALETTES`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Card {
    Sound(Font),
    Palette(usize),
}

pub(crate) enum Msg {
    /// Focus came to it.
    On(Card),
    /// Focus is on no background any more.
    Off,
    Leave,
    Pick(Card),
}

impl StyleScreen {
    pub(crate) fn at(part: Part) -> StyleScreen {
        StyleScreen {
            part,
            font: None,
            stored: None,
            strength: Cell::default(),
        }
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
            Msg::On(Card::Sound(font)) => {
                self.font = Some(font);
                fx.font = self.font;
                return Some(MenuPulse::Move);
            }
            // Only the settings in memory change: every write reads the stored ones again first.
            Msg::On(Card::Palette(i)) => {
                let worn = std::mem::replace(&mut ctx.settings.ui_palette, PALETTES[i].id.into());
                self.stored.get_or_insert(worn);
                return Some(MenuPulse::Move);
            }
            Msg::Off => {
                self.stored = None;
                ctx.settings.ui_palette = ctx.store.load().ui_palette;
                return None;
            }
            // Under Reduce Motion no frame draws the page as it goes, so it says so itself.
            Msg::Leave => {
                self.step(Msg::Off, ctx, fx);
                fx.pop();
                return None;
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
        // What the console wears is stored now.
        self.stored = None;
        Some(match changed {
            true => MenuPulse::Confirm,
            false => MenuPulse::Boundary,
        })
    }

    fn title(&self) -> String {
        match self.part {
            Part::Sounds => client::player_menu_sounds().into(),
            Part::Background => client::player_ui_palette().into(),
        }
    }

    fn title_icon(&self) -> Option<&'static str> {
        Some(match self.part {
            Part::Sounds => "volume-2",
            Part::Background => "palette",
        })
    }

    fn title_line(&self, _ctx: &Ctx) -> Option<String> {
        (self.part == Part::Background).then(|| client::player_ui_palette_hint().into())
    }

    fn hints(&self, _ctx: &Ctx) -> Vec<Hint> {
        vec![
            Hint::new(HintKey::Confirm, common::common_choose()),
            Hint::new(HintKey::Back, common::common_back()),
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

    type Bed = Testbed<Hosted<StyleScreen>>;

    fn picker(chosen: &str) -> Bed {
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

    /// The console wears each background as focus comes to it, dark or pale, and the store keeps the
    /// one that was picked. Another setting that is saved meanwhile does not take it along.
    #[test]
    fn the_console_wears_the_background_in_focus() {
        let mut bed = picker("violet");
        let mut worn = Vec::new();
        for i in 0..PALETTES.len() {
            // Along a row, and from its end to the start of the next one.
            bed.with(|s, ctx, fx| s.tell(Msg::Off, ctx, fx));
            bed.with(|s, ctx, fx| s.tell(Msg::On(Card::Palette(i)), ctx, fx));
            worn.push(bed.settings.ui_palette.clone());
            assert_eq!(bed.store.load().ui_palette, "violet");
        }
        assert!(worn.iter().eq(PALETTES.iter().map(|p| p.id)));
        let (dark, pale) = PALETTES.split_at(20);
        assert!(pale.len() == 16 && pale.iter().all(|p| p.light));
        assert!(dark.iter().all(|p| !p.light), "the dark ones come first");
        bed.with(|_, ctx, _| {
            ctx.write(|c| {
                c.settings.reduce_motion = true;
                true
            })
        });
        assert_eq!(bed.store.load().ui_palette, "violet");
    }

    /// A step right wears the next one, and the check stays on the stored one until OK.
    #[test]
    fn a_step_wears_the_next_background_and_keeps_the_check() {
        let mut bed = picker("violet");
        bed.go(MenuDir::Right);
        bed.frames(1);
        assert_eq!(bed.settings.ui_palette, PALETTES[1].id);
        assert_eq!(
            bed.spoken().as_deref(),
            Some(&*format!("{}, dark", (PALETTES[1].name)()))
        );
        bed.go(MenuDir::Left);
        assert_eq!(bed.spoken().as_deref(), Some("Violet, dark, selected"));
    }

    /// A finger focuses a card and then picks it. It takes the grid along 1:1.
    #[test]
    fn a_finger_picks_a_card_with_its_second_press() {
        let mut bed = picker("violet");
        bed.rect.bottom = 480.0;
        bed.settle();
        let at = |bed: &mut Bed, id: &str| {
            let r = bed.place(id);
            Point::new(r.center_x(), r.center_y())
        };
        for chosen in ["violet", "oled"] {
            let card = at(&mut bed, "oled");
            bed.point(card, Press);
            assert_eq!(bed.focus().as_deref(), Some("oled"));
            assert_eq!(bed.store.load().ui_palette, chosen);
            assert_eq!(bed.settings.ui_palette, "oled", "the console wears it");
        }
        let from = at(&mut bed, "oled");
        let dy = -90.0;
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

    /// As many across as fit, six at most and two at least, and focus stays on its own as they
    /// regroup.
    #[test]
    fn a_narrower_console_regroups_the_cards() {
        let mut bed = picker("graphite");
        bed.go(MenuDir::Left);
        let on = bed.focus();
        let across = |bed: &mut Bed| {
            let top = bed.place(PALETTES[0].id).top;
            let beside = PALETTES.iter().filter(|p| bed.place(p.id).top == top);
            beside.count()
        };
        for (wide, cols) in [(1280.0, 6), (800.0, 4), (390.0, 2)] {
            bed.rect = Rect::from_xywh(0.0, 0.0, wide, 800.0);
            bed.settle();
            assert_eq!(across(&mut bed), cols, "{wide}");
            assert_eq!(bed.focus(), on);
        }
    }

    /// The directions alone reach every background and lead back to the first.
    #[test]
    fn directions_reach_every_background() {
        let mut bed = picker(PALETTES[0].id);
        let mut seen = Vec::new();
        for line in 0..PALETTES.len() / 6 {
            for _ in 0..6 {
                seen.extend(bed.focus());
                bed.go(if line % 2 == 0 {
                    MenuDir::Right
                } else {
                    MenuDir::Left
                });
            }
            bed.go(MenuDir::Down);
        }
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), PALETTES.len());
        (0..PALETTES.len() / 6).for_each(|_| _ = bed.go(MenuDir::Up));
        assert_eq!(bed.focus().as_deref(), Some(PALETTES[0].id));
    }

    /// A step plays in the font it lands on, and a pick stores it.
    #[test]
    fn a_sound_font_is_heard_before_it_is_picked() {
        let mut bed = Testbed::new(Hosted::of(StyleScreen::at(Part::Sounds)), &[]);
        bed.settle();
        assert_eq!(bed.focus().as_deref(), Some("sound-original"));
        assert_eq!(bed.spoken().as_deref(), Some("Original, selected"));
        assert_eq!(bed.go(MenuDir::Down), Some(MenuPulse::Move));
        assert_eq!(bed.fx.font.take(), Some(Font::Click));
        assert_eq!(
            bed.store.load().menu_sounds,
            "original",
            "heard, not picked"
        );
        assert_eq!(bed.pad(MenuEvent::Confirm), Some(MenuPulse::Confirm));
        assert_eq!(bed.store.load().menu_sounds, "click");
        bed.frames(1);
        assert_eq!(bed.spoken().as_deref(), Some("Click, selected"));
        assert_eq!(bed.pad(MenuEvent::Confirm), Some(MenuPulse::Boundary));
        for _ in 0..Font::ALL.len() {
            bed.go(MenuDir::Down);
        }
        assert_eq!(bed.fx.font.take(), Font::ALL.last().copied());
        assert_eq!(bed.settings.ui_palette, "violet");
        bed.pad(MenuEvent::Back);
        assert!(matches!(bed.fx.nav, Some(Nav::Pop)));
    }

    #[test]
    fn both_pages_move_by_the_rules() {
        let steps: [fn(&mut Bed); 6] = [
            |bed| _ = bed.go(MenuDir::Right),
            |bed| _ = bed.go(MenuDir::Down),
            |bed| _ = bed.go(MenuDir::Down),
            |bed| _ = bed.go(MenuDir::Down),
            |bed| _ = bed.go(MenuDir::Left),
            |bed| _ = bed.go(MenuDir::Up),
        ];
        for part in [Part::Background, Part::Sounds] {
            let bed = || Testbed::new(Hosted::of(StyleScreen::at(part)), &[]);
            Testbed::walk(bed, 120, &steps);
        }
    }
}
