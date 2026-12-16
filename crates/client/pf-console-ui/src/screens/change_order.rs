//! Change order (design §3.4), raised from a controller's menu: every controller presses a
//! button in turn, and the order they press in becomes the player numbers. The pad worker runs
//! it and publishes the number it waits on ([`PadInfo::waits_on`]); this screen draws that and
//! never sees a controller's first press, which the worker keeps from the menu.
//!
//! The shell starts Change order while this screen is on top, and keeps the old order when the
//! screen leaves any way but OK. A stream that starts ends it in the worker, and the screen
//! closes ([`ChangeOrderScreen::ended`]).

use crate::glyphs::{Hint, HintKey};
use crate::model::ConsoleCmd;
use crate::pointer::Pointer;
use crate::screens::players::PadAction;
use crate::screens::{Ctx, Outbox, ScreenView};
use crate::theme::{space, Fonts, Tone, Type};
use crate::widgets::notice::{self, Lead, Notice, Stand};
use crate::widgets::{open_tag, tag, Tag, TAG_ON_CARD};
use pf_client_core::menu_nav::{MenuEvent, MenuPulse, PadInfo};
use skia_safe::{Canvas, Rect};

/// The widest a player's place in the row runs, dp: its tag over its controller's name.
const SLOT_W: f64 = 150.0;

pub(crate) struct ChangeOrderScreen {
    /// The worker published a wait: its end without OK closes the screen.
    seen: bool,
}

/// The number Change order waits on, as the pad list carries it.
fn waits_on(pads: &[PadInfo]) -> Option<u8> {
    pads.iter().find_map(|p| p.waits_on)
}

/// The controllers in use, in number order: `(number, name)`.
fn players(pads: &[PadInfo]) -> Vec<(u8, &str)> {
    let mut out: Vec<(u8, &str)> = (pads.iter())
        .filter(|p| p.held.is_none())
        .filter_map(|p| Some((p.number?, p.name.as_str())))
        .collect();
    out.sort_by_key(|p| p.0);
    out
}

impl ChangeOrderScreen {
    pub(crate) fn new() -> ChangeOrderScreen {
        ChangeOrderScreen { seen: false }
    }

    /// The shell's check each frame: true once the worker ended Change order without OK.
    pub(crate) fn ended(&mut self, pads: &[PadInfo]) -> bool {
        let waits = waits_on(pads).is_some();
        let ended = self.seen && !waits;
        self.seen |= waits;
        ended
    }

    fn command(action: PadAction) -> ConsoleCmd {
        ConsoleCmd::PadAction {
            action: action.id().to_string(),
            pad_key: String::new(),
            pad: String::new(),
            to: None,
        }
    }

    /// The title and the line: the number it waits on, or that everyone has one. Before the
    /// worker's first answer nobody has pressed, so it waits on Player 1.
    fn copy(pads: &[PadInfo]) -> (String, &'static str) {
        use pf_l10n::console as c;
        let waits = waits_on(pads).unwrap_or(1);
        if usize::from(waits) > players(pads).len() {
            (c::console_change_order_all_in().into(), "")
        } else {
            (
                c::console_pad_player(waits),
                c::console_change_order_prompt(),
            )
        }
    }
}

impl ScreenView for ChangeOrderScreen {
    /// OK keeps the order as pressed; Back leaves, and the shell keeps the old one.
    fn menu(&mut self, ev: MenuEvent, _ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        match ev {
            MenuEvent::Confirm => {
                fx.cmds.push(Self::command(PadAction::OrderDone));
                fx.pop();
                Some(MenuPulse::Confirm)
            }
            MenuEvent::Back => {
                fx.pop();
                None
            }
            _ => None,
        }
    }

    fn pointer(&mut self, _p: Pointer, _ctx: &mut Ctx, _fx: &mut Outbox) -> bool {
        true
    }

    fn hints(&self, _ctx: &Ctx) -> Vec<Hint> {
        vec![
            Hint::new(HintKey::Confirm, pf_l10n::common::common_done()),
            Hint::new(HintKey::Back, pf_l10n::console::console_change_order_keep()),
        ]
    }

    /// The notice, then a row of places under it, one per controller in use: a tag with its
    /// controller's name once it pressed, the dashed place before.
    fn render(
        &mut self,
        canvas: &Canvas,
        rect: Rect,
        k: f64,
        _dt: f64,
        fonts: &Fonts,
        ctx: &mut Ctx,
    ) {
        let ui = ctx.ui;
        let (title, line) = Self::copy(ctx.pads);
        let n = Notice {
            lead: Lead::None,
            title: &title,
            line,
            buttons: &[],
        };
        let width = f64::from(rect.width());
        let copy_h = notice::height(fonts, ui, &n, Stand::Region, width, k);
        let name = fonts.at(Type::CAPTION, k);
        let side = TAG_ON_CARD * k;
        let row_h = side + space::MARK_GAP * k + name.size();
        let gap = space::CARD_GAP * k;
        let block = copy_h + gap + row_h;
        let top = (f64::from(rect.center_y()) - block / 2.0).max(f64::from(rect.top));
        let area = Rect::from_ltrb(rect.left, top as f32, rect.right, (top + copy_h) as f32);
        notice::draw(canvas, ui, fonts, &n, Stand::Region, area, k, ctx.t);

        let players = players(ctx.pads);
        let waits = waits_on(ctx.pads).unwrap_or(1);
        let slot = (SLOT_W * k).min(width / players.len().max(1) as f64);
        let cx = f64::from(rect.center_x());
        let row_top = top + copy_h + gap;
        let ink = ui.ink(Tone::SECOND);
        for (i, (number, label)) in players.iter().enumerate() {
            let mid = cx + slot * (i as f64 + 0.5 - players.len() as f64 / 2.0);
            let square = Rect::from_xywh(
                (mid - side / 2.0) as f32,
                row_top as f32,
                side as f32,
                side as f32,
            );
            if *number >= waits {
                open_tag(canvas, ui, square, k);
                continue;
            }
            tag(canvas, ui, fonts, Tag::player(*number), square);
            let max_w = slot - space::MARK_GAP * k;
            let x = mid - f64::from(name.measure(label)).min(max_w) / 2.0;
            let baseline = row_top + side + space::MARK_GAP * k + name.size();
            name.draw_clipped(canvas, label, x, baseline, ink, max_w);
        }
    }

    fn title(&self) -> String {
        String::new()
    }

    fn announcement(&self, ctx: &Ctx) -> Option<String> {
        let (title, line) = Self::copy(ctx.pads);
        Some(match line {
            "" => title,
            line => format!("{title}, {line}"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screens::Nav;
    use pf_client_core::trust::Settings;

    fn player(name: &str, number: u8, waits_on: Option<u8>) -> PadInfo {
        PadInfo {
            name: name.into(),
            number: Some(number),
            forwarded: true,
            waits_on,
            ..Default::default()
        }
    }

    /// The title names the number it waits on, Player 1 before the worker answers, and says
    /// everyone has one once each controller pressed.
    #[test]
    fn the_title_follows_the_wait() {
        let pads = |waits| [player("A", 1, waits), player("B", 2, waits)];
        let prompt = pf_l10n::console::console_change_order_prompt();
        assert_eq!(ChangeOrderScreen::copy(&pads(None)).0, "Player 1");
        assert_eq!(
            ChangeOrderScreen::copy(&pads(Some(2))),
            ("Player 2".to_string(), prompt)
        );
        let (title, line) = ChangeOrderScreen::copy(&pads(Some(3)));
        assert_eq!(title, pf_l10n::console::console_change_order_all_in());
        assert!(line.is_empty());
    }

    /// OK asks the worker to keep the order as pressed, then leaves. Back only leaves: the
    /// shell keeps the old order. A move does nothing.
    #[test]
    fn ok_keeps_the_order_and_back_only_leaves() {
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let mut ctx = Ctx::test(&mut settings, &library);
        let mut s = ChangeOrderScreen::new();
        let mut fx = Outbox::default();
        s.menu(
            MenuEvent::Move(pf_client_core::menu_nav::MenuDir::Left),
            &mut ctx,
            &mut fx,
        );
        assert!(fx.cmds.is_empty() && fx.nav.is_none());
        s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert_eq!(fx.cmds, [ChangeOrderScreen::command(PadAction::OrderDone)]);
        assert!(matches!(fx.nav, Some(Nav::Pop)));
        let mut fx = Outbox::default();
        s.menu(MenuEvent::Back, &mut ctx, &mut fx);
        assert!(fx.cmds.is_empty() && matches!(fx.nav, Some(Nav::Pop)));
    }

    /// The screen ends once the worker published a wait and then none: not before the first.
    #[test]
    fn the_workers_end_closes_the_screen() {
        let mut s = ChangeOrderScreen::new();
        assert!(!s.ended(&[player("A", 1, None)]), "no answer yet");
        assert!(!s.ended(&[player("A", 1, Some(1))]));
        assert!(s.ended(&[player("A", 1, None)]));
    }
}
