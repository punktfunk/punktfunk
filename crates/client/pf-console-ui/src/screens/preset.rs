//! A preset's own screens, reached from the Presets tab: where a new one starts, its menu, its
//! name, and its settings. The console never writes the catalog itself; each change leaves as
//! [`ConsoleCmd::SavePreset`] or [`ConsoleCmd::DeletePreset`] and comes back as the host's
//! next catalog push.
//!
//! The editor is the Settings page over a preset: the sections that hold a row a preset can hold, at
//! the preset's value over the global one.
//! A step pins that row's field ([`SettingsOverlay::pin`]), even at the global value; X clears
//! it, so the row follows the global value again. A row that is a page of its own (Shortcuts,
//! Quick actions) opens that page in the preset's [`Scope`]. [`view`] is what the screens look like.

use super::settings::rows::{
    adjust, advanced, hdr_asks_first, overrides_row, preset_field, preset_rows, row_spec, step_cue,
    RowAction, RowId, Section, TABS,
};
use super::settings::{place, step_hint, Msg as EditMsg, SettingsScreen, STRIP};
use crate::glyphs::{button_name, Hint, HintKey};
use crate::model::ConsoleCmd;
use crate::screens::{Ctx, Device, Focus, Outbox, Screen, ScreenState};
use crate::store::PresetEntry;
use crate::view::kit::{Typed, Typing};
use crate::view::Hosted;
use crate::widgets::Entry;
use pf_client_core::menu_nav::MenuPulse;
use pf_client_core::presets::{SettingsOverlay, StreamPreset};
use pf_client_core::trust::Settings;
use pf_l10n::{client, common, console};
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
    Close,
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
                let (id, name) = (self.id.clone(), self.name.clone());
                let name = PresetName::rename(id, name, overlay(), ctx.device);
                fx.push(Screen::PresetName(Hosted::of(name)));
            }
            Item::Pin => {
                let pin = super::pin_hosts::PinHosts::new(self.id.clone(), self.name.clone());
                fx.push(Screen::PinHosts(Hosted::of(pin)));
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
            MenuMsg::Close => {
                fx.pop();
                None
            }
            MenuMsg::Look => {
                if let Some(p) = self.stored(ctx) {
                    self.name = p.name;
                }
                None
            }
        }
    }

    /// The sheet says it.
    fn title(&self) -> String {
        String::new()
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
    /// The starter that was picked, or none: Back.
    type Msg = Option<Starter>;

    fn step(&mut self, from: Option<Starter>, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let Some(from) = from else {
            fx.pop();
            return None;
        };
        let next = match from {
            Starter::Empty => Screen::PresetName(Hosted::of(PresetName::new(ctx.device))),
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

    /// The sheet says it.
    fn title(&self) -> String {
        String::new()
    }

    fn hints(&self, _ctx: &Ctx) -> Vec<Hint> {
        vec![
            Hint::new(HintKey::Confirm, common::common_select()),
            Hint::new(HintKey::Back, common::common_back()),
        ]
    }
}

// --- the name --------------------------------------------------------------------------------

/// The name and the row that saves it, by their ids. The page calls the name its field.
const NAME: &str = "field";
const SAVE: &str = "save";

pub(crate) struct PresetName {
    /// `None` makes a new preset.
    id: Option<String>,
    /// Boxed: the screen is a variant of one enum.
    overlay: Box<SettingsOverlay>,
    name: String,
    /// The name takes what is typed. It does so from the start.
    open: Option<Typing>,
    error: Option<String>,
}

pub(crate) enum NameMsg {
    /// OK on the name, or on the row that saves it.
    Open,
    Save,
    Typed(Typed),
}

impl PresetName {
    /// A new preset: it overrides nothing until its editor sets something.
    pub(crate) fn new(device: &Device) -> PresetName {
        PresetName {
            id: None,
            overlay: Box::default(),
            name: String::new(),
            open: Some(Typing::new(device)),
            error: None,
        }
    }

    pub(crate) fn rename(
        id: String,
        name: String,
        overlay: SettingsOverlay,
        device: &Device,
    ) -> PresetName {
        PresetName {
            id: Some(id),
            overlay: Box::new(overlay),
            name,
            ..PresetName::new(device)
        }
    }

    /// A name is up to 40 printable characters.
    fn admits(text: &str, ch: char) -> bool {
        !ch.is_control() && text.chars().count() < 40
    }

    /// The field closes, and `to` has focus.
    fn close(&mut self, to: &str, fx: &mut Outbox) {
        if self.open.take().is_some() {
            fx.focus = Some(Focus::On(to.into()));
        }
    }

    /// Typing clears a taken-name error; deleting leaves it up. Return on a keyboard goes on to the
    /// row that saves, so that the next one saves.
    fn typed(&mut self, typed: Typed, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let to = match typed {
            Typed::Return => SAVE,
            _ => NAME,
        };
        let before = self.name.len();
        let typing = self.open?;
        let (entry, pulse) = typing.step(typed, &mut self.name, Self::admits, fx);
        if self.name.len() > before {
            self.error = None;
        }
        match entry {
            Entry::Stay => pulse,
            Entry::Close => {
                self.close(to, fx);
                pulse
            }
            Entry::Done => self.save(ctx, fx),
        }
    }

    /// A name no other preset has, any case. A new preset opens its editor next.
    fn save(&mut self, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let name = self.name.trim().to_string();
        if name.is_empty() {
            self.open.get_or_insert(Typing::new(ctx.device));
            return Some(MenuPulse::Boundary);
        }
        let taken = (ctx.store.presets().iter())
            .any(|p| Some(&p.id) != self.id.as_ref() && p.name.eq_ignore_ascii_case(&name));
        if taken {
            self.error = Some(client::preset_name_taken(&name));
            self.close(NAME, fx);
            return Some(MenuPulse::Fail);
        }
        match &self.id {
            Some(id) => {
                fx.cmds.push(save(id, &name, &self.overlay));
                fx.pop();
            }
            None => {
                let id = pf_client_core::presets::new_preset_id();
                fx.cmds.push(save(&id, &name, &self.overlay));
                let edit = PresetEdit::new(id, name, (*self.overlay).clone());
                fx.replace(Screen::PresetEdit(Hosted::of(edit)));
            }
        }
        Some(MenuPulse::Confirm)
    }
}

impl ScreenState for PresetName {
    type Msg = NameMsg;

    fn step(&mut self, msg: NameMsg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        match msg {
            NameMsg::Open => {
                self.open = Some(Typing::new(ctx.device));
                Some(MenuPulse::Confirm)
            }
            NameMsg::Save => self.save(ctx, fx),
            NameMsg::Typed(typed) => self.typed(typed, ctx, fx),
        }
    }

    fn title(&self) -> String {
        match self.id {
            Some(_) => client::preset_rename_title().into(),
            None => client::preset_new_title().into(),
        }
    }

    fn title_icon(&self) -> Option<&'static str> {
        Some("settings")
    }

    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        match &self.open {
            Some(typing) => typing.hints(ctx.device, common::common_save()),
            None => vec![
                Hint::new(HintKey::Confirm, common::common_select()),
                Hint::new(HintKey::Back, common::common_cancel()),
            ],
        }
    }
}

// --- the settings ----------------------------------------------------------------------------

pub(crate) struct PresetEdit {
    draft: Arc<Mutex<PresetDraft>>,
    /// What the preset overrode as the page opened. Boxed: the screen is a variant of one enum.
    was: Box<SettingsOverlay>,
    /// The section on show, by its place in [`TABS`], and whether focus is on the sections.
    tab: usize,
    strip: bool,
    /// The row that had focus last in each section, and where it stood there.
    left: [Option<(RowId, usize)>; TABS.len()],
}

impl PresetEdit {
    pub(crate) fn new(id: String, name: String, overlay: SettingsOverlay) -> PresetEdit {
        PresetEdit {
            was: Box::new(overlay.clone()),
            draft: Arc::new(Mutex::new(PresetDraft { id, name, overlay })),
            tab: 0,
            strip: false,
            left: [None; TABS.len()],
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

    /// The preset's rows. An advanced one shows under Show advanced, or where this preset overrides
    /// it, so no override is ever out of sight. One that follows the global value again keeps its
    /// place until the page closes.
    fn rows(&self, ctx: &Ctx) -> Vec<(Section, RowId)> {
        let overlay = self.overlay();
        self.in_preset(ctx, |ctx| {
            let all = ctx.settings.show_advanced;
            (preset_rows(ctx).into_iter())
                .filter(|(_, id)| {
                    let own = overrides_row(*id, &overlay) || overrides_row(*id, &self.was);
                    all || !advanced(*id) || own
                })
                .collect()
        })
    }

    /// The sections that hold a row, by their places in [`TABS`], and which of them is on show: the
    /// first one until another is picked.
    fn sections(&self, rows: &[(Section, RowId)]) -> (Vec<usize>, usize) {
        let holds = |i: &usize| rows.iter().any(|(section, _)| *section == TABS[*i].0);
        let all: Vec<usize> = (0..TABS.len()).filter(holds).collect();
        let at = all.iter().position(|i| *i == self.tab).unwrap_or(0);
        (all, at)
    }

    /// The rows of the section on show, and the place of the one that has focus or had it last.
    fn shown(&self, ctx: &Ctx) -> (Vec<RowId>, usize) {
        let rows = self.rows(ctx);
        let (sections, at) = self.sections(&rows);
        let Some(tab) = sections.get(at) else {
            return (Vec::new(), 0);
        };
        let of = rows.iter().filter(|(section, _)| *section == TABS[*tab].0);
        let ids: Vec<RowId> = of.map(|(_, id)| *id).collect();
        let at = place(self.left[*tab], &ids);
        (ids, at)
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
            fx.push(Screen::Prompt(Hosted::of(
                super::prompt::Question::hdr_without_headroom(scope),
            )));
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
            Some((ctx.settings.clone(), step_cue(id, ctx)))
        });
        let Some((after, cue)) = after else {
            return Some(MenuPulse::Boundary);
        };
        if held(&before) != held(&after) {
            lock(&self.draft).overlay.pin(field, &after);
        }
        fx.cmds.push(self.save());
        Some(cue)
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
        let (rows, at) = self.shown(ctx);
        match msg {
            EditMsg::Strip => self.strip = true,
            EditMsg::On(i) => {
                self.strip = false;
                let (sections, on) = self.sections(&self.rows(ctx));
                self.tab = *sections.get(on)?;
                self.left[self.tab] = rows.get(i).map(|row| (*row, i));
            }
            EditMsg::Show(to) => {
                self.tab = *self.sections(&self.rows(ctx)).0.get(to)?;
                return Some(MenuPulse::Tab);
            }
            EditMsg::Rows => SettingsScreen::stand(*rows.get(at)?, fx),
            EditMsg::Back if self.strip => {
                fx.pop();
                return None;
            }
            EditMsg::Back => {
                fx.focus = Some(Focus::On(STRIP.into()));
                return Some(MenuPulse::Back);
            }
            EditMsg::Choose(i) => {
                let id = *rows.get(i)?;
                let Some(RowAction::Open(page)) = id.action() else {
                    return self.change(id, 1, true, ctx, fx);
                };
                // The editor lists no preset of the Presets tab, so that tab's catalogue is empty.
                let page = page.screen(Scope::Preset(self.draft.clone()), &[], ctx, fx);
                fx.push(page);
                return Some(MenuPulse::Confirm);
            }
            EditMsg::Change(i, by) => return self.change(*rows.get(i)?, by, false, ctx, fx),
            EditMsg::Clear(i) => return self.clear(*rows.get(i)?, fx),
            // A preset's rows type nothing, and its catalogue is its own draft.
            EditMsg::Enter | EditMsg::Seek(..) | EditMsg::Type | EditMsg::Typed(_) => return None,
            EditMsg::Look => return None,
        }
        Some(MenuPulse::Move)
    }

    fn title(&self) -> String {
        console::console_preset_title(&lock(&self.draft).name)
    }

    fn title_icon(&self) -> Option<&'static str> {
        Some("settings")
    }

    /// What the dot on a row says, and which button takes it away.
    fn title_line(&self, ctx: &Ctx) -> Option<String> {
        let clear = button_name(HintKey::Tertiary, ctx.ui.glyphs);
        Some(console::console_preset_editor_hint(clear))
    }

    fn announcement(&self, ctx: &Ctx) -> Option<String> {
        let (sections, at) = self.sections(&self.rows(ctx));
        let on = sections.get(at).filter(|_| self.strip);
        on.map(|tab| TABS[*tab].0.spoken().into())
    }

    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        let (rows, at) = self.shown(ctx);
        let ok = |words| Some(Hint::new(HintKey::Confirm, words));
        let hints = match rows.get(at).filter(|_| !self.strip) {
            None => [ok(console::console_hint_rows()), None],
            Some(id) => {
                let own = overrides_row(*id, &self.overlay());
                let steps = || self.in_preset(ctx, |ctx| row_spec(*id, ctx, &[]).adjustable);
                let clear = || Hint::new(HintKey::Tertiary, console::console_hint_use_global());
                match id.action() {
                    Some(_) => [ok(common::common_open()), own.then(clear)],
                    None => [step_hint(steps()), own.then(clear)],
                }
            }
        };
        let back = Hint::new(HintKey::Back, common::common_back());
        hints.into_iter().flatten().chain([back]).collect()
    }

    /// Back leads from a row to the sections, which the legend says on this page.
    fn names_every_key(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::Key;
    use crate::pointer::PointerKind;
    use crate::screens::{Nav, ScreenView};
    use crate::testbed::Testbed;
    use crate::view::Drawn;
    use pf_client_core::menu_nav::{MenuDir, MenuEvent};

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

    /// The row called this gets focus, in its section.
    fn on(bed: &mut Testbed<Hosted<PresetEdit>>, id: RowId) {
        bed.with(|s, ctx, fx| {
            let rows = s.rows(ctx);
            let (section, _) = rows.iter().find(|(_, row)| *row == id).expect("a row");
            let holds = |tab: &usize| TABS[*tab].0 == *section;
            let to = s.sections(&rows).0.iter().position(holds).unwrap();
            s.tell(EditMsg::Show(to), ctx, fx);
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
        assert!(matches!(pulse, Some(MenuPulse::Adjust(1..))));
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

    /// A new name saves an empty preset and opens its editor.
    #[test]
    fn naming_a_new_preset_opens_its_editor() {
        let mut bed = naming();
        bed.text("Travel");
        bed.pad(MenuEvent::Back);
        bed.frames(1);
        bed.go(MenuDir::Left);
        assert_eq!(
            bed.focus().as_deref(),
            Some(SAVE),
            "it stands beside the name"
        );
        bed.pad(MenuEvent::Confirm);
        assert!(
            matches!(bed.fx.cmds.last(), Some(ConsoleCmd::SavePreset { name, .. }) if name == "Travel")
        );
        assert!(
            matches!(bed.fx.nav, Some(Nav::Replace(ref b)) if matches!(**b, Screen::PresetEdit(_)))
        );
    }

    /// The form of a new preset, whose name takes what is typed from the start.
    fn naming() -> Testbed<Hosted<PresetName>> {
        let mut bed = Testbed::new(Hosted::of(PresetName::new(&Device::test())), &[]);
        bed.frames(1);
        bed
    }

    /// A taken name stays put with its error, which typing clears and deleting does not. An empty
    /// one opens the field.
    #[test]
    fn a_taken_name_says_so_until_something_is_typed() {
        let mut bed = naming();
        bed.store
            .set_presets(vec![PresetEntry::named("p1", "Couch")]);
        bed.pad(MenuEvent::Secondary);
        assert!(bed.screen.open.is_some(), "nothing to save");
        bed.text("couch ");
        bed.pad(MenuEvent::Secondary);
        assert_eq!(bed.screen.error, Some(client::preset_name_taken("couch")));
        assert!(bed.fx.cmds.is_empty() && bed.screen.open.is_none());
        assert_eq!(bed.focus().as_deref(), Some(NAME));
        bed.pad(MenuEvent::Confirm);
        bed.key(Key::Backspace);
        assert!(bed.screen.error.is_some());
        bed.text("2");
        assert_eq!(bed.screen.error, None);
        bed.key(Key::Return);
        assert_eq!(bed.focus().as_deref(), Some(SAVE), "the next Return saves");
        bed.pad(MenuEvent::Confirm);
        assert_eq!(bed.fx.cmds.len(), 1);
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
            bed.with(|s, ctx, _| s.props(ctx)).title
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

    /// Back leaves the keyboard for the name, and OK there opens it on the key that had focus.
    #[test]
    fn the_name_opens_again_on_its_last_key() {
        let mut bed = naming();
        bed.go(MenuDir::Right);
        let key = bed.focus();
        assert_eq!(key.as_deref(), Some("key 1 1"));
        bed.pad(MenuEvent::Back);
        bed.settle();
        assert_eq!(bed.focus().as_deref(), Some(NAME));
        bed.pad(MenuEvent::Confirm);
        bed.settle();
        assert_eq!(bed.focus(), key);
    }

    fn down<S: Drawn>(bed: &mut Testbed<Hosted<S>>) {
        bed.go(MenuDir::Down);
    }

    fn up<S: Drawn>(bed: &mut Testbed<Hosted<S>>) {
        bed.go(MenuDir::Up);
    }

    // A press dips the plate at once, so what an OK does comes without one below.

    #[test]
    fn the_menu_moves_by_the_rules() {
        let arm: fn(&mut Testbed<_>) = |bed| {
            bed.with(|s: &mut Hosted<PresetMenu>, ctx, fx| s.tell(MenuMsg::Choose(3), ctx, fx));
        };
        Testbed::walk(menu, 120, &[down, down, down, down, arm, up]);
    }

    #[test]
    fn the_starter_moves_by_the_rules() {
        let bed = || Testbed::new(Hosted::of(PresetStarter), &[]);
        Testbed::walk(bed, 120, &[down, down]);
    }

    /// The keyboard goes, focus steps to Save and back, and the keyboard comes again.
    #[test]
    fn the_name_moves_by_the_rules() {
        let back: fn(&mut Testbed<_>) = |bed| _ = bed.pad(MenuEvent::Back);
        let open: fn(&mut Testbed<_>) = |bed| {
            bed.with(|s: &mut Hosted<PresetName>, ctx, fx| s.tell(NameMsg::Open, ctx, fx));
        };
        let left: fn(&mut Testbed<_>) = |bed| _ = bed.go(MenuDir::Left);
        let right: fn(&mut Testbed<_>) = |bed| _ = bed.go(MenuDir::Right);
        let named = || {
            let mut bed = naming();
            bed.text("Travel");
            bed
        };
        Testbed::walk(named, 300, &[back, left, right, open, down, back]);
    }

    /// Where the screen is not wide, the words over the legend stand on the shell's tray, which reaches up
    /// over them.
    #[test]
    fn the_words_over_the_legend_stand_on_the_shells_tray() {
        let lead = crate::widgets::TRAY_LEAD as f32;
        for wide in [1280.0, 800.0, 390.0] {
            let mut bed = editor();
            bed.frames(1);
            on(&mut bed, RowId::Bitrate);
            bed.rect.right = wide;
            bed.settle();
            let foot = bed.rect.bottom;
            let all = bed.screen.tree().stand();
            let words = all.into_iter().find(|(_, id, ..)| id == "explainer");
            let (_, _, words, _) = words.expect("the row has words");
            let tray = Screen::PresetEdit(bed.screen).trays().1;
            if wide == 1280.0 {
                assert!(tray < 2.0 * lead, "they stand beside the rows: {tray}");
            } else {
                assert!(foot - tray < words.top, "{wide}: {tray} and {words:?}");
            }
        }
    }

    /// Down past what the screen holds and one value on. An advanced row that is there only for its
    /// override stays when that is taken away.
    #[test]
    fn the_editor_moves_by_the_rules() {
        let open = || {
            let mut over = SettingsOverlay::default();
            let rows = with_ctx(|ctx| preset_rows(ctx)).into_iter();
            let fields = rows.filter(|r| advanced(r.1)).map(|r| preset_field(r.1));
            for field in fields.flatten() {
                over.pin(field, &Settings::default());
            }
            let edit = PresetEdit::new("p1".into(), "Couch".into(), over);
            Testbed::new(Hosted::of(edit), &[])
        };
        let right: fn(&mut Testbed<_>) = |bed| _ = bed.go(MenuDir::Right);
        let clear: fn(&mut Testbed<_>) = |bed| _ = bed.pad(MenuEvent::Tertiary);
        let acts = [down, right, down, down, down, down, down, clear, clear];
        Testbed::walk(open, 120, &acts);
    }
}
