//! Pin a preset onto saved hosts as extra connect cards
//! (`KnownHost::pinned_presets`). Reached from the settings Presets section.
//!
//! A toggle emits [`ConsoleCmd::SetPin`]; pinned/off is read back from the
//! host rows, never stored here. Binding is the sibling (`bind_preset.rs`):
//! that changes what the primary tile does; this adds a card.
//!
//! [`PinHosts`] is the screen's state, and [`PinHosts::step`] the one place it acts. [`view`] is
//! what it looks like.

use crate::glyphs::{Hint, HintKey};
use crate::model::{ConsoleCmd, HostRow};
use crate::screens::{Ctx, Outbox, ScreenState};
use pf_client_core::menu_nav::MenuPulse;
use std::borrow::Cow;

mod view;

pub(crate) struct PinHosts {
    preset_id: String,
    preset_name: String,
}

pub(crate) enum Msg {
    /// OK on a row: on where it is off, and off where it is on.
    Flip(usize),
    /// Left (off) or right (on) on a row.
    Set(usize, bool),
}

/// Saved hosts, primary tiles only: a pinned card is this screen's output, not a row.
fn hosts<'a>(ctx: &Ctx<'a>) -> Vec<&'a HostRow> {
    let all = ctx.hosts.iter();
    all.filter(|h| h.saved && h.pin.is_none()).collect()
}

impl PinHosts {
    pub(crate) fn new(preset_id: String, preset_name: String) -> PinHosts {
        PinHosts {
            preset_id,
            preset_name,
        }
    }

    /// Read from the model. The pinned card's row is the state, so the toggle cannot
    /// disagree with the carousel.
    fn pinned(&self, ctx: &Ctx, host: &HostRow) -> bool {
        let pins = |r: &HostRow| r.pin.as_ref().is_some_and(|p| p.id == self.preset_id);
        // The host key, not the address: two OS installs of a dual-boot box are two hosts
        // at one address.
        let mut rows = ctx.hosts.iter();
        rows.any(|r| r.host_key() == host.host_key() && pins(r))
    }
}

impl ScreenState for PinHosts {
    type Msg = Msg;

    /// A host that is already as asked is a boundary.
    fn step(&mut self, msg: Msg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let (Msg::Flip(i) | Msg::Set(i, _)) = msg;
        let host = *hosts(ctx).get(i)?;
        let pinned = self.pinned(ctx, host);
        let pin = match msg {
            Msg::Flip(_) => !pinned,
            Msg::Set(_, on) => on,
        };
        if pin == pinned {
            return Some(MenuPulse::Boundary);
        }
        fx.cmds.push(ConsoleCmd::SetPin {
            key: host.key.clone(),
            preset_id: self.preset_id.clone(),
            pin,
        });
        Some(MenuPulse::Toggle(pin))
    }

    fn title(&self) -> String {
        pf_l10n::console::console_preset_pin_title(&self.preset_name)
    }

    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        let done = Hint::new(HintKey::Back, pf_l10n::common::common_done());
        if hosts(ctx).is_empty() {
            return vec![done];
        }
        let verb = pf_l10n::console::console_hint_pin_unpin();
        vec![Hint::new(HintKey::Confirm, verb), done]
    }

    /// The explainer under the list, once there is a list.
    fn foot(&self, ctx: &Ctx) -> Option<Cow<'static, str>> {
        (!hosts(ctx).is_empty()).then_some(pf_l10n::client::preset_pin_hint().into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::PresetChip;
    use crate::testbed::Testbed;
    use crate::view::Hosted;
    use pf_client_core::menu_nav::{MenuDir, MenuEvent};

    fn host(key: &str, pin: Option<&str>) -> HostRow {
        HostRow {
            saved: true,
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

    /// The hosts that preset p1 goes on.
    fn bed(hosts: &[HostRow]) -> Testbed<Hosted<PinHosts>> {
        let s = PinHosts::new("p1".into(), "Work".into());
        Testbed::new(Hosted::of(s), hosts)
    }

    fn set_pin(key: &str, pin: bool) -> Vec<ConsoleCmd> {
        vec![ConsoleCmd::SetPin {
            key: key.into(),
            preset_id: "p1".into(),
            pin,
        }]
    }

    #[test]
    fn toggling_sends_set_pin_for_the_focused_host() {
        let mut bed = bed(&[host("aa", None), host("bb", None)]);
        let pulse = bed.pad(MenuEvent::Confirm);
        assert_eq!(pulse, Some(MenuPulse::Toggle(true)));
        assert_eq!(bed.fx.cmds, set_pin("aa", true));

        // Left on an unpinned host is already off: boundary, no command.
        bed.fx = Outbox::default();
        let pulse = bed.go(MenuDir::Left);
        assert!(bed.fx.cmds.is_empty());
        assert!(matches!(pulse, Some(MenuPulse::Boundary)));
    }

    /// Primary "aa" and a pinned card of it for p1: one row, and OK on it unpins.
    #[test]
    fn state_reads_from_the_models_pinned_rows() {
        let mut bed = bed(&[host("aa", None), host("aa\0p1", Some("p1"))]);
        bed.frames(1);
        let row = |i| bed.screen.peek().target_rect(i);
        assert!(row(0).is_some() && row(1).is_none());
        bed.pad(MenuEvent::Confirm);
        assert_eq!(bed.fx.cmds, set_pin("aa", false));
    }

    /// With no host saved a line stands where the rows would and only Back is named. The rows come
    /// with the first host and go with the last.
    #[test]
    fn hosts_come_and_go_by_the_rules() {
        let mut none = bed(&[]);
        none.frames(1);
        assert_eq!(none.hints(), [HintKey::Back]);
        assert!(!none.painted().is_empty(), "the line");
        assert_eq!(none.with(|s, ctx, _| s.foot(ctx)), None);
        let steps: [fn(&mut Testbed<_>); 5] = [
            |bed| bed.hosts = vec![host("aa", None), host("bb", None), host("cc", None)],
            |bed| _ = bed.go(MenuDir::Down),
            |bed| bed.hosts.push(host("bb\0p1", Some("p1"))),
            |bed| drop(bed.hosts.remove(2)),
            |bed| bed.hosts.clear(),
        ];
        Testbed::walk(|| bed(&[]), 400, &steps);
    }
}
