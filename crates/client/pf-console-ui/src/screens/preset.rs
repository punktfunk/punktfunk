//! A preset's own screens, reached from the Presets tab: where a new one starts, its menu, its
//! name, and its settings. The console never writes the catalog itself; each change leaves as
//! [`ConsoleCmd::SavePreset`] or [`ConsoleCmd::DeletePreset`] and comes back as the host's
//! next catalog push.
//!
//! The editor shows every row a preset can hold, at the preset's value over the global one.
//! A step pins that row's field ([`SettingsOverlay::pin`]), even at the global value; X clears
//! it, so the row follows the global value again. A row that is a page of its own (Shortcuts,
//! Quick actions) opens that page in the preset's [`Scope`]. [`view`] is what the screens look like.

use super::settings::rows::{
    adjust, advanced, hdr_asks_first, overrides_row, preset_field, preset_rows, RowAction, RowId,
    Section,
};
use crate::glyphs::{Hint, HintKey};
use crate::model::ConsoleCmd;
use crate::pointer::Pointer;
use crate::screens::{Admits, Ctx, EditField, Outbox, Screen, ScreenState, ScreenView, TextEntry};
use crate::store::PresetEntry;
use crate::theme::Fonts;
use crate::view::Hosted;
use crate::widgets::{blurb, type_text, Entry, ListMsg, MenuList, RowSpec};
use pf_client_core::menu_nav::{MenuEvent, MenuPulse};
use pf_client_core::presets::{SettingsOverlay, StreamPreset};
use pf_client_core::trust::Settings;
use pf_l10n::{client, common, console};
use skia_safe::{Canvas, Rect};
use std::borrow::Cow;
use std::sync::{Arc, Mutex, MutexGuard};

mod view;

fn save(id: &str, name: &str, overlay: &SettingsOverlay) -> ConsoleCmd {
    ConsoleCmd::SavePreset {
        id: id.into(),
        name: name.into(),
        overrides: serde_json::to_value(overlay).unwrap_or_default(),
    }
}

/// A preset under edit. Its editor and every page it opens share one, so each save carries
/// all the changes made under it.
pub(crate) struct PresetDraft {
    pub id: String,
    pub name: String,
    pub overlay: SettingsOverlay,
}

/// Where a page reads and writes its settings: the device's, or a preset's over them.
#[derive(Clone, Default)]
pub(crate) enum Scope {
    #[default]
    Global,
    Preset(Arc<Mutex<PresetDraft>>),
}

fn lock(draft: &Mutex<PresetDraft>) -> MutexGuard<'_, PresetDraft> {
    draft.lock().unwrap_or_else(|e| e.into_inner())
}

impl Scope {
    /// The settings the page shows: in preset scope, the preset's over the global ones.
    pub(crate) fn settings<'a>(&self, ctx: &'a Ctx) -> Cow<'a, Settings> {
        match self {
            Scope::Global => Cow::Borrowed(&*ctx.settings),
            Scope::Preset(d) => Cow::Owned(lock(d).overlay.apply(ctx.settings)),
        }
    }

    /// Runs `f` over the scope's settings and keeps what it did to `field`: the device's
    /// file, or the preset's overlay, sent to the host.
    pub(crate) fn write(
        &self,
        field: &str,
        ctx: &mut Ctx,
        fx: &mut Outbox,
        f: impl FnOnce(&mut Settings),
    ) {
        match self {
            Scope::Global => {
                ctx.write(|c| {
                    f(c.settings);
                    true
                });
            }
            Scope::Preset(d) => {
                let mut d = lock(d);
                let mut s = d.overlay.apply(ctx.settings);
                f(&mut s);
                d.overlay.pin(field, &s);
                fx.cmds.push(save(&d.id, &d.name, &d.overlay));
            }
        }
    }
}

// --- the menu --------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Item {
    Edit,
    Rename,
    Pin,
    Delete,
}

const ITEMS: [Item; 4] = [Item::Edit, Item::Rename, Item::Pin, Item::Delete];

pub(crate) struct PresetMenu {
    id: String,
    /// As the store last had it: a rename lands through the host.
    name: String,
    /// Delete fires on the second press.
    armed: bool,
}

pub(crate) enum MenuMsg {
    /// Focus came to a row.
    On(usize),
    /// OK on a row.
    Choose(usize),
    /// It is time to read the name again.
    Look,
}

impl PresetMenu {
    pub(crate) fn new(id: String, name: String) -> PresetMenu {
        PresetMenu {
            id,
            name,
            armed: false,
        }
    }

    /// This preset as the store has it now; nothing for one the store lost.
    fn stored(&self, ctx: &Ctx) -> Option<PresetEntry> {
        ctx.store.presets().into_iter().find(|p| p.id == self.id)
    }

    fn run(&mut self, item: Item, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let overlay = || self.stored(ctx).map(|p| p.overrides).unwrap_or_default();
        match item {
            Item::Edit => {
                let edit = PresetEdit::new(self.id.clone(), self.name.clone(), overlay());
                fx.push(Screen::PresetEdit(Hosted::of(edit)));
            }
            Item::Rename => {
                let name = PresetName::rename(self.id.clone(), self.name.clone(), overlay());
                fx.push(Screen::PresetName(name));
            }
            Item::Pin => {
                let pin = super::pin_hosts::PinHostsScreen::new(self.id.clone(), self.name.clone());
                fx.push(Screen::PinHosts(pin));
            }
            Item::Delete if !self.armed => {
                self.armed = true;
                return Some(MenuPulse::Boundary);
            }
            Item::Delete => {
                fx.cmds.push(ConsoleCmd::DeletePreset {
                    id: self.id.clone(),
                });
                fx.toast = Some(console::console_preset_deleted(&self.name));
                fx.pop();
            }
        }
        Some(MenuPulse::Confirm)
    }
}

impl ScreenState for PresetMenu {
    type Msg = MenuMsg;

    /// Arming is per row: focus on any other row disarms Delete.
    fn step(&mut self, msg: MenuMsg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        match msg {
            MenuMsg::On(i) => {
                self.armed &= ITEMS[i] == Item::Delete;
                Some(MenuPulse::Move)
            }
            MenuMsg::Choose(i) => self.run(ITEMS[i], ctx, fx),
            MenuMsg::Look => {
                if let Some(p) = self.stored(ctx) {
                    self.name = p.name;
                }
                None
            }
        }
    }

    fn title(&self) -> String {
        console::console_preset_title(&self.name)
    }

    fn hints(&self, _ctx: &Ctx) -> Vec<Hint> {
        vec![
            Hint::new(HintKey::Confirm, common::common_select()),
            Hint::new(HintKey::Back, common::common_back()),
        ]
    }
}

// --- the starter -----------------------------------------------------------------------------

/// Where a new preset starts: Empty names it first; Second screen saves the starter under a
/// free name and opens its settings, two presses from the Presets tab.
pub(crate) struct PresetStarter;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Starter {
    Empty,
    SecondScreen,
}

impl ScreenState for PresetStarter {
    /// The starter that was picked.
    type Msg = Starter;

    fn step(&mut self, from: Starter, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let next = match from {
            Starter::Empty => Screen::PresetName(PresetName::new()),
            Starter::SecondScreen => {
                let presets = ctx.store.presets();
                let p = StreamPreset::second_screen(|n| {
                    (presets.iter()).any(|other| other.name.eq_ignore_ascii_case(n))
                });
                fx.cmds.push(save(&p.id, &p.name, &p.overrides));
                Screen::PresetEdit(Hosted::of(PresetEdit::new(p.id, p.name, p.overrides)))
            }
        };
        fx.replace(next);
        Some(MenuPulse::Confirm)
    }

    fn title(&self) -> String {
        client::preset_new_title().into()
    }

    fn hints(&self, _ctx: &Ctx) -> Vec<Hint> {
        vec![
            Hint::new(HintKey::Confirm, common::common_select()),
            Hint::new(HintKey::Back, common::common_back()),
        ]
    }
}

// --- the name --------------------------------------------------------------------------------

pub(crate) struct PresetName {
    /// `None` makes a new preset.
    id: Option<String>,
    overlay: SettingsOverlay,
    name: String,
    list: MenuList,
    keyboard: TextEntry,
    editing: bool,
    error: Option<String>,
}

impl PresetName {
    /// A new preset: it overrides nothing until its editor sets something.
    pub(crate) fn new() -> PresetName {
        PresetName {
            id: None,
            overlay: SettingsOverlay::default(),
            name: String::new(),
            list: MenuList::new(),
            keyboard: TextEntry::default(),
            editing: true,
            error: None,
        }
    }

    pub(crate) fn rename(id: String, name: String, overlay: SettingsOverlay) -> PresetName {
        PresetName {
            id: Some(id),
            overlay,
            name,
            ..PresetName::new()
        }
    }

    /// A name is up to 40 printable characters.
    fn admits(text: &str, ch: char) -> bool {
        !ch.is_control() && text.chars().count() < 40
    }

    /// Typing clears a taken-name error; deleting leaves it up.
    fn typed(&mut self, before: usize) {
        if self.name.len() > before {
            self.error = None;
        }
    }

    /// A name no other preset has, any case. A new preset opens its editor next.
    fn save(&mut self, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let name = self.name.trim().to_string();
        if name.is_empty() {
            self.editing = true;
            return Some(MenuPulse::Boundary);
        }
        let taken = (ctx.store.presets().iter())
            .any(|p| Some(&p.id) != self.id.as_ref() && p.name.eq_ignore_ascii_case(&name));
        if taken {
            self.error = Some(client::preset_name_taken(&name));
            self.editing = false;
            return Some(MenuPulse::Boundary);
        }
        match &self.id {
            Some(id) => {
                fx.cmds.push(save(id, &name, &self.overlay));
                fx.pop();
            }
            None => {
                let id = pf_client_core::presets::new_preset_id();
                fx.cmds.push(save(&id, &name, &self.overlay));
                let edit = PresetEdit::new(id, name, self.overlay.clone());
                fx.replace(Screen::PresetEdit(Hosted::of(edit)));
            }
        }
        Some(MenuPulse::Confirm)
    }
}

impl ScreenView for PresetName {
    fn title(&self) -> String {
        match self.id {
            Some(_) => client::preset_rename_title().into(),
            None => client::preset_new_title().into(),
        }
    }

    fn edit_field(&self) -> Option<EditField> {
        let field = EditField {
            label: client::preset_name().into(),
            text: self.name.clone(),
            digits: false,
            secure: false,
        };
        self.editing.then_some(field)
    }

    fn field(&mut self) -> Option<(&mut String, Admits)> {
        self.editing.then_some((&mut self.name, Self::admits))
    }

    /// Typing clears a taken-name error.
    fn text_input(&mut self, typed: &str) {
        if let Some((name, admits)) = self.field() {
            let before = name.len();
            type_text(name, typed, admits);
            self.typed(before);
        }
    }

    /// Return closes the keyboard onto Save; the next Return saves.
    fn closed(&mut self, _ctx: &mut Ctx) {
        self.editing = false;
        self.list.cursor = 1;
    }

    fn menu(&mut self, ev: MenuEvent, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        if self.editing {
            let before = self.name.len();
            let (entry, pulse) = (self.keyboard).menu(ev, ctx.device, &mut self.name, Self::admits);
            self.typed(before);
            return match entry {
                Entry::Stay => pulse,
                Entry::Close => {
                    self.editing = false;
                    pulse
                }
                Entry::Done => self.save(ctx, fx),
            };
        }
        if ev == MenuEvent::Back {
            fx.pop();
            return None;
        }
        let (msg, pulse) = self.list.menu(ev, 2);
        match msg {
            ListMsg::Activate if self.list.cursor == 0 => {
                self.editing = true;
                Some(MenuPulse::Confirm)
            }
            ListMsg::Activate => self.save(ctx, fx),
            _ => pulse,
        }
    }

    fn pointer(&mut self, p: Pointer, ctx: &mut Ctx, fx: &mut Outbox) -> bool {
        let before = self.name.len();
        let tray = self
            .editing
            .then(|| (self.keyboard).pointer(p, ctx.device, &mut self.name, Self::admits));
        if let Some(entry) = tray.flatten() {
            self.typed(before);
            match entry {
                None => return false,
                Some(Entry::Stay) => {}
                Some(Entry::Close) => self.editing = false,
                Some(Entry::Done) => {
                    self.save(ctx, fx);
                }
            }
            return true;
        }
        let Some((msg, _)) = self.list.taken(p, 2) else {
            return false;
        };
        if matches!(msg, ListMsg::Activate) {
            if self.list.cursor == 0 {
                self.editing = true;
            } else {
                self.save(ctx, fx);
            }
        }
        true
    }

    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        if self.editing {
            return self.keyboard.hints(ctx.device, common::common_save());
        }
        vec![
            Hint::new(HintKey::Confirm, common::common_select()),
            Hint::new(HintKey::Back, common::common_cancel()),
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
        let text = (self.error.as_deref()).unwrap_or(console::console_preset_name_hint());
        let below = blurb(canvas, ui, fonts, text, rect, k);
        self.keyboard.seat(self.editing, ctx, dt);
        let tray_h = self.keyboard.reserve(k);
        let list_rect = Rect::from_ltrb(
            rect.left,
            below.top,
            rect.right,
            rect.bottom - tray_h as f32,
        );
        let mut field = RowSpec::field(
            client::preset_name(),
            self.name.clone(),
            client::preset_name_placeholder(),
        );
        field.caret = self.editing;
        let action = if self.id.is_some() {
            common::common_save()
        } else {
            common::common_create()
        };
        let rows = [field, RowSpec::action(action, !self.name.trim().is_empty())];
        self.list.lift = self.keyboard.lift(rect, k);
        self.list
            .render(canvas, ui, list_rect, &rows, fonts, k, dt, !self.editing);
        self.keyboard.render(canvas, ui, fonts, rect, k);
    }

    fn list(&self) -> Option<&MenuList> {
        Some(&self.list)
    }
}

// --- the settings ----------------------------------------------------------------------------

pub(crate) struct PresetEdit {
    draft: Arc<Mutex<PresetDraft>>,
}

/// What a person did to a row, by its place in [`PresetEdit::rows`].
pub(crate) enum EditMsg {
    /// OK: the row's own page over this preset, or one step on that goes round past the last value.
    Choose(usize),
    /// A step left (−1) or right (1).
    Change(usize, i32),
    /// The row follows the global value again.
    Clear(usize),
}

impl PresetEdit {
    pub(crate) fn new(id: String, name: String, overlay: SettingsOverlay) -> PresetEdit {
        PresetEdit {
            draft: Arc::new(Mutex::new(PresetDraft { id, name, overlay })),
        }
    }

    fn overlay(&self) -> SettingsOverlay {
        lock(&self.draft).overlay.clone()
    }

    fn save(&self) -> ConsoleCmd {
        let d = lock(&self.draft);
        save(&d.id, &d.name, &d.overlay)
    }

    /// `f` sees `ctx.settings` as the preset streams them: a copy of the global ones, under the
    /// overlay.
    fn in_preset<R>(&self, ctx: &Ctx, f: impl FnOnce(&mut Ctx) -> R) -> R {
        let mut settings = self.overlay().apply(ctx.settings);
        f(&mut Ctx {
            settings: &mut settings,
            ..*ctx
        })
    }

    /// The preset's rows. An advanced one shows under Show advanced, or while this preset
    /// overrides it, so no override is ever out of sight.
    fn rows(&self, ctx: &Ctx) -> Vec<(Section, RowId)> {
        let overlay = self.overlay();
        self.in_preset(ctx, |ctx| {
            let all = ctx.settings.show_advanced;
            (preset_rows(ctx).into_iter())
                .filter(|(_, id)| all || !advanced(*id) || overrides_row(*id, &overlay))
                .collect()
        })
    }

    /// Step the row at the preset's value and pin its field when the step moved it, even onto
    /// the global value. Android's safe-area mode is a device setting no preset holds: a
    /// Resolution step that moved only that steps on, or Native could never be left.
    fn change(
        &self,
        id: RowId,
        delta: i32,
        wrap: bool,
        ctx: &Ctx,
        fx: &mut Outbox,
    ) -> Option<MenuPulse> {
        let field = preset_field(id)?;
        if id == RowId::Hdr && delta > 0 && hdr_asks_first(ctx) {
            let scope = Scope::Preset(self.draft.clone());
            fx.push(Screen::Prompt(
                super::prompt::PromptScreen::hdr_without_headroom(scope),
            ));
            return Some(MenuPulse::Confirm);
        }
        let held = |s: &Settings| {
            let mut o = SettingsOverlay::default();
            o.pin(field, s);
            o
        };
        let before = self.overlay().apply(ctx.settings);
        let after = self.in_preset(ctx, |ctx| {
            if !adjust(id, delta, wrap, ctx) {
                return None;
            }
            let unheld = id == RowId::Resolution && held(&before) == held(ctx.settings);
            if unheld && !adjust(id, delta, wrap, ctx) {
                return None;
            }
            Some(ctx.settings.clone())
        });
        let Some(after) = after else {
            return Some(MenuPulse::Boundary);
        };
        if held(&before) != held(&after) {
            lock(&self.draft).overlay.pin(field, &after);
        }
        fx.cmds.push(self.save());
        Some(MenuPulse::Move)
    }

    fn clear(&self, id: RowId, fx: &mut Outbox) -> Option<MenuPulse> {
        if !lock(&self.draft).overlay.clear(preset_field(id)?) {
            return Some(MenuPulse::Boundary);
        }
        fx.cmds.push(self.save());
        Some(MenuPulse::Confirm)
    }
}

impl ScreenState for PresetEdit {
    type Msg = EditMsg;

    fn step(&mut self, msg: EditMsg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let (EditMsg::Choose(i) | EditMsg::Change(i, _) | EditMsg::Clear(i)) = msg;
        let (_, id) = *self.rows(ctx).get(i)?;
        match msg {
            EditMsg::Choose(_) => {
                let Some(RowAction::Open(page)) = id.action() else {
                    return self.change(id, 1, true, ctx, fx);
                };
                // The editor lists no preset of the Presets tab, so that tab's catalogue is empty.
                let page = page.screen(Scope::Preset(self.draft.clone()), &[], ctx, fx);
                fx.push(page);
                Some(MenuPulse::Confirm)
            }
            EditMsg::Change(_, by) => self.change(id, by, false, ctx, fx),
            EditMsg::Clear(_) => self.clear(id, fx),
        }
    }

    fn title(&self) -> String {
        console::console_preset_title(&lock(&self.draft).name)
    }

    fn hints(&self, _ctx: &Ctx) -> Vec<Hint> {
        vec![
            Hint::new(HintKey::Adjust, common::common_change()),
            Hint::new(HintKey::Tertiary, console::console_hint_use_global()),
            Hint::new(HintKey::Back, common::common_done()),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::motionprobe::{Rules, DT};
    use crate::pointer::PointerKind;
    use crate::screens::{Focus, Nav};
    use crate::testbed::Testbed;
    use crate::theme::Frame;
    use crate::view::Drawn;
    use pf_client_core::menu_nav::MenuDir;

    fn with_ctx<R>(f: impl FnOnce(&mut Ctx) -> R) -> R {
        let mut settings = Settings::default();
        let library = crate::library::LibraryShared::default();
        let mut ctx = Ctx::test(&mut settings, &library);
        f(&mut ctx)
    }

    fn saved(fx: &Outbox) -> SettingsOverlay {
        match fx.cmds.last() {
            Some(ConsoleCmd::SavePreset { overrides, .. }) => {
                serde_json::from_value(overrides.clone()).unwrap()
            }
            other => panic!("no save: {other:?}"),
        }
    }

    fn editor() -> Testbed<Hosted<PresetEdit>> {
        let edit = PresetEdit::new("p1".into(), "Couch".into(), SettingsOverlay::default());
        Testbed::new(Hosted::of(edit), &[])
    }

    /// The row called this gets focus.
    fn on(bed: &mut Testbed<Hosted<PresetEdit>>, id: RowId) {
        bed.with(|s, ctx, fx| {
            s.catch_up(ctx, fx);
            fx.focus = Some(Focus::On(format!("{id:?}")));
            s.follow(ctx, fx);
        });
        assert_eq!(bed.focus(), Some(format!("{id:?}")), "a preset row");
    }

    /// A step pins only its row's field and saves, even back on the global value; X puts it
    /// back on the global.
    #[test]
    fn a_step_overrides_and_x_clears() {
        let mut bed = editor();
        bed.frames(1);
        on(&mut bed, RowId::Hdr);
        let global = Settings::default().hdr_enabled;
        bed.pad(MenuEvent::Confirm);
        let only_hdr = SettingsOverlay {
            hdr_enabled: Some(!global),
            ..Default::default()
        };
        assert_eq!(saved(&bed.fx), only_hdr);
        bed.pad(MenuEvent::Confirm);
        assert_eq!(
            saved(&bed.fx).hdr_enabled,
            Some(global),
            "equal to the global is still a pin"
        );
        bed.fx = Outbox::default();
        bed.pad(MenuEvent::Tertiary);
        let cleared = saved(&bed.fx).hdr_enabled;
        assert_eq!(cleared, None, "back on the global value");
    }

    /// On a phone the step from Native lands on the first size, not on the safe-area slot
    /// the preset cannot hold.
    #[test]
    fn a_preset_resolution_steps_past_the_safe_area_slot() {
        let mut bed = editor();
        bed.device = crate::screens::Device {
            platform: crate::platform::Platform::Android,
            fallback_ui: true,
            ..crate::screens::Device::test()
        };
        bed.frames(1);
        on(&mut bed, RowId::Resolution);
        let pulse = bed.go(MenuDir::Right);
        assert!(matches!(pulse, Some(MenuPulse::Move)));
        let o = saved(&bed.fx);
        assert_eq!((o.width, o.height), (Some(1280), Some(720)));
    }

    /// Only rows a preset can hold are listed, each under its section.
    #[test]
    fn the_editor_lists_only_preset_rows() {
        let s = PresetEdit::new("p1".into(), "Couch".into(), SettingsOverlay::default());
        let rows = with_ctx(|ctx| s.rows(ctx));
        assert!(!rows.is_empty());
        assert!(rows.iter().all(|(_, id)| preset_field(*id).is_some()));
        assert!(!rows.iter().any(|(_, id)| *id == RowId::Palette));
    }

    /// A new name saves an empty preset and opens its editor; a taken name stays put.
    #[test]
    fn naming_a_new_preset_opens_its_editor() {
        let mut s = PresetName::new();
        s.text_input("Travel");
        let mut fx = Outbox::default();
        with_ctx(|ctx| s.menu(MenuEvent::Back, ctx, &mut fx));
        with_ctx(|ctx| {
            s.menu(MenuEvent::Move(MenuDir::Down), ctx, &mut fx);
            s.menu(MenuEvent::Confirm, ctx, &mut fx)
        });
        assert!(
            matches!(fx.cmds.last(), Some(ConsoleCmd::SavePreset { name, .. }) if name == "Travel")
        );
        assert!(
            matches!(fx.nav, Some(Nav::Replace(ref b)) if matches!(**b, Screen::PresetEdit(_)))
        );
    }

    /// Second screen saves the starter and opens its settings in one press; Empty names first.
    #[test]
    fn the_second_screen_starter_saves_and_opens_its_settings() {
        let mut bed = Testbed::new(Hosted::of(PresetStarter), &[]);
        bed.pad(MenuEvent::Confirm);
        assert!(bed.fx.cmds.is_empty());
        assert!(
            matches!(bed.fx.nav.take(), Some(Nav::Replace(b)) if matches!(*b, Screen::PresetName(_)))
        );

        bed.go(MenuDir::Down);
        bed.pad(MenuEvent::Confirm);
        let fx = &bed.fx;
        let Some(ConsoleCmd::SavePreset { name, .. }) = fx.cmds.last() else {
            panic!("no save: {:?}", fx.cmds);
        };
        assert_eq!(name, "Second screen");
        let only_the_screen = SettingsOverlay {
            host_screen: Some("second".into()),
            ..Default::default()
        };
        assert_eq!(saved(fx), only_the_screen);
        assert!(
            matches!(fx.nav, Some(Nav::Replace(ref b)) if matches!(**b, Screen::PresetEdit(_)))
        );
    }

    /// The Host screen row steps from the host card's pick through the roles to each known
    /// host's monitors; back on the first it pins nothing.
    #[test]
    fn the_host_screen_row_steps_through_the_roles_and_monitors() {
        use pf_client_core::display_targets::{Target, Targets};
        let mut bed = editor();
        bed.hosts = vec![crate::model::HostRow {
            screens: Some(Targets {
                targets: vec![Target {
                    id: "HDMI-A-1".into(),
                    label: "LG TV".into(),
                    ..Target::default()
                }],
                ..Targets::default()
            }),
            ..crate::model::HostRow::fixture("aa", "Tower")
        }];
        bed.frames(1);
        on(&mut bed, RowId::HostScreen);
        let says = |bed: &mut Testbed<Hosted<PresetEdit>>, value: &str| {
            let said = bed.spoken().expect("a row has focus");
            assert!(said.ends_with(&format!(", {value}")), "{said}");
        };
        says(&mut bed, "As on the host card");
        let mut picks = Vec::new();
        for _ in 0..4 {
            bed.go(MenuDir::Right);
            picks.push(saved(&bed.fx).host_screen.unwrap_or_default());
        }
        assert_eq!(picks, ["only", "main", "second", "monitor:HDMI-A-1"]);
        says(&mut bed, "LG TV \u{b7} HDMI-A-1 \u{2014} Tower");
        for _ in 0..4 {
            bed.go(MenuDir::Left);
        }
        assert_eq!(
            saved(&bed.fx),
            SettingsOverlay::default(),
            "the card's pick is no pin"
        );
    }

    fn menu() -> Testbed<Hosted<PresetMenu>> {
        let menu = PresetMenu::new("p1".into(), "Couch".into());
        Testbed::new(Hosted::of(menu), &[])
    }

    /// Delete arms first, then sends one DeletePreset and leaves.
    #[test]
    fn delete_arms_before_it_fires() {
        let mut bed = menu();
        for _ in 0..3 {
            bed.go(MenuDir::Down);
        }
        bed.pad(MenuEvent::Confirm);
        assert!(bed.fx.cmds.is_empty());
        bed.pad(MenuEvent::Confirm);
        let gone = ConsoleCmd::DeletePreset { id: "p1".into() };
        assert_eq!(bed.fx.cmds, vec![gone]);
        assert!(matches!(bed.fx.nav, Some(Nav::Pop)));
    }

    /// A pointer press on another row disarms Delete, as a pad move off it does.
    #[test]
    fn a_press_on_another_row_disarms_delete() {
        let mut bed = menu();
        bed.settle();
        for row in ["#3", "#0", "#3"] {
            let at = bed.place(row).center();
            assert!(bed.point(at, PointerKind::Press));
        }
        let deletes = |c: &ConsoleCmd| matches!(c, ConsoleCmd::DeletePreset { .. });
        assert!(
            !bed.fx.cmds.iter().any(deletes),
            "Edit in between: this Delete only arms"
        );
        assert!(bed.screen.armed);
    }

    /// A rename lands through the host. The title follows it within half a second, and for a preset
    /// the store lost it stays.
    #[test]
    fn the_title_follows_a_rename() {
        let mut bed = menu();
        let titled = |bed: &mut Testbed<Hosted<PresetMenu>>, seconds: f64| {
            bed.frames((seconds / bed.dt) as usize + 1);
            bed.screen.title()
        };
        assert_eq!(
            titled(&mut bed, 0.5),
            console::console_preset_title("Couch")
        );
        bed.store
            .set_presets(vec![PresetEntry::named("p1", "Sofa")]);
        assert_eq!(titled(&mut bed, 0.5), console::console_preset_title("Sofa"));
        bed.store.set_presets(Vec::new());
        assert_eq!(titled(&mut bed, 0.5), console::console_preset_title("Sofa"));
    }

    /// A screen that comes and then takes one input after the other, each frame held against the
    /// rules of motion.
    fn by_the_rules<S: Drawn>(open: fn() -> S, inputs: &[fn(&mut Testbed<Hosted<S>>)]) {
        for (k, reduced) in [(1.35, false), (1.0, true)] {
            let mut bed = Testbed::new(Hosted::of(open()), &[]);
            (bed.k, bed.dt) = (k, DT);
            bed.ui = Frame::new(bed.ui.ink, reduced, false, 0.0);
            let mut rules = Rules::new(k, reduced, 0.5);
            // The soft edges blur on the CPU here, and move nothing.
            crate::textprobe::set_bare(true);
            (0..200).for_each(|_| bed.frame_by(&mut rules));
            for input in inputs {
                rules.acted();
                input(&mut bed);
                (0..120).for_each(|_| bed.frame_by(&mut rules));
            }
            crate::textprobe::set_bare(false);
            let broken = rules.rest(|n| n.starts_with('#'));
            assert!(broken.is_empty(), "{broken:?} at {k}");
        }
    }

    fn down<S: Drawn>(bed: &mut Testbed<Hosted<S>>) {
        bed.go(MenuDir::Down);
    }

    #[test]
    fn the_menu_moves_by_the_rules() {
        let open = || PresetMenu::new("p1".into(), "Couch".into());
        // A press dips the plate at once, so what it does comes without one.
        let arm = |bed: &mut Testbed<Hosted<PresetMenu>>| {
            bed.with(|s, ctx, fx| s.tell(MenuMsg::Choose(3), ctx, fx));
        };
        let up = |bed: &mut Testbed<Hosted<PresetMenu>>| {
            bed.go(MenuDir::Up);
        };
        by_the_rules(open, &[down, down, down, down, arm, up]);
    }

    #[test]
    fn the_starter_moves_by_the_rules() {
        by_the_rules(|| PresetStarter, &[down, down]);
    }

    /// Down past what the screen holds and one value on. An advanced row that was there only for
    /// its override goes with it.
    #[test]
    fn the_editor_moves_by_the_rules() {
        let open = || {
            let mut over = SettingsOverlay::default();
            let rows = with_ctx(|ctx| preset_rows(ctx)).into_iter();
            for field in rows
                .filter(|r| advanced(r.1))
                .filter_map(|r| preset_field(r.1))
            {
                over.pin(field, &Settings::default());
            }
            PresetEdit::new("p1".into(), "Couch".into(), over)
        };
        let right = |bed: &mut Testbed<Hosted<PresetEdit>>| {
            bed.go(MenuDir::Right);
        };
        let clear = |bed: &mut Testbed<Hosted<PresetEdit>>| {
            bed.pad(MenuEvent::Tertiary);
        };
        by_the_rules(
            open,
            &[down, right, down, down, down, down, down, clear, clear],
        );
    }
}
