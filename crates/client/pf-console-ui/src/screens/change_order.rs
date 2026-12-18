//! Change order (design §3.4), raised from a controller's menu: every controller presses a
//! button in turn, and the order they press in becomes the player numbers. The pad worker runs
//! it and publishes the number it waits on ([`PadInfo::waits_on`]); this screen draws that and
//! never sees a controller's first press, which the worker keeps from the menu.
//!
//! The shell starts Change order while this screen is on top, and keeps the old order when the
//! screen leaves any way but Done. Every other console side opens this screen while the ask
//! runs, and its Done and Back act on everyone. Two buttons under the row, Done and Keep the
//! old order, show a pad and a remote how to leave: their legend has no OK or Back. A stream
//! that starts ends Change order in the worker, and the screen closes
//! ([`ChangeOrderScreen::ended`]).

use crate::el::{El, Id, Tree};
use crate::glyphs::{Hint, HintKey};
use crate::model::ConsoleCmd;
use crate::pointer::{Pointer, PointerKind};
use crate::screens::players::PadAction;
use crate::screens::{Ctx, Outbox, ScreenView};
use crate::theme::{space, Fonts, Tone, Type};
use crate::widgets::notice::{self, Lead, Notice, Stand};
use crate::widgets::{button, button_w, open_tag, tag, Tag, BUTTON_H, TAG_ON_CARD};
use pf_client_core::menu_nav::{MenuDir, MenuEvent, MenuPulse, PadInfo};
use skia_safe::{Canvas, Rect};

/// The widest a player's place in the row runs, dp: its tag over its controller's name.
const SLOT_W: f64 = 150.0;

pub(crate) struct ChangeOrderScreen {
    /// The worker published a wait: its end without Done closes the screen.
    seen: bool,
    /// Focus is on Keep the old order, else on Done.
    keep: bool,
    tree: Tree,
}

/// Done's id in the tree, and Keep the old order's.
fn button_id(keep: bool) -> Id {
    Id::new("change_order_button", usize::from(keep))
}

/// The buttons' labels, Done first.
fn labels() -> [&'static str; 2] {
    [
        pf_l10n::common::common_done(),
        pf_l10n::console::console_change_order_keep(),
    ]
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
        ChangeOrderScreen {
            seen: false,
            keep: false,
            tree: Tree::new(),
        }
    }

    /// Where the last frame drew Keep the old order, or Done, px.
    #[cfg(test)]
    pub(crate) fn button(&self, keep: bool) -> Option<Rect> {
        self.tree.rect(button_id(keep))
    }

    /// Done keeps the order as pressed; Keep the old order only leaves, and the shell keeps the
    /// old one.
    fn act(keep: bool, fx: &mut Outbox) {
        if !keep {
            fx.cmds.push(Self::command(PadAction::OrderDone));
        }
        fx.pop();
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
    /// Left and Right move focus between the buttons and OK presses the focused one. Back
    /// leaves, and the shell keeps the old order.
    fn menu(&mut self, ev: MenuEvent, _ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        match ev {
            MenuEvent::Move(dir @ (MenuDir::Left | MenuDir::Right)) => {
                let keep = dir == MenuDir::Right;
                let moved = keep != self.keep;
                self.keep = keep;
                Some(if moved {
                    MenuPulse::Move
                } else {
                    MenuPulse::Boundary
                })
            }
            MenuEvent::Move(_) => Some(MenuPulse::Boundary),
            MenuEvent::Confirm => {
                Self::act(self.keep, fx);
                Some(MenuPulse::Confirm)
            }
            MenuEvent::Back => {
                fx.pop();
                None
            }
            _ => None,
        }
    }

    /// A pointer over a button focuses it; a press presses it. A stray tap stays here.
    fn pointer(&mut self, p: Pointer, _ctx: &mut Ctx, fx: &mut Outbox) -> bool {
        let hit = self.tree.hit(p.x as f32, p.y as f32);
        let Some(keep) = [false, true]
            .into_iter()
            .find(|&b| hit == Some(button_id(b)))
        else {
            return true;
        };
        self.keep = keep;
        if p.kind == PointerKind::Press {
            Self::act(keep, fx);
        }
        true
    }

    /// OK went down: the plate dips under the focused button.
    fn press(&mut self) {
        self.tree.press();
    }

    fn hints(&self, _ctx: &Ctx) -> Vec<Hint> {
        vec![
            Hint::new(HintKey::Confirm, pf_l10n::common::common_done()),
            Hint::new(HintKey::Back, pf_l10n::console::console_change_order_keep()),
        ]
    }

    /// The notice, a row of places under it, one per controller in use, then the buttons. A
    /// place is a tag with its controller's name once it pressed, the dashed place before.
    fn render(
        &mut self,
        canvas: &Canvas,
        rect: Rect,
        k: f64,
        dt: f64,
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
        // The row runs to the bottom of the names' line, its descent under the baseline.
        let descent = fonts
            .font(Type::CAPTION.weight, name.size())
            .metrics()
            .1
            .descent;
        let row_h = side + space::MARK_GAP * k + name.size() + f64::from(descent);
        let gap = space::CARD_GAP * k;
        let air = notice::BUTTON_AIR * k;
        let button_h = BUTTON_H * k;
        let block = copy_h + gap + row_h + air + button_h;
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

        let labels = labels();
        let widths = labels.map(|l| button_w(fonts, l, k));
        let control_gap = space::CONTROL_GAP * k;
        let mut x = width / 2.0 - (widths[0] + widths[1] + control_gap) / 2.0;
        let y = row_top + row_h + air - f64::from(rect.top);
        let mut root = El::column();
        for (i, (label, w)) in labels.into_iter().zip(widths).enumerate() {
            let r = Rect::from_xywh(x as f32, y as f32, w as f32, button_h as f32);
            let node = El::paint(move |canvas, r| button(canvas, ui, fonts, label, r, k));
            let corner = (button_h / 2.0) as f32;
            root = root.child(node.id(button_id(i == 1)).focusable(corner).place(r));
            x += w + control_gap;
        }
        let frame = self.tree.layout(root, rect);
        self.tree.set_focus(Some(button_id(self.keep)));
        self.tree.paint_focus(canvas, ui, frame, k as f32, dt);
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

    /// Focus starts on Done, and OK there asks the worker to keep the order as pressed, then
    /// leaves. Right moves focus to Keep the old order, and OK there only leaves, as Back does:
    /// the shell keeps the old order. Up moves nothing.
    #[test]
    fn ok_presses_the_focused_button_and_back_only_leaves() {
        use pf_client_core::menu_nav::MenuDir::{Right, Up};
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let mut ctx = Ctx::test(&mut settings, &library);
        let mut run = |events: &[MenuEvent]| {
            let (mut s, mut fx) = (ChangeOrderScreen::new(), Outbox::default());
            assert!(!s.keep, "focus starts on Done");
            for ev in events {
                s.menu(*ev, &mut ctx, &mut fx);
            }
            fx
        };
        let fx = run(&[MenuEvent::Move(Up)]);
        assert!(fx.cmds.is_empty() && fx.nav.is_none());
        let fx = run(&[MenuEvent::Confirm]);
        assert_eq!(fx.cmds, [ChangeOrderScreen::command(PadAction::OrderDone)]);
        assert!(matches!(fx.nav, Some(Nav::Pop)));
        for events in [
            &[MenuEvent::Move(Right), MenuEvent::Confirm][..],
            &[MenuEvent::Back],
        ] {
            let fx = run(events);
            assert!(fx.cmds.is_empty() && matches!(fx.nav, Some(Nav::Pop)));
        }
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
