//! Add or edit a host by address on the controller console.
//!
//! Where the device's own keyboard types (Steam's on a Deck) the tray never rises and pad
//! events only dismiss the field. Elsewhere A raises the on-screen keyboard.
//!
//! A saved host whose row carries its addresses ([`HostRow::addrs`]) is edited as a list of
//! them, with a field for one more, in place of the Address and Port fields. A row with
//! something to do opens that address's menu.

use crate::glyphs::{Hint, HintKey};
use crate::model::{ConsoleCmd, HostRow};
use crate::pointer::Pointer;
use crate::screens::{Admits, Ctx, Outbox, ScreenView, TextEntry};
use crate::theme::Fonts;
use crate::widgets::{
    blurb_below, blurb_shown, permits, Charset, Entry, ListMsg, MenuList, RowSpec,
};
use pf_client_core::menu_nav::{MenuEvent, MenuPulse};
use pf_client_core::trust::{AddrRow, HostEdit};
use skia_safe::{Canvas, Rect};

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

/// What an address's menu offers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum AddrAct {
    Use,
    Remove,
}

pub(crate) struct AddHostScreen {
    list: MenuList,
    keyboard: TextEntry,
    name: String,
    address: String,
    port: String,
    /// One more address for the host under edit, as typed. Save sends it.
    add: String,
    editing: Option<Field>,
    /// `Some(host key)`: save over that host. `None`: append.
    edits: Option<String>,
    /// The edited host's record id, which finds its row again once its address moved.
    id: Option<String>,
    /// The address whose menu is up, and that menu's list, boxed to keep this screen the size
    /// of the others.
    picked: Option<AddrRow>,
    acts: Box<MenuList>,
}

impl AddHostScreen {
    pub(crate) fn new() -> AddHostScreen {
        AddHostScreen {
            list: MenuList::new(),
            keyboard: TextEntry::default(),
            name: String::new(),
            address: String::new(),
            port: "9777".into(),
            add: String::new(),
            editing: None,
            edits: None,
            id: None,
            picked: None,
            acts: Box::new(MenuList::new()),
        }
    }

    pub(crate) fn edit(host: &HostRow) -> AddHostScreen {
        AddHostScreen {
            name: host.name.clone(),
            address: host.addr.clone(),
            port: host.port.to_string(),
            edits: Some(host.host_key().to_string()),
            id: host.id.clone(),
            ..AddHostScreen::new()
        }
    }

    fn commit_label(&self) -> &'static str {
        if self.edits.is_some() {
            pf_l10n::common::common_save()
        } else {
            pf_l10n::client::hosts_add_confirm()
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

    /// The open field, its text, and the keyboard that types into it.
    fn open(&mut self) -> Option<(Field, &mut TextEntry, &mut String)> {
        let f = self.editing?;
        let text = match f {
            Field::Name => &mut self.name,
            Field::Address => &mut self.address,
            Field::Port => &mut self.port,
            Field::Add => &mut self.add,
        };
        Some((f, &mut self.keyboard, text))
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

    /// Opens field `f` with the cursor on its row.
    fn open_field(&mut self, f: Field, hosts: &[HostRow]) {
        let at = (self.items(hosts).iter()).position(|i| *i == Item::Field(f));
        self.list.cursor = at.unwrap_or(self.list.cursor);
        self.editing = Some(f);
    }

    /// A row's act and its cue; any other list event keeps the list's `pulse`.
    fn activate(
        &mut self,
        (msg, pulse): (ListMsg, Option<MenuPulse>),
        ctx: &Ctx,
        fx: &mut Outbox,
    ) -> Option<MenuPulse> {
        if !matches!(msg, ListMsg::Activate) {
            return pulse;
        }
        match self.items(ctx.hosts).get(self.list.cursor) {
            Some(Item::Field(f)) => self.editing = Some(*f),
            Some(Item::Addr(i)) => {
                let host = self.live(ctx.hosts);
                let addr = host.zip(self.addrs(ctx.hosts).get(*i));
                if let Some((_, addr)) = addr.filter(|(h, a)| !Self::acts_for(h, a).is_empty()) {
                    self.picked = Some(addr.clone());
                    *self.acts = MenuList::new();
                    return Some(MenuPulse::Open);
                }
            }
            Some(Item::Commit) => return self.commit(ctx, fx),
            None => {}
        }
        pulse
    }

    fn commit(&mut self, ctx: &Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        if !self.can_add(ctx.hosts) {
            // Incomplete: jump to address instead of a dead press.
            self.open_field(Field::Address, ctx.hosts);
            return Some(MenuPulse::Open);
        }
        let name = self.name.trim().to_string();
        let Some(key) = self.edits.clone() else {
            let addr = self.address.trim().to_string();
            let port = self.port.parse().unwrap_or(9777);
            fx.toast = Some(pf_l10n::console::console_hosts_added(&addr));
            fx.cmds.push(ConsoleCmd::SaveHost { name, addr, port });
            fx.pop();
            return Some(MenuPulse::Confirm);
        };
        // A host listed by its addresses stays at the one in use: Save renames it and sends
        // the address typed for it.
        let listed = self.live(ctx.hosts).filter(|h| !h.addrs.is_empty());
        let more = match listed.filter(|_| !self.add.trim().is_empty()) {
            Some(_) => match HostEdit::parse_address(&self.add) {
                Ok(more) => Some(more),
                Err(why) => {
                    fx.toast = Some(why);
                    self.open_field(Field::Add, ctx.hosts);
                    return Some(MenuPulse::Fail);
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
        Some(MenuPulse::Confirm)
    }

    /// Does what the menu's focused row says to the address the menu is up for, and closes it.
    fn act(&mut self, msg: ListMsg, ctx: &Ctx, fx: &mut Outbox) {
        if !matches!(msg, ListMsg::Activate) {
            return;
        }
        let Some((host, addr, acts)) = self.menu_of(ctx.hosts) else {
            return;
        };
        let (key, addr, port) = (host.host_key().to_string(), addr.addr.clone(), addr.port);
        match acts.get(self.acts.cursor) {
            Some(AddrAct::Use) => fx.cmds.push(ConsoleCmd::UseHostAddress { key, addr, port }),
            Some(AddrAct::Remove) => {
                fx.cmds
                    .push(ConsoleCmd::RemoveHostAddress { key, addr, port })
            }
            None => return,
        }
        self.picked = None;
    }

    fn rows(&self, hosts: &[HostRow]) -> Vec<RowSpec> {
        let field_row = |label: &str, value: &str, placeholder: &str, f: Field| {
            let mut row = RowSpec::field(label, value.to_string(), placeholder);
            row.caret = self.editing == Some(f);
            row
        };
        let addrs = self.addrs(hosts);
        let row_of = |item: Item| match item {
            Item::Field(Field::Name) => field_row(
                pf_l10n::client::hosts_field_name(),
                &self.name,
                pf_l10n::client::hosts_field_name_placeholder(),
                Field::Name,
            ),
            Item::Field(Field::Address) => field_row(
                pf_l10n::client::hosts_field_address(),
                &self.address,
                pf_l10n::client::hosts_field_address_placeholder(),
                Field::Address,
            ),
            Item::Field(Field::Port) => field_row(
                pf_l10n::client::hosts_field_port(),
                &self.port,
                "9777",
                Field::Port,
            ),
            Item::Field(Field::Add) => field_row(
                pf_l10n::client::hosts_address_add(),
                &self.add,
                pf_l10n::client::hosts_field_address_placeholder(),
                Field::Add,
            ),
            // A plain row: the address, and under what name the list holds it.
            Item::Addr(i) => RowSpec {
                label: addrs[i].text(),
                value: Some(addrs[i].label().into()),
                ..RowSpec::default()
            },
            Item::Commit => RowSpec::action(self.commit_label(), self.can_add(hosts)),
        };
        let mut rows: Vec<RowSpec> = (self.items(hosts).into_iter())
            .map(|item| {
                // The address rows come and go, so a row is known by what it is, not its place.
                let id = match item {
                    Item::Addr(i) => format!("addr:{}", addrs[i].text()),
                    other => format!("{other:?}"),
                };
                RowSpec {
                    id: Some(id),
                    ..row_of(item)
                }
            })
            .collect();
        if let Some(first) = rows.get_mut(1).filter(|_| !addrs.is_empty()) {
            first.header = Some(pf_l10n::client::hosts_addresses_title());
        }
        rows
    }

    fn act_rows(acts: &[AddrAct]) -> Vec<RowSpec> {
        (acts.iter())
            .map(|act| match act {
                AddrAct::Use => RowSpec::action(pf_l10n::client::hosts_address_use(), true),
                AddrAct::Remove => RowSpec {
                    danger: true,
                    ..RowSpec::action(pf_l10n::client::hosts_address_remove(), true)
                },
            })
            .collect()
    }
}

impl ScreenView for AddHostScreen {
    fn title(&self) -> String {
        if let Some(picked) = &self.picked {
            picked.text()
        } else if self.edits.is_some() {
            pf_l10n::client::hosts_edit_title().into()
        } else {
            pf_l10n::client::hosts_add_title().into()
        }
    }

    /// A press outside the tray closes it; the row underneath is not activated.
    fn pointer(&mut self, p: Pointer, ctx: &mut Ctx, fx: &mut Outbox) -> bool {
        let tray = self.open().and_then(|(f, keyboard, text)| {
            keyboard.pointer(p, ctx.device, text, Self::admits(f), &mut fx.cue)
        });
        if let Some(entry) = tray {
            if entry.is_some_and(|e| e != Entry::Stay) {
                self.editing = None;
            }
            return entry.is_some();
        }
        if let Some((_, _, acts)) = self.menu_of(ctx.hosts) {
            let Some((msg, pulse)) = self.acts.taken(p, acts.len()) else {
                return false;
            };
            self.act(msg, ctx, fx);
            fx.cue = pulse;
            return true;
        }
        let Some(event) = self.list.taken(p, self.items(ctx.hosts).len()) else {
            return false;
        };
        fx.cue = self.activate(event, ctx, fx);
        true
    }

    fn edit_field(&self) -> Option<crate::screens::EditField> {
        let (label, text) = match self.editing? {
            Field::Name => (pf_l10n::client::hosts_field_name(), &self.name),
            Field::Address => (pf_l10n::client::hosts_field_address(), &self.address),
            Field::Port => (pf_l10n::client::hosts_field_port(), &self.port),
            Field::Add => (pf_l10n::client::hosts_address_add(), &self.add),
        };
        crate::screens::EditField::new(label, text, self.editing == Some(Field::Port))
    }

    fn field(&mut self) -> Option<(&mut String, Admits)> {
        let (f, _, text) = self.open()?;
        Some((text, Self::admits(f)))
    }

    fn closed(&mut self, _ctx: &mut Ctx) {
        self.editing = None;
    }

    fn menu(&mut self, ev: MenuEvent, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        if let Some((f, keyboard, text)) = self.open() {
            let (entry, pulse) = keyboard.menu(ev, ctx.device, text, Self::admits(f));
            if entry != Entry::Stay {
                self.editing = None;
            }
            return pulse;
        }

        if let Some((_, _, acts)) = self.menu_of(ctx.hosts) {
            if ev == MenuEvent::Back {
                self.picked = None;
                return Some(MenuPulse::Back);
            }
            let (msg, pulse) = self.acts.menu(ev, acts.len());
            self.act(msg, ctx, fx);
            return pulse;
        }
        // The address the menu was up for is gone: the form is what is left.
        self.picked = None;

        if ev == MenuEvent::Back {
            fx.pop();
            return None;
        }
        let event = self.list.menu(ev, self.items(ctx.hosts).len());
        self.activate(event, ctx, fx)
    }

    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        if self.editing.is_some() {
            return self
                .keyboard
                .hints(ctx.device, pf_l10n::common::common_done());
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
        if let Some((_, _, acts)) = self.menu_of(ctx.hosts) {
            let rows = Self::act_rows(&acts);
            self.acts
                .render(canvas, ui, rect, &rows, fonts, k, dt, true);
            return;
        }
        self.picked = None;
        // The line goes on after the rows: a row that scrolls up under it never blurs it.
        let line = pf_l10n::client::hosts_add_hint();
        let below = blurb_below(ui, fonts, line, rect, k);

        self.keyboard.seat(self.editing.is_some(), ctx, dt);
        // With the keyboard up in a short side the line gives way and the rows rise to the title.
        let shown = self.keyboard.fit_under(below.top, rect, k);
        let top = rect.top + (below.top - rect.top) * shown as f32;
        let tray_h = self.keyboard.reserve(k);
        let list_rect = Rect::from_ltrb(rect.left, top, rect.right, rect.bottom - tray_h as f32);
        let rows = self.rows(ctx.hosts);
        self.list.lift = self.keyboard.lift(rect, k);
        self.list.render(
            canvas,
            ui,
            list_rect,
            &rows,
            fonts,
            k,
            dt,
            self.editing.is_none(),
        );
        blurb_shown(canvas, ui, fonts, line, rect, k, shown);
        self.keyboard.render(canvas, ui, fonts, rect, k);
    }

    fn list(&self) -> Option<&MenuList> {
        Some(if self.picked.is_some() {
            &*self.acts
        } else {
            &self.list
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screens::Nav;
    use pf_client_core::trust::Settings;

    /// The field's plate carries on into the keyboard: it starts row-wide, then lands on a key.
    #[test]
    fn the_plate_glides_from_the_field_into_the_keyboard() {
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let mut c = Ctx::test(&mut settings, &library);
        let mut s = AddHostScreen::new();
        let mut fx = Outbox::default();
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
        let rect = Rect::from_wh(1280.0, 800.0);
        let mut ui = crate::theme::Frame::default();
        let mut frame = |s: &mut AddHostScreen, c: &mut Ctx| {
            ui = ui.next(ui.ink, false, false, 0.0);
            let mut c = Ctx {
                ui: &ui,
                ..Ctx::test(c.settings, c.library)
            };
            s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, &mut c);
        };
        for _ in 0..30 {
            frame(&mut s, &mut c);
        }
        s.menu(MenuEvent::Confirm, &mut c, &mut fx);
        assert!(s.editing.is_some());
        for _ in 0..2 {
            frame(&mut s, &mut c);
        }
        let first = s.keyboard.keyboard.plate().expect("the plate came along");
        assert!(first.width() > 300.0, "row-wide at first: {first:?}");
        for _ in 0..90 {
            frame(&mut s, &mut c);
        }
        let landed = s.keyboard.keyboard.plate().expect("on a key");
        assert!(landed.width() < 100.0, "a key wide: {landed:?}");
    }

    #[test]
    fn end_to_end_add_flow() {
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let mut c = Ctx::test(&mut settings, &library);
        let mut s = AddHostScreen::new();
        let mut fx = Outbox::default();

        s.list.cursor = 3;
        s.menu(MenuEvent::Confirm, &mut c, &mut fx);
        assert_eq!(s.editing, Some(Field::Address));
        assert_eq!(s.list.cursor, 1);

        s.text_input("deck tower.local");
        assert_eq!(s.address, "decktower.local");
        s.edit_key(crate::input::Key::Backspace, &mut c);
        assert_eq!(s.address, "decktower.loca");
        s.text_input("l");
        s.edit_key(crate::input::Key::Return, &mut c);
        assert!(s.editing.is_none());

        s.list.cursor = 3;
        let mut fx = Outbox::default();
        s.menu(MenuEvent::Confirm, &mut c, &mut fx);
        assert!(matches!(
            fx.cmds.first(),
            Some(ConsoleCmd::SaveHost { addr, port: 9777, .. }) if addr == "decktower.local"
        ));
        assert!(matches!(fx.nav, Some(Nav::Pop)));
    }

    #[test]
    fn port_caps_at_five_digits() {
        let mut s = AddHostScreen::new();
        s.editing = Some(Field::Port);
        s.port.clear();
        s.text_input("123456789");
        assert_eq!(s.port, "12345");
        s.port.clear();
        s.text_input("x");
        assert!(s.port.is_empty(), "digits only");
    }

    /// A drag over the tray must not scroll the form under it.
    #[test]
    fn the_form_takes_a_drag_only_while_no_field_is_edited() {
        use crate::pointer::{Pointer, PointerKind};
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
        let mut s = AddHostScreen::new();
        s.render(
            surface.canvas(),
            Rect::from_xywh(0.0, 0.0, 1280.0, 800.0),
            1.0,
            1.0 / 60.0,
            &fonts,
            &mut Ctx::test(&mut settings, &library),
        );
        let row = s.list.row_rect(0).expect("the form drew");
        let drag = Pointer {
            x: f64::from(row.center_x()),
            y: f64::from(row.center_y()),
            kind: PointerKind::PanStart { horizontal: false },
        };
        s.editing = Some(Field::Port);
        let mut screen = crate::screens::Screen::AddHost(s);
        assert!(!screen.pan(drag), "the tray is up");
        if let crate::screens::Screen::AddHost(s) = &mut screen {
            s.editing = None;
        }
        assert!(screen.pan(drag), "the form takes it");
    }

    #[test]
    fn a_system_keyboard_never_uses_the_grid() {
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let deck = crate::screens::Device {
            system_keyboard: true,
            ..crate::screens::Device::test()
        };
        let mut c = Ctx {
            device: &deck,
            ..Ctx::test(&mut settings, &library)
        };
        let mut s = AddHostScreen::new();
        let mut fx = Outbox::default();
        s.list.cursor = 1;
        s.menu(MenuEvent::Confirm, &mut c, &mut fx);
        assert!(s.editing());
        assert!(s
            .menu(
                MenuEvent::Move(pf_client_core::menu_nav::MenuDir::Right),
                &mut c,
                &mut fx
            )
            .is_none());
        s.menu(MenuEvent::Back, &mut c, &mut fx);
        assert!(!s.editing());
        assert!(fx.nav.is_none(), "B closed the field, not the screen");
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
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let hosts = [listed(false)];
        let mut c = Ctx {
            hosts: &hosts,
            ..Ctx::test(&mut settings, &library)
        };
        let mut s = AddHostScreen::edit(&hosts[0]);
        let mut fx = Outbox::default();
        assert_eq!(
            s.items(&hosts),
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
        s.add = "100.64.0.6:99999".into();
        s.list.cursor = 5;
        s.menu(MenuEvent::Confirm, &mut c, &mut fx);
        assert!(fx.cmds.is_empty() && fx.nav.is_none() && fx.toast.is_some());
        assert_eq!(s.editing, Some(Field::Add));
        s.menu(MenuEvent::Back, &mut c, &mut fx);

        s.add = "100.64.0.6:9778".into();
        s.list.cursor = 5;
        let mut fx = Outbox::default();
        s.menu(MenuEvent::Confirm, &mut c, &mut fx);
        assert_eq!(
            fx.cmds,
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
        assert!(matches!(fx.nav, Some(Nav::Pop)));
    }

    /// An address row opens a menu only when there is something to do with it: Remove for one
    /// the player gave, Use while Keep this address is on, and nothing for the one in use.
    #[test]
    fn an_address_row_offers_what_can_be_done_with_it() {
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let acts = |keep, i: usize| {
            let host = listed(keep);
            AddHostScreen::acts_for(&host, &host.addrs[i])
        };
        assert_eq!(acts(false, 0), []);
        assert_eq!(acts(false, 1), [AddrAct::Remove]);
        assert_eq!(acts(false, 2), []);
        assert_eq!(acts(true, 0), []);
        assert_eq!(acts(true, 1), [AddrAct::Use, AddrAct::Remove]);
        assert_eq!(acts(true, 2), [AddrAct::Use]);

        let hosts = [listed(true)];
        let mut c = Ctx {
            hosts: &hosts,
            ..Ctx::test(&mut settings, &library)
        };
        let mut s = AddHostScreen::edit(&hosts[0]);
        let mut fx = Outbox::default();
        s.list.cursor = 1;
        s.menu(MenuEvent::Confirm, &mut c, &mut fx);
        assert!(s.picked.is_none(), "the address in use has no menu");

        s.list.cursor = 2;
        s.menu(MenuEvent::Confirm, &mut c, &mut fx);
        assert_eq!(s.title(), "100.64.0.5");
        s.menu(MenuEvent::Back, &mut c, &mut fx);
        assert!(s.picked.is_none() && fx.nav.is_none(), "B closed the menu");

        s.menu(MenuEvent::Confirm, &mut c, &mut fx);
        s.acts.cursor = 1;
        s.menu(MenuEvent::Confirm, &mut c, &mut fx);
        s.list.cursor = 3;
        s.menu(MenuEvent::Confirm, &mut c, &mut fx);
        s.menu(MenuEvent::Confirm, &mut c, &mut fx);
        let (key, port) = ("aa".to_string(), 9777);
        assert_eq!(
            fx.cmds,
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
        assert!(s.picked.is_none() && fx.nav.is_none(), "the form stays up");
    }

    /// The rows say what the list holds, and the listed form and an address's menu both draw.
    #[test]
    fn the_listed_form_draws_its_rows_and_its_menu() {
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let hosts = [listed(true)];
        let mut s = AddHostScreen::edit(&hosts[0]);
        let rows = s.rows(&hosts);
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

        let fonts = crate::theme::build_fonts().unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((1280, 800)).unwrap();
        let rect = Rect::from_wh(1280.0, 800.0);
        let ui = crate::theme::Frame::default();
        let mut fx = Outbox::default();
        for menu_up in [false, true] {
            let mut c = Ctx {
                hosts: &hosts,
                ui: &ui,
                ..Ctx::test(&mut settings, &library)
            };
            if menu_up {
                s.list.cursor = 2;
                s.menu(MenuEvent::Confirm, &mut c, &mut fx);
            }
            s.render(surface.canvas(), rect, 1.0, 1.0 / 60.0, &fonts, &mut c);
            assert_eq!(s.picked.is_some(), menu_up);
        }
    }

    /// A shell that sends no addresses keeps the Address and Port fields, and an unpinned
    /// host is found again by its record id after its address, and so its key, changed.
    #[test]
    fn the_form_follows_what_the_shell_sends() {
        let plain = HostRow::fixture("aa", "Desk");
        let s = AddHostScreen::edit(&plain);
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
        let s = AddHostScreen::edit(&unpinned);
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
}
