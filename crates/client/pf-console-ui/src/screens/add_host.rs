//! Add or edit a host by address on the controller console.
//!
//! The field that a row stands for is large at the right of the rows. OK on either opens it: its keys
//! show under it, or the device's own keyboard types (Steam's on a Deck) and the pad only closes the
//! field.
//!
//! A saved host whose row carries its addresses ([`HostRow::addrs`]) is edited as a list of
//! them, with a field for one more, in place of the Address and Port fields. A row with
//! something to do opens that address's menu, a sheet over the form.
//!
//! [`AddHost`] is the screen's state, and [`AddHost::step`] the one place it acts.
//! [`view`] is what it looks like.

use crate::glyphs::{Hint, HintKey};
use crate::icons;
use crate::model::{ConsoleCmd, HostRow};
use crate::screens::card_menu::host_mark;
use crate::screens::{Admits, Ctx, Focus, Outbox, ScreenState};
use crate::view::kit::{Mark, Typed, Typing};
use crate::view::shell::Title;
use crate::widgets::{permits, Charset, Entry};
use pf_client_core::menu_nav::MenuPulse;
use pf_client_core::trust::{AddrRow, HostEdit};

mod view;

pub(super) use view::parts;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Field {
    Name,
    Address,
    Port,
    /// One more address for the host under edit.
    Add,
}

/// One row of the form.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Item {
    Field(Field),
    /// One of the host's addresses, by its place in [`HostRow::addrs`].
    Addr(usize),
    Commit,
}

impl Item {
    /// What its row is called. The rows of `addrs` come and go, so each goes by its address.
    fn id(self, addrs: &[AddrRow]) -> String {
        match self {
            Item::Addr(i) => addr_id(&addrs[i]),
            other => format!("{other:?}"),
        }
    }
}

fn addr_id(addr: &AddrRow) -> String {
    format!("addr:{}", addr.text())
}

/// What an address's menu offers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum AddrAct {
    Use,
    Remove,
}

pub(crate) struct AddHost {
    name: String,
    address: String,
    port: String,
    /// One more address for the host under edit, as typed. Save sends it.
    add: String,
    /// The field at the right: the one whose row had focus last.
    shown: Field,
    /// What types into it while it is open.
    open: Option<Typing>,
    /// `Some(host key)`: save over that host. `None`: append.
    edits: Option<String>,
    /// The edited host's record id, which finds its row again once its address moved.
    id: Option<String>,
    /// The address whose menu is up.
    picked: Option<AddrRow>,
}

#[derive(Debug)]
pub(crate) enum Msg {
    /// Focus came to a row of the form.
    On(usize),
    /// OK on a row of the form.
    Pick(usize),
    /// OK on the field at the right.
    Open,
    Typed(Typed),
    /// OK on a row of the address's menu.
    Act(usize),
    /// Back in the address's menu, or its address is gone or has nothing left to do.
    Shut,
}

impl AddHost {
    pub(crate) fn new() -> AddHost {
        AddHost {
            name: String::new(),
            address: String::new(),
            port: "9777".into(),
            add: String::new(),
            shown: Field::Name,
            open: None,
            edits: None,
            id: None,
            picked: None,
        }
    }

    pub(crate) fn edit(host: &HostRow) -> AddHost {
        AddHost {
            name: host.name.clone(),
            address: host.addr.clone(),
            port: host.port.to_string(),
            edits: Some(host.host_key().to_string()),
            id: host.id.clone(),
            ..AddHost::new()
        }
    }

    /// The host under edit as the shell has it now: by its record id, else by its key. An
    /// unpinned host's key is its address, so its key changes when its address does.
    fn live<'a>(&self, hosts: &'a [HostRow]) -> Option<&'a HostRow> {
        let key = self.edits.as_deref()?;
        (hosts.iter().filter(|h| h.pin.is_none())).find(|h| match (&self.id, &h.id) {
            (Some(mine), Some(theirs)) => mine == theirs,
            _ => h.host_key() == key,
        })
    }

    /// The addresses the form lists. Empty for a new host, and for a shell that sends none:
    /// the form then has its Address and Port fields.
    fn addrs<'a>(&self, hosts: &'a [HostRow]) -> &'a [AddrRow] {
        self.live(hosts).map_or(&[], |h| &h.addrs)
    }

    fn items(&self, hosts: &[HostRow]) -> Vec<Item> {
        let addrs = self.addrs(hosts);
        let mut items = vec![Item::Field(Field::Name)];
        if addrs.is_empty() {
            items.extend([Item::Field(Field::Address), Item::Field(Field::Port)]);
        } else {
            items.extend((0..addrs.len()).map(Item::Addr));
            items.push(Item::Field(Field::Add));
        }
        items.push(Item::Commit);
        items
    }

    /// What `addr`'s menu offers on `host`. The sweep picks the address in use unless Keep
    /// this address is on, so Use is offered only then. Only an address the player gave can
    /// go, and never the one in use.
    fn acts_for(host: &HostRow, addr: &AddrRow) -> Vec<AddrAct> {
        let mut acts = Vec::new();
        if host.keep_addr && !addr.in_use {
            acts.push(AddrAct::Use);
        }
        if addr.added && !addr.in_use {
            acts.push(AddrAct::Remove);
        }
        acts
    }

    /// The menu that is up: its host and its address as the shell has them now, and what it
    /// offers. `None` once the address is gone or has nothing left to do.
    fn menu_of<'a>(
        &self,
        hosts: &'a [HostRow],
    ) -> Option<(&'a HostRow, &'a AddrRow, Vec<AddrAct>)> {
        let picked = self.picked.as_ref()?;
        let host = self.live(hosts)?;
        let addr = (host.addrs.iter()).find(|a| a.addr == picked.addr && a.port == picked.port)?;
        let acts = Self::acts_for(host, addr);
        (!acts.is_empty()).then_some((host, addr, acts))
    }

    fn can_add(&self, hosts: &[HostRow]) -> bool {
        !self.addrs(hosts).is_empty()
            || !self.address.trim().is_empty() && self.port.parse::<u16>().is_ok_and(|p| p > 0)
    }

    /// Whether field `f` takes a character after its text. A port is five digits: u16 max is
    /// 65535.
    fn admits(f: Field) -> Admits {
        match f {
            Field::Name => |_, ch| permits(Charset::Free, ch),
            Field::Address | Field::Add => |_, ch| permits(Charset::Hostname, ch),
            Field::Port => |text, ch| permits(Charset::Digits, ch) && text.chars().count() < 5,
        }
    }

    /// Opens field `f`. Its row has focus once the drawn keys are gone, and the field itself for as
    /// long as the device's own keyboard types.
    fn open(&mut self, f: Field, ctx: &Ctx, fx: &mut Outbox) {
        let typing = match f {
            Field::Port => Typing::digits(ctx.device),
            _ => Typing::new(ctx.device),
        };
        (self.shown, self.open) = (f, Some(typing));
        fx.focus = Some(Focus::On(match typing.drawn() {
            true => Item::Field(f).id(&[]),
            false => "field".into(),
        }));
    }

    fn typed(&mut self, typed: Typed, fx: &mut Outbox) -> Option<MenuPulse> {
        let (f, typing) = (self.shown, self.open?);
        let text = match f {
            Field::Name => &mut self.name,
            Field::Address => &mut self.address,
            Field::Port => &mut self.port,
            Field::Add => &mut self.add,
        };
        let (entry, pulse) = typing.step(typed, text, Self::admits(f), fx);
        if entry != Entry::Stay {
            self.open = None;
            fx.focus = Some(Focus::On(Item::Field(f).id(&[])));
        }
        pulse
    }

    /// OK on row `i`. The pulse is OK's own where nothing else comes of it.
    fn pick(&mut self, i: usize, ctx: &Ctx, fx: &mut Outbox) -> MenuPulse {
        match self.items(ctx.hosts).get(i) {
            Some(Item::Field(f)) => self.open(*f, ctx, fx),
            Some(Item::Addr(i)) => {
                self.picked = self.addrs(ctx.hosts).get(*i).cloned();
                if self.menu_of(ctx.hosts).is_some() {
                    return MenuPulse::Open;
                }
                self.picked = None;
            }
            Some(Item::Commit) => return self.commit(ctx, fx),
            None => {}
        }
        MenuPulse::Confirm
    }

    /// Adds or saves the host and leaves, or opens the field that is in the way.
    fn commit(&mut self, ctx: &Ctx, fx: &mut Outbox) -> MenuPulse {
        if !self.can_add(ctx.hosts) {
            // Incomplete: jump to address instead of a dead press.
            self.open(Field::Address, ctx, fx);
            return MenuPulse::Open;
        }
        let name = self.name.trim().to_string();
        let Some(key) = self.edits.clone() else {
            let addr = self.address.trim().to_string();
            let port = self.port.parse().unwrap_or(9777);
            fx.toast = Some(pf_l10n::console::console_hosts_added(&addr));
            fx.cmds.push(ConsoleCmd::SaveHost { name, addr, port });
            fx.pop();
            return MenuPulse::Confirm;
        };
        // A host listed by its addresses stays at the one in use: Save renames it and sends
        // the address typed for it.
        let listed = self.live(ctx.hosts).filter(|h| !h.addrs.is_empty());
        let more = match listed.filter(|_| !self.add.trim().is_empty()) {
            Some(_) => match HostEdit::parse_address(&self.add) {
                Ok(more) => Some(more),
                Err(why) => {
                    fx.toast = Some(why);
                    self.open(Field::Add, ctx, fx);
                    return MenuPulse::Fail;
                }
            },
            None => None,
        };
        let (addr, port) = match listed {
            Some(h) => (h.addr.clone(), h.port),
            None => (
                self.address.trim().to_string(),
                self.port.parse().unwrap_or(9777),
            ),
        };
        // The toast names the host by nickname, else address.
        let label = if name.is_empty() {
            addr.clone()
        } else {
            name.clone()
        };
        // The rename goes first: a host with no pin moves to the address it is given, and
        // `key` names it only until then.
        fx.cmds.push(ConsoleCmd::UpdateHost {
            key: key.clone(),
            name,
            addr,
            port,
        });
        if let Some((addr, port)) = more {
            fx.cmds.push(ConsoleCmd::AddHostAddress { key, addr, port });
        }
        fx.toast = Some(pf_l10n::console::console_hosts_saved(label));
        fx.pop();
        MenuPulse::Confirm
    }

    /// Does what row `i` of the menu says to the address the menu is up for, and closes it.
    fn act(&mut self, i: usize, hosts: &[HostRow], fx: &mut Outbox) {
        let Some((host, addr, acts)) = self.menu_of(hosts) else {
            return;
        };
        let (key, addr, port) = (host.host_key().to_string(), addr.addr.clone(), addr.port);
        fx.cmds.push(match acts[i] {
            AddrAct::Use => ConsoleCmd::UseHostAddress { key, addr, port },
            AddrAct::Remove => ConsoleCmd::RemoveHostAddress { key, addr, port },
        });
        self.shut(fx);
    }

    /// Closes the menu, and focus goes back to its address.
    fn shut(&mut self, fx: &mut Outbox) {
        let picked = self.picked.take();
        fx.focus = picked.map(|a| Focus::On(addr_id(&a)));
    }
}

impl ScreenState for AddHost {
    type Msg = Msg;

    fn step(&mut self, msg: Msg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        match msg {
            Msg::Typed(typed) => return self.typed(typed, fx),
            Msg::Shut => {
                self.shut(fx);
                return Some(MenuPulse::Back);
            }
            Msg::On(i) => {
                if let Some(Item::Field(f)) = self.items(ctx.hosts).get(i) {
                    self.shown = *f;
                }
                return Some(MenuPulse::Move);
            }
            Msg::Pick(i) => return Some(self.pick(i, ctx, fx)),
            Msg::Open => self.open(self.shown, ctx, fx),
            Msg::Act(i) => self.act(i, ctx.hosts, fx),
        }
        Some(MenuPulse::Confirm)
    }

    fn title(&self) -> String {
        match self.edits {
            Some(_) => pf_l10n::client::hosts_edit_title().into(),
            None => pf_l10n::client::hosts_add_title().into(),
        }
    }

    fn titled(&self, ctx: &Ctx) -> Title {
        let host = self.live(ctx.hosts);
        let add = || Mark::Offered {
            icon: Some(icons::PLUS),
            name: String::new(),
            os: String::new(),
        };
        Title {
            mark: Some(host.map_or_else(add, host_mark)),
            name: self.title(),
            state: vec![match host {
                Some(host) => host.name.clone(),
                None => pf_l10n::client::hosts_add_hint().into(),
            }],
            online: None,
        }
    }

    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        if let Some(typing) = &self.open {
            return typing.hints(ctx.device, pf_l10n::common::common_done());
        }
        let back = if self.picked.is_some() {
            pf_l10n::common::common_back()
        } else {
            pf_l10n::common::common_cancel()
        };
        vec![
            Hint::new(HintKey::Confirm, pf_l10n::common::common_select()),
            Hint::new(HintKey::Back, back),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::Key;
    use crate::motionprobe::{Rules, DT};
    use crate::pointer::PointerKind;
    use crate::screens::card_menu::tests::{stands_plated, typing_leads_out};
    use crate::screens::{Nav, ScreenView};
    use crate::testbed::Testbed;
    use crate::theme::Frame;
    use crate::view::Hosted;
    use pf_client_core::menu_nav::{MenuDir, MenuEvent};
    use skia_safe::Rect;
    use MenuDir::{Down, Right, Up};

    type Bed = Testbed<Hosted<AddHost>>;

    /// The form over `hosts`: of the first one, or of a new one.
    fn bed(hosts: &[HostRow]) -> Bed {
        let form = hosts.first().map_or_else(AddHost::new, AddHost::edit);
        let mut bed = Testbed::new(Hosted::of(form), hosts);
        bed.settle();
        bed
    }

    impl Bed {
        fn open(&self) -> Option<Field> {
            self.screen.open.map(|_| self.screen.shown)
        }

        fn down(&mut self, steps: usize) {
            (0..steps).for_each(|_| _ = self.go(Down));
        }

        fn ok(&mut self) {
            self.pad(MenuEvent::Confirm);
        }
    }

    /// The field's plate carries on into the keyboard: it starts row-wide, then lands on a key.
    #[test]
    fn the_plate_glides_from_the_field_into_the_keyboard() {
        let mut bed = bed(&[]);
        bed.settle();
        bed.ok();
        assert!(bed.open().is_some());
        bed.frames(2);
        let plate = |bed: &mut Bed| bed.screen.tree().plate_rect().map(|(rect, _)| rect);
        let first = plate(&mut bed).expect("the plate came along");
        assert!(first.width() > 300.0, "row-wide at first: {first:?}");
        bed.settle();
        let landed = plate(&mut bed).expect("on a key");
        assert!(landed.width() < 100.0, "a key wide: {landed:?}");
    }

    /// OK on an incomplete form opens the address, and focus is on its row once that is typed.
    #[test]
    fn end_to_end_add_flow() {
        let mut bed = bed(&[]);
        bed.down(3);
        bed.ok();
        assert_eq!(bed.open(), Some(Field::Address));

        assert!(bed.text("deck tower.local"));
        assert_eq!(bed.screen.address, "decktower.local");
        bed.key(Key::Backspace);
        assert_eq!(bed.screen.address, "decktower.loca");
        bed.text("l");
        bed.key(Key::Return);
        bed.frames(1);
        assert!(bed.open().is_none());
        assert_eq!(bed.focus().as_deref(), Some("Field(Address)"));
        assert!(bed.fx.cmds.is_empty() && bed.fx.nav.is_none());

        bed.down(2);
        bed.ok();
        assert!(matches!(
            bed.fx.cmds.first(),
            Some(ConsoleCmd::SaveHost { addr, port: 9777, .. }) if addr == "decktower.local"
        ));
        assert!(matches!(bed.fx.nav, Some(Nav::Pop)));
    }

    #[test]
    fn port_caps_at_five_digits() {
        let mut bed = bed(&[]);
        bed.down(2);
        bed.ok();
        let clear = |bed: &mut Bed| (0..5).for_each(|_| _ = bed.key(Key::Backspace));
        clear(&mut bed);
        bed.text("123456789");
        assert_eq!(bed.screen.port, "12345");
        clear(&mut bed);
        bed.text("x");
        assert!(bed.screen.port.is_empty(), "digits only");
    }

    /// A drag over the tray must not scroll the form under it.
    #[test]
    fn the_form_takes_a_drag_only_while_no_field_is_edited() {
        let mut bed = bed(&[]);
        bed.frames(1);
        let row = bed.place("Field(Name)").center();
        let drag = PointerKind::PanStart { horizontal: false };
        assert!(bed.point(row, drag), "the form takes it");
        bed.ok();
        bed.frames(1);
        assert!(!bed.point(row, drag), "the tray is up");
    }

    #[test]
    fn a_system_keyboard_never_uses_the_grid() {
        let mut bed = bed(&[]);
        bed.device.system_keyboard = true;
        bed.go(Down);
        bed.ok();
        assert_eq!(bed.open(), Some(Field::Address));
        assert!(bed.go(Right).is_none());
        bed.frames(1);
        assert!(bed.screen.tree().rect("key 1 0").is_none());
        bed.pad(MenuEvent::Back);
        assert!(bed.open().is_none());
        assert!(bed.fx.nav.is_none(), "B closed the field, not the screen");
    }

    /// A saved host at `10.0.0.9` that also lists an address the player gave and one it left.
    fn listed(keep_addr: bool) -> HostRow {
        let addr = |addr: &str, in_use, added| AddrRow {
            addr: addr.into(),
            port: 9777,
            in_use,
            added,
        };
        HostRow {
            id: Some("id-1".into()),
            keep_addr,
            addrs: vec![
                addr("10.0.0.9", true, false),
                addr("100.64.0.5", false, true),
                addr("10.0.0.7", false, false),
            ],
            ..HostRow::fixture("aa", "Desk")
        }
    }

    /// A host that lists its addresses has no Address or Port field. Save renames it where it
    /// is, then sends the address typed for it.
    #[test]
    fn a_listed_host_saves_its_name_and_the_address_typed_for_it() {
        let hosts = [listed(false)];
        let mut bed = bed(&hosts);
        assert_eq!(
            bed.screen.items(&hosts),
            [
                Item::Field(Field::Name),
                Item::Addr(0),
                Item::Addr(1),
                Item::Addr(2),
                Item::Field(Field::Add),
                Item::Commit
            ]
        );

        // A port no host has: the entry stays in its field and nothing is sent.
        bed.down(4);
        bed.ok();
        bed.text("100.64.0.6:99999");
        bed.pad(MenuEvent::Back);
        bed.down(1);
        bed.ok();
        let fx = std::mem::take(&mut bed.fx);
        assert!(fx.cmds.is_empty() && fx.nav.is_none() && fx.toast.is_some());
        assert_eq!(bed.open(), Some(Field::Add));

        (0..5).for_each(|_| _ = bed.key(Key::Backspace));
        bed.text("9778");
        bed.pad(MenuEvent::Back);
        bed.frames(1);
        assert_eq!(bed.focus().as_deref(), Some("Field(Add)"));
        bed.down(1);
        bed.ok();
        assert_eq!(
            bed.fx.cmds,
            vec![
                ConsoleCmd::UpdateHost {
                    key: "aa".into(),
                    name: "Desk".into(),
                    addr: "10.0.0.9".into(),
                    port: 9777
                },
                ConsoleCmd::AddHostAddress {
                    key: "aa".into(),
                    addr: "100.64.0.6".into(),
                    port: Some(9778)
                },
            ]
        );
        assert!(matches!(bed.fx.nav, Some(Nav::Pop)));
    }

    /// An address row opens a menu only when there is something to do with it: Remove for one
    /// the player gave, Use while Keep this address is on, and nothing for the one in use.
    #[test]
    fn an_address_row_offers_what_can_be_done_with_it() {
        let acts = |keep, i: usize| {
            let host = listed(keep);
            AddHost::acts_for(&host, &host.addrs[i])
        };
        assert_eq!(acts(false, 0), []);
        assert_eq!(acts(false, 1), [AddrAct::Remove]);
        assert_eq!(acts(false, 2), []);
        assert_eq!(acts(true, 0), []);
        assert_eq!(acts(true, 1), [AddrAct::Use, AddrAct::Remove]);
        assert_eq!(acts(true, 2), [AddrAct::Use]);

        let mut bed = bed(&[listed(true)]);
        bed.go(Down);
        bed.ok();
        assert!(
            bed.screen.picked.is_none(),
            "the address in use has no menu"
        );

        bed.go(Down);
        bed.ok();
        assert_eq!(bed.screen.picked.as_ref().unwrap().text(), "100.64.0.5");
        bed.go(Right);
        assert_eq!(bed.focus().as_deref(), Some("Use"), "a sheet holds focus");
        bed.pad(MenuEvent::Back);
        assert!(
            bed.screen.picked.is_none() && bed.fx.nav.is_none(),
            "B closed the menu"
        );

        bed.ok();
        bed.go(Down);
        bed.ok();
        assert_eq!(bed.focus().as_deref(), Some("addr:100.64.0.5"));
        bed.go(Down);
        bed.ok();
        bed.ok();
        let (key, port) = ("aa".to_string(), 9777);
        assert_eq!(
            bed.fx.cmds,
            vec![
                ConsoleCmd::RemoveHostAddress {
                    key: key.clone(),
                    addr: "100.64.0.5".into(),
                    port
                },
                ConsoleCmd::UseHostAddress {
                    key,
                    addr: "10.0.0.7".into(),
                    port
                },
            ]
        );
        assert!(
            bed.screen.picked.is_none() && bed.fx.nav.is_none(),
            "the form stays up"
        );
    }

    /// The keyboard is the screen's, and an address's menu takes its place for a while only: it comes
    /// back on the key that had focus last.
    #[test]
    fn the_keyboard_keeps_its_key_behind_an_address_menu() {
        let mut bed = bed(&[listed(true)]);
        bed.ok();
        bed.go(Right);
        bed.pad(MenuEvent::Back);
        bed.down(2);
        bed.ok();
        bed.frames(1);
        assert_eq!(bed.focus().as_deref(), Some("Use"));
        bed.pad(MenuEvent::Back);
        bed.frames(1);
        bed.down(2);
        bed.ok();
        assert_eq!(bed.open(), Some(Field::Add));
        assert_eq!(bed.focus().as_deref(), Some("key 1 1"));
    }

    /// The rows say what the list holds, and the listed form and an address's menu both draw. The
    /// menu closes by itself once its address is in use, and focus is on that one's row.
    #[test]
    fn the_listed_form_draws_its_rows_and_its_menu() {
        let hosts = [listed(true)];
        let mut bed = bed(&hosts);
        let rows = view::rows(&bed.screen, &hosts);
        let said = |i: usize| (rows[i].label.as_str(), rows[i].value.as_deref());
        assert_eq!(
            rows[1].header,
            Some(pf_l10n::client::hosts_addresses_title())
        );
        let label = |f: fn() -> &'static str| Some(f());
        assert_eq!(
            said(1),
            ("10.0.0.9", label(pf_l10n::client::hosts_address_in_use))
        );
        assert_eq!(
            said(2),
            ("100.64.0.5", label(pf_l10n::client::hosts_address_added))
        );
        assert_eq!(
            said(3),
            ("10.0.0.7", label(pf_l10n::client::hosts_address_found))
        );

        bed.frames(1);
        let place = |bed: &mut Bed, id: &str| bed.screen.tree().rect(id);
        assert!(place(&mut bed, "Commit").is_some() && place(&mut bed, "Use").is_none());
        bed.down(2);
        bed.ok();
        bed.frames(1);
        assert!(place(&mut bed, "Commit").is_none() && place(&mut bed, "Use").is_some());
        assert_eq!(bed.focus().as_deref(), Some("Use"));

        bed.hosts[0].addrs[0].in_use = false;
        bed.hosts[0].addrs[1].in_use = true;
        bed.frames(1);
        assert!(place(&mut bed, "Commit").is_some());
        assert_eq!(bed.focus().as_deref(), Some("addr:100.64.0.5"));
        assert_eq!(
            bed.screen.title(),
            pf_l10n::client::hosts_edit_title(),
            "not the address"
        );
    }

    /// A shell that sends no addresses keeps the Address and Port fields, and an unpinned
    /// host is found again by its record id after its address, and so its key, changed.
    #[test]
    fn the_form_follows_what_the_shell_sends() {
        let plain = HostRow::fixture("aa", "Desk");
        let s = AddHost::edit(&plain);
        assert_eq!(
            s.items(std::slice::from_ref(&plain)),
            [
                Item::Field(Field::Name),
                Item::Field(Field::Address),
                Item::Field(Field::Port),
                Item::Commit
            ]
        );

        let unpinned = HostRow {
            key: "10.0.0.9:9777".into(),
            ..listed(false)
        };
        let s = AddHost::edit(&unpinned);
        let moved = HostRow {
            key: "100.64.0.6:9777".into(),
            ..unpinned
        };
        assert!(s.live(std::slice::from_ref(&moved)).is_some());
        let other = HostRow {
            id: Some("id-2".into()),
            ..moved
        };
        assert!(s.live(std::slice::from_ref(&other)).is_none());
    }

    #[test]
    fn every_stop_shows_the_plate_and_leads_out() {
        let fields = [
            "Field(Name)",
            "Field(Address)",
            "Field(Port)",
            "Commit",
            "field",
        ];
        typing_leads_out(|| bed(&[]), &fields);
    }

    /// Thirty addresses of a host: the first, a middle one, the last and Save stand whole on the page as
    /// they take focus.
    #[test]
    fn a_long_list_of_addresses_shows_what_has_focus() {
        let mut host = listed(true);
        let one = host.addrs[2].clone();
        host.addrs = (0..30)
            .map(|i| AddrRow {
                addr: format!("10.0.1.{i}"),
                ..one.clone()
            })
            .collect();
        for (w, h) in [(1280.0, 800.0), (390.0, 844.0), (844.0, 390.0)] {
            let mut bed = bed(std::slice::from_ref(&host));
            bed.rect = Rect::from_wh(w, h);
            bed.settle();
            for i in [0, 15, 29] {
                stands_plated(&mut bed, &addr_id(&host.addrs[i]));
            }
            stands_plated(&mut bed, "Commit");
        }
    }

    /// The rows arrive, a step goes from one to the next, the keyboard comes and goes, and a menu
    /// takes the rows' place and gives it back, all by the rules of motion.
    #[test]
    fn the_form_moves_by_the_rules() {
        let rooms = [
            (1.35, false, 640.0, 0.6),
            // The line gives way here. Each row then rounds to a whole pixel anew.
            (0.9, false, 243.0, 1.2),
            (1.0, true, 480.0, 0.6),
        ];
        for (k, reduced, high, jolt) in rooms {
            let mut bed = bed(&[listed(true)]);
            (bed.k, bed.dt) = (k, DT);
            bed.rect = Rect::from_wh(900.0, high);
            bed.ui = Frame::new(bed.ui.ink, reduced, false, 0.0);
            let mut rules = Rules::new(k, reduced, jolt);
            // The soft edges blur on the CPU here, and move nothing.
            crate::textprobe::set_bare(true);
            let mut walk = |act: &dyn Fn(&mut Bed)| {
                rules.acted();
                act(&mut bed);
                (0..500).for_each(|_| bed.frame_by(&mut rules));
            };
            // OK on a row would dip the plate at once.
            let pick = |b: &mut Bed, i| _ = b.with(|s, ctx, fx| s.tell(Msg::Pick(i), ctx, fx));
            walk(&|_| {});
            (0..4).for_each(|_| walk(&|b| b.down(1)));
            walk(&|b| pick(b, 4));
            walk(&|b| _ = b.text("100.64.0.6"));
            walk(&|b| _ = b.pad(MenuEvent::Back));
            (0..2).for_each(|_| walk(&|b| _ = b.go(Up)));
            walk(&|b| pick(b, 2));
            walk(&|b| _ = b.pad(MenuEvent::Back));
            crate::textprobe::set_bare(false);
        }
    }
}
