//! Pin a preset onto saved hosts as extra connect cards
//! (`KnownHost::pinned_presets`). Reached from the settings Presets section.
//!
//! A toggle emits [`ConsoleCmd::SetPin`]; pinned/off is read back from the
//! host rows, never stored here. Binding is the sibling (`bind_preset.rs`):
//! that changes what the primary tile does; this adds a card.

use crate::glyphs::{Hint, HintKey};
use crate::model::ConsoleCmd;
use crate::pointer::Pointer;
use crate::screens::{Ctx, Outbox, ScreenView};
use crate::theme::{Fonts, Tone, Type};
use crate::widgets::{ListMsg, MenuList, RowSpec, FOOT_DETAIL_H};
use pf_client_core::menu_nav::{MenuEvent, MenuPulse};
use skia_safe::{Canvas, Rect};

/// The widest the line in place of an empty list runs, as a share of the screen's width. The
/// notice's share, 0.66, sets the line a fraction of a pixel aside and wraps it elsewhere.
const EMPTY_SHARE: f64 = 0.7;

pub(crate) struct PinHostsScreen {
    preset_id: String,
    preset_name: String,
    list: MenuList,
}

/// Saved hosts, primary tiles only: a pinned card is this screen's output, not a row.
fn host_indices(ctx: &Ctx) -> Vec<usize> {
    ctx.hosts
        .iter()
        .enumerate()
        .filter(|(_, h)| h.saved && h.pin.is_none())
        .map(|(i, _)| i)
        .collect()
}

impl PinHostsScreen {
    pub(crate) fn new(preset_id: String, preset_name: String) -> PinHostsScreen {
        PinHostsScreen {
            preset_id,
            preset_name,
            list: MenuList::new(),
        }
    }

    pub(crate) fn preset_name(&self) -> &str {
        &self.preset_name
    }

    /// Read from the model — the pinned card's row is the state, so the toggle cannot
    /// disagree with the carousel.
    fn pinned(&self, ctx: &Ctx, host_idx: usize) -> bool {
        // The host key, not the address: two OS installs of a dual-boot box are two hosts
        // at one address.
        let key = ctx.hosts[host_idx].host_key();
        ctx.hosts
            .iter()
            .any(|r| r.host_key() == key && r.pin.as_ref().is_some_and(|p| p.id == self.preset_id))
    }

    /// Shared by pad and pointer. Left unpins, right pins, A flips; already-in-state is a thud.
    fn toggle(
        &mut self,
        msg: ListMsg,
        pulse: Option<MenuPulse>,
        indices: &[usize],
        ctx: &mut Ctx,
        fx: &mut Outbox,
    ) -> Option<MenuPulse> {
        let Some(&host_idx) = indices.get(self.list.cursor) else {
            return pulse;
        };
        let target = match msg {
            ListMsg::Adjust(delta) => delta > 0,
            ListMsg::Activate => !self.pinned(ctx, host_idx),
            ListMsg::None => return pulse,
        };
        if self.pinned(ctx, host_idx) == target {
            return Some(MenuPulse::Boundary);
        }
        fx.cmds.push(ConsoleCmd::SetPin {
            key: ctx.hosts[host_idx].key.clone(),
            preset_id: self.preset_id.clone(),
            pin: target,
        });
        Some(MenuPulse::Toggle(target))
    }
}

impl ScreenView for PinHostsScreen {
    fn menu(&mut self, ev: MenuEvent, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        if ev == MenuEvent::Back {
            fx.pop();
            return None;
        }
        let indices = host_indices(ctx);
        let (msg, pulse) = self.list.menu(ev, indices.len());
        self.toggle(msg, pulse, &indices, ctx, fx)
    }

    fn pointer(&mut self, p: Pointer, ctx: &mut Ctx, fx: &mut Outbox) -> bool {
        let indices = host_indices(ctx);
        let Some((msg, pulse)) = self.list.taken(p, indices.len()) else {
            return false;
        };
        fx.cue = self.toggle(msg, pulse, &indices, ctx, fx);
        true
    }

    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        let done = Hint::new(HintKey::Back, pf_l10n::common::common_done());
        if host_indices(ctx).is_empty() {
            return vec![done];
        }
        vec![
            Hint::new(HintKey::Confirm, pf_l10n::console::console_hint_pin_unpin()),
            done,
        ]
    }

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
        let indices = host_indices(ctx);
        let cx = f64::from(rect.left) + f64::from(rect.width()) / 2.0;
        if indices.is_empty() {
            let line = pf_l10n::console::console_preset_pin_empty();
            let y = f64::from(rect.top) + f64::from(rect.height()) / 2.0;
            let max_w = f64::from(rect.width()) * EMPTY_SHARE;
            let body = fonts.at(Type::BODY, k);
            body.centered(canvas, line, ui.ink(Tone::THIRD), cx, y, max_w);
            return;
        }
        let list_rect = Rect::from_ltrb(
            rect.left,
            rect.top,
            rect.right,
            rect.bottom - (FOOT_DETAIL_H * k) as f32,
        );
        let rows: Vec<RowSpec> = indices
            .iter()
            .map(|&i| {
                let h = &ctx.hosts[i];
                let pinned = self.pinned(ctx, i);
                RowSpec {
                    header: None,
                    // Two saved hosts can share a name, and a host comes or goes while this
                    // is up.
                    id: Some(h.host_key().to_string()),
                    label: h.name.clone(),
                    value: Some(if pinned {
                        pf_l10n::console::console_preset_pin_on().into()
                    } else {
                        pf_l10n::console::console_preset_pin_off().into()
                    }),
                    value_dim: !pinned,
                    caret: false,
                    adjustable: true,
                    enabled: true,
                    ..RowSpec::default()
                }
            })
            .collect();
        self.list
            .render(canvas, ui, list_rect, &rows, fonts, k, dt, true);
    }

    /// The explainer under the list, once there is a list.
    fn foot(&self, ctx: &Ctx) -> Option<std::borrow::Cow<'static, str>> {
        (!host_indices(ctx).is_empty()).then_some(pf_l10n::client::preset_pin_hint().into())
    }

    fn title(&self) -> String {
        pf_l10n::console::console_preset_pin_title(self.preset_name())
    }

    fn list(&self) -> Option<&MenuList> {
        Some(&self.list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{HostRow, PresetChip};
    use crate::screens::Outbox;
    use pf_client_core::trust::Settings;

    fn host(key: &str, saved: bool, pin: Option<&str>) -> HostRow {
        HostRow {
            saved,
            pin: pin.map(|id| PresetChip {
                id: id.into(),
                name: "Work".into(),
                accent: None,
                bitrate_kbps: None,
                host_screen: None,
            }),
            ..HostRow::fixture(key, key)
        }
    }

    #[test]
    fn toggling_sends_set_pin_for_the_focused_host() {
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let hosts = [host("aa", true, None), host("bb", true, None)];
        let mut ctx = Ctx {
            hosts: &hosts,
            ..Ctx::test(&mut settings, &library)
        };
        let mut s = PinHostsScreen::new("p1".into(), "Work".into());
        let mut fx = Outbox::default();
        let pulse = s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert_eq!(pulse, Some(MenuPulse::Toggle(true)));
        assert_eq!(
            fx.cmds,
            vec![ConsoleCmd::SetPin {
                key: "aa".into(),
                preset_id: "p1".into(),
                pin: true,
            }]
        );

        // Left on an unpinned host is already off: boundary, no command.
        let mut fx = Outbox::default();
        let pulse = s.menu(
            MenuEvent::Move(pf_client_core::menu_nav::MenuDir::Left),
            &mut ctx,
            &mut fx,
        );
        assert!(fx.cmds.is_empty());
        assert!(matches!(pulse, Some(MenuPulse::Boundary)));
    }

    #[test]
    fn state_reads_from_the_models_pinned_rows() {
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        // Primary "aa" plus a pinned-card row for p1: Confirm on the primary unpins.
        let hosts = [host("aa", true, None), host("aa\0p1", true, Some("p1"))];
        let mut ctx = Ctx {
            hosts: &hosts,
            ..Ctx::test(&mut settings, &library)
        };
        let mut s = PinHostsScreen::new("p1".into(), "Work".into());
        assert_eq!(host_indices(&ctx).len(), 1);
        let mut fx = Outbox::default();
        s.menu(MenuEvent::Confirm, &mut ctx, &mut fx);
        assert_eq!(
            fx.cmds,
            vec![ConsoleCmd::SetPin {
                key: "aa".into(),
                preset_id: "p1".into(),
                pin: false,
            }]
        );
    }
}
