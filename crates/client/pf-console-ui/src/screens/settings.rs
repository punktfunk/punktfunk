//! Console settings: the couch-facing subset of the shared Settings store.
//!
//! One row per setting, in the sections of [`TABS`], which stand at the left of the rows. B from a
//! row reaches the sections, and so does a step left from a row with nothing to step; a step along
//! them switches, and a step aside or A returns to the row. Left/right steps the focused value
//! (clamped); A cycles wrapping, except on Bitrate and Custom size, where it types; B on the
//! sections closes. Every change writes the store immediately so desktop shells round-trip the same
//! file.
//! Each section remembers its row. Presets lists the catalog and ends on New preset;
//! a preset's own screens ([`super::preset`]) edit it through the host.
//!
//! Section names match `settings_sections` in `clients/shared/console-vectors.json`.
//! The rows themselves (ids, platform split, availability, spec, step) are [`rows`], and [`view`] is
//! what the screen looks like. A preset's page ([`super::preset::PresetEdit`]) is the same view, with
//! the same messages, over that preset's rows.

use super::preset::Scope;
use crate::glyphs::{Hint, HintKey};
use crate::screens::style::{Part, StyleScreen};
use crate::screens::{Ctx, Focus, Outbox, Screen, ScreenState};
use crate::store::PresetEntry;
use crate::view::kit::{Typed, Typing};
use crate::view::Hosted;
use crate::widgets::{permits, Charset, Entry, RowSpec};
use pf_client_core::menu_nav::MenuPulse;
use pf_l10n::{client, common, console};

pub(crate) mod rows;
pub(crate) mod view;
use rows::*;

/// What the open typed field sets. A or Y opens it on Bitrate; A on Custom size or Y on
/// Resolution, for a width and then a height; Y on Render scale, for a percent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Bitrate,
    /// Render scale as a percent: the digit pad has no decimal point.
    Scale,
    Width,
    /// The width typed a step earlier.
    Height(u32),
}

/// A screen an action row opens ([`RowAction::Open`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Page {
    /// A preset's menu, by its index on the Presets tab.
    PresetMenu(usize),
    PresetStarter,
    Customize,
    /// The sound fonts and the palettes, open at one of them.
    Style(Part),
    RingEditor,
    Shortcuts,
    /// The question before every setting goes back to a fresh install's.
    ResetPrompt,
    /// The licences, with the host's sections.
    Licenses,
}

impl Page {
    /// The page as a screen. The ring editor and the shortcuts edit `scope`; a preset's menu
    /// reads its name from `presets`, the Presets tab's catalogue.
    pub(crate) fn screen(
        self,
        scope: Scope,
        presets: &[PresetEntry],
        ctx: &Ctx,
        fx: &mut Outbox,
    ) -> Screen {
        match self {
            Page::PresetMenu(i) => {
                let p = &presets[i];
                let menu = super::preset::PresetMenu::new(p.id.clone(), p.name.clone());
                Screen::PresetMenu(Hosted::of(menu))
            }
            Page::PresetStarter => Screen::PresetStarter(Hosted::of(super::preset::PresetStarter)),
            Page::Customize => Screen::Customize(Hosted::of(super::library::Customize::default())),
            Page::Style(part) => Screen::Style(Hosted::of(StyleScreen::at(part))),
            Page::RingEditor => {
                let editor = super::ring_editor::RingEditorScreen::new(scope);
                Screen::RingEditor(Hosted::of(editor))
            }
            Page::Shortcuts => {
                let page = super::shortcuts::ShortcutsScreen::new(ctx, scope);
                Screen::Shortcuts(Hosted::of(page))
            }
            Page::ResetPrompt => {
                Screen::Prompt(Hosted::of(super::prompt::Question::reset_settings()))
            }
            Page::Licenses => {
                Screen::Licenses(Hosted::of(super::licenses::LicensesScreen::new(fx)))
            }
        }
    }
}

pub(crate) struct SettingsScreen {
    tab: usize,
    /// Focus is on the sections.
    strip: bool,
    /// The row that had focus last in each section, and where it stood there.
    left: [Option<(RowId, usize)>; TABS.len()],
    /// The catalog, re-read twice a second: a preset saved from its own screens lands through the
    /// host. Its overrides let a row say when a host's bound preset outranks the global value the
    /// row shows.
    presets: Vec<PresetEntry>,
    /// The open typed field and its digits.
    typing: Option<(Field, String)>,
}

/// What the current section is called.
pub(crate) const STRIP: &str = "sections";

/// What a person did, a row by its place in the section on show.
pub(crate) enum Msg {
    /// The sections have focus.
    Strip,
    /// A row has it.
    On(usize),
    /// A step to a section, or a press on it.
    Show(usize),
    /// A step aside or OK on the sections.
    Rows,
    Back,
    /// The sections are to have focus.
    Enter,
    /// OK, a click or a tap on a row.
    Choose(usize),
    /// A step on a row's value.
    Change(usize, i32),
    /// A press on a row's track, this far along it.
    Seek(usize, f32),
    /// Y opens the typed bitrate, size or scale of the row with focus.
    Type,
    /// X on a preset's row: it follows the global value again.
    Clear(usize),
    Typed(Typed),
    /// The catalog may have changed.
    Look,
}

impl SettingsScreen {
    pub(crate) fn new(store: &dyn crate::store::SettingsStore) -> SettingsScreen {
        Self::with_presets(store.presets())
    }

    fn with_presets(presets: Vec<PresetEntry>) -> SettingsScreen {
        SettingsScreen {
            tab: 0,
            strip: false,
            left: [None; TABS.len()],
            presets,
            typing: None,
        }
    }

    /// Down from the shell's tabs lands on the sections, not on the rows beside them.
    pub(crate) fn enter_from_top(&mut self) {
        self.strip = true;
    }

    /// Digits only; four is 2000 Mbps and 8192 px, the ceilings.
    fn admits(text: &str, ch: char) -> bool {
        permits(Charset::Digits, ch) && text.chars().count() < 4
    }

    /// Close the field, or move from the width to the height. Empty or `0` abandons the edit:
    /// it is not Automatic or Native, the rows' first entries.
    fn commit_field(&mut self, ctx: &mut Ctx) {
        let Some((typing, text)) = self.typing.take() else {
            return;
        };
        let Some(n) = text.parse::<u32>().ok().filter(|n| *n > 0) else {
            return;
        };
        match typing {
            Field::Bitrate => {
                ctx.write(|c| {
                    let ceiling_mbps = bitrate_ceiling_kbps(c.device.platform) / 1_000;
                    c.settings.bitrate_kbps = n.min(ceiling_mbps) * 1000;
                    true
                });
            }
            Field::Scale => {
                ctx.write(|c| {
                    c.settings.render_scale = punktfunk_core::render_scale::from_percent(n);
                    true
                });
            }
            Field::Width => self.typing = Some((Field::Height(n), String::new())),
            Field::Height(w) => {
                ctx.write(|c| {
                    let s = &mut *c.settings;
                    (s.width, s.height) = punktfunk_core::resolutions::custom(w, n, &s.codec);
                    s.match_window = false;
                    if c.device.platform.facts().safe_area {
                        set_extra_bool(s, device_keys::SAFE_AREA_MODE, false);
                    }
                    true
                });
            }
        }
    }

    /// Filtered by [`row_on`] / [`row_applies`], and [`advanced`] rows by Show advanced: a tab
    /// hiding changed ones ends on [`RowId::AdvancedChanged`], above General's reset. Presets
    /// comes from the catalog.
    pub(crate) fn row_ids(&self, ctx: &Ctx) -> Vec<RowId> {
        if self.tab != PRESETS_TAB {
            let offered = TABS[self.tab]
                .1
                .iter()
                .copied()
                .filter(|id| row_on(*id, ctx.device.platform) && row_applies(*id, ctx))
                // The Mac's picker stands in for the toggle, which presets keep.
                .filter(|id| !(*id == RowId::Fullscreen && is_mac(ctx)));
            if ctx.settings.show_advanced {
                return offered.collect();
            }
            let mut rows: Vec<RowId> = offered.filter(|id| !advanced(*id)).collect();
            if !changed_advanced(self.tab, ctx).is_empty() {
                let at = rows.len() - usize::from(rows.last() == Some(&RowId::ResetSettings));
                rows.insert(at, RowId::AdvancedChanged);
            }
            return rows;
        }
        if self.presets.is_empty() {
            vec![RowId::NewPreset]
        } else {
            (0..self.presets.len())
                .map(RowId::Preset)
                .chain([RowId::NewPreset])
                .collect()
        }
    }

    /// [`row_spec`], with the facts a row cannot know alone: how many hidden rows changed, and
    /// the Advanced heading over the first advanced row the tab shows.
    fn spec(&self, id: RowId, ids: &[RowId], ctx: &Ctx) -> RowSpec {
        let mut spec = row_spec(id, ctx, &self.presets);
        if id == RowId::AdvancedChanged {
            let n = changed_advanced(self.tab, ctx).len();
            spec.label = client::prefs_advanced_changed(n as u64);
        } else if advanced(id) && ids.iter().find(|r| advanced(**r)) == Some(&id) {
            spec.header = Some(client::prefs_advanced());
        }
        spec
    }

    #[cfg(test)]
    pub(crate) fn strip_focus_for_test(&self) -> bool {
        self.strip
    }

    #[cfg(test)]
    pub(crate) fn section_for_test(&self) -> Section {
        TABS[self.tab].0
    }

    /// The place among `ids` of the row that has focus in the section on show, or had it last. One
    /// that is gone leaves its place to the row there now.
    fn at(&self, ids: &[RowId]) -> usize {
        place(self.left[self.tab], ids)
    }

    /// The row there.
    pub(crate) fn row(&self, ctx: &Ctx) -> Option<RowId> {
        let ids = self.row_ids(ctx);
        ids.get(self.at(&ids)).copied()
    }

    /// Sends focus to `row`.
    pub(crate) fn stand(row: RowId, fx: &mut Outbox) {
        fx.focus = Some(Focus::On(format!("{row:?}")));
    }

    /// OK on `row`, or a step `by` on its value. An action row acts on OK and is a boundary to a step;
    /// any other row steps its value and plays where it now stands ([`step_cue`]), and OK steps on
    /// past the last one.
    fn act(
        &mut self,
        row: RowId,
        by: Option<i32>,
        ctx: &mut Ctx,
        fx: &mut Outbox,
    ) -> Option<MenuPulse> {
        let confirm = Some(MenuPulse::Confirm);
        // An action row must not hit the settings save path.
        match (row.action(), by) {
            (None, _) => {}
            (Some(RowAction::Update), _) => return update_row(row, by, ctx, fx),
            (Some(RowAction::Info), _) | (_, Some(_)) => return Some(MenuPulse::Boundary),
            (Some(RowAction::Open(page)), None) => {
                let screen = page.screen(Scope::Global, &self.presets, ctx, fx);
                fx.push(screen);
                return confirm;
            }
            (Some(RowAction::TypeSize), None) => return self.open(Field::Width),
            (Some(RowAction::Jump(tab)), None) => {
                fx.tab = Some(tab);
                return confirm;
            }
            // Shows the advanced rows and lands on the first changed one.
            (Some(RowAction::Reveal), None) => {
                let first = changed_advanced(self.tab, ctx).first().copied();
                ctx.write(|c| {
                    c.settings.show_advanced = true;
                    true
                });
                first.into_iter().for_each(|row| Self::stand(row, fx));
                return confirm;
            }
        }
        match row {
            RowId::Hdr if hdr_asks_first(ctx) => {
                if by.is_some_and(|by| by < 1) {
                    return Some(MenuPulse::Boundary);
                }
                fx.push(Screen::Prompt(Hosted::of(
                    super::prompt::Question::hdr_without_headroom(Default::default()),
                )));
                return by.is_none().then_some(MenuPulse::Confirm);
            }
            // A remote has no Y: its OK types a rate, as a click does. PyroWave's quality is the
            // rate, so there OK flips Automatic and Fixed.
            RowId::Bitrate if by.is_none() && !pyrowave_rate(ctx) => {
                return self.open(Field::Bitrate)
            }
            _ => {}
        }
        if ctx.write(|c| adjust(row, by.unwrap_or(1), by.is_none(), c)) {
            return Some(step_cue(row, ctx));
        }
        Some(match by {
            Some(_) => MenuPulse::Boundary,
            None => MenuPulse::Confirm,
        })
    }

    /// Opens a field, empty.
    fn open(&mut self, field: Field) -> Option<MenuPulse> {
        self.typing = Some((field, String::new()));
        Some(MenuPulse::Confirm)
    }
}

/// Where among `ids` the row stands that had focus last, `left` with its place then.
pub(crate) fn place(left: Option<(RowId, usize)>, ids: &[RowId]) -> usize {
    let Some((row, was)) = left else {
        return 0;
    };
    let now = ids.iter().position(|id| *id == row);
    now.unwrap_or(was.min(ids.len().saturating_sub(1)))
}

/// Left and right on a row whose value steps, and nothing where it is off.
pub(crate) fn step_hint(on: bool) -> Option<Hint> {
    on.then(|| Hint::new(HintKey::Adjust, common::common_change()))
}

/// A press on an About update row. The switch asks the updater to flip; the Update row
/// checks, or opens what a check found. The updater stores both, so nothing here writes. `by` is a
/// step, and `None` is OK.
fn update_row(id: RowId, by: Option<i32>, ctx: &Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
    use super::update::{open, row_press, RowPress};
    use crate::model::{ConsoleCmd, UpdateAsk};
    let u = ctx.device.update.as_ref()?;
    match (id, by) {
        (RowId::UpdateCheck, _) if !u.check_locked => {
            let (delta, wrap) = (by.unwrap_or(1), by.is_none());
            let mut on = u.auto_check;
            if toggle(&mut on, delta, wrap).is_none() {
                return Some(MenuPulse::Boundary);
            }
            fx.cmds
                .push(ConsoleCmd::AppUpdate(UpdateAsk::AutoCheck(on)));
            Some(MenuPulse::Toggle(on))
        }
        (RowId::Update, None) => match row_press(u) {
            RowPress::Open => {
                fx.push(open(u)?);
                Some(MenuPulse::Confirm)
            }
            RowPress::Check => {
                fx.cmds.push(ConsoleCmd::AppUpdate(UpdateAsk::Check));
                Some(MenuPulse::Confirm)
            }
            RowPress::Wait => Some(MenuPulse::Boundary),
        },
        _ => Some(MenuPulse::Boundary),
    }
}

impl ScreenState for SettingsScreen {
    type Msg = Msg;

    fn step(&mut self, msg: Msg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let row = |s: &Self, i: usize, ctx: &Ctx| s.row_ids(ctx).get(i).copied();
        match msg {
            Msg::Strip => self.strip = true,
            Msg::On(i) => {
                self.strip = false;
                self.left[self.tab] = row(self, i, ctx).map(|row| (row, i));
            }
            Msg::Show(tab) => {
                self.tab = tab;
                return Some(MenuPulse::Tab);
            }
            Msg::Rows => (self.row(ctx).into_iter()).for_each(|row| Self::stand(row, fx)),
            Msg::Back if self.strip => {
                fx.pop();
                return None;
            }
            Msg::Back => {
                fx.focus = Some(Focus::On(STRIP.into()));
                return Some(MenuPulse::Back);
            }
            Msg::Enter => fx.focus = Some(Focus::On(STRIP.into())),
            Msg::Choose(i) => return self.act(row(self, i, ctx)?, None, ctx, fx),
            Msg::Change(i, by) => return self.act(row(self, i, ctx)?, Some(by), ctx, fx),
            Msg::Seek(i, to) => {
                use punktfunk_core::hud::UI_SCALE_PCTS;
                let at = (to * (UI_SCALE_PCTS.len() - 1) as f32).round() as usize;
                if row(self, i, ctx)? == RowId::UiSize {
                    ctx.write(|c| {
                        c.settings.ui_scale_pct = UI_SCALE_PCTS[at];
                        true
                    });
                    return Some(step_cue(RowId::UiSize, ctx));
                }
            }
            Msg::Type if self.strip => return None,
            Msg::Clear(_) => return None,
            // The version's opens the developer's Feel screen, which no hint offers.
            Msg::Type => {
                return self.open(match self.row(ctx)? {
                    RowId::Version => {
                        fx.push(Screen::Feel(Hosted::of(super::feel::FeelScreen)));
                        return Some(MenuPulse::Open);
                    }
                    RowId::Bitrate if !pyrowave_rate(ctx) => Field::Bitrate,
                    RowId::Resolution => Field::Width,
                    RowId::RenderScale => Field::Scale,
                    _ => return None,
                })
            }
            // Every way out of the field commits it: the typed number is the setting.
            Msg::Typed(typed) => {
                let (_, text) = self.typing.as_mut()?;
                let field = Typing::digits(ctx.device);
                let (entry, pulse) = field.step(typed, text, Self::admits, fx);
                if entry != Entry::Stay {
                    self.commit_field(ctx);
                }
                return pulse;
            }
            Msg::Look => self.presets = ctx.store.presets(),
        }
        Some(MenuPulse::Move)
    }

    /// The section while the sections have focus. A row says its own.
    fn announcement(&self, _ctx: &Ctx) -> Option<String> {
        self.strip.then(|| TABS[self.tab].0.spoken().into())
    }

    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        if let Some((typing, _)) = &self.typing {
            let done = if *typing == Field::Width {
                common::common_next()
            } else {
                common::common_done()
            };
            return Typing::digits(ctx.device).hints(ctx.device, done);
        }
        let ok = |words: &str| Hint::new(HintKey::Confirm, words);
        let y = |words: &str| Hint::new(HintKey::Secondary, words);
        let steps = |id: RowId| step_hint(row_spec(id, ctx, &self.presets).adjustable);
        let back = Hint::new(HintKey::Back, common::common_back());
        let row = self.row(ctx).filter(|_| !self.strip);
        let hints = match (row, row.and_then(RowId::action)) {
            (None, _) => [None, self.strip.then(|| ok(console::console_hint_rows()))],
            (Some(RowId::Preset(_)), _) => [None, Some(ok(console::console_hint_preset_options()))],
            (Some(RowId::NewPreset), _) => [None, Some(ok(console::console_hint_create()))],
            (Some(RowId::ResetSettings), _) => [None, Some(ok(console::console_hint_reset()))],
            (Some(RowId::CustomSize), _) => {
                [None, Some(ok(console::console_resolution_type_action()))]
            }
            (Some(RowId::UpdateCheck), _) => {
                let locked = super::update::view(ctx.device).check_locked;
                [step_hint(!locked), None]
            }
            (Some(RowId::Update), _) => {
                use super::update::{row_press, view, RowPress};
                let word = match row_press(view(ctx.device)) {
                    RowPress::Open => Some(common::common_open()),
                    RowPress::Check => Some(client::appupdate_check_now()),
                    RowPress::Wait => None,
                };
                [None, word.map(ok)]
            }
            (_, Some(RowAction::Info)) => [None, None],
            // Every other action row opens what it names.
            (_, Some(_)) => [None, Some(ok(common::common_open()))],
            (Some(id @ RowId::Bitrate), _) if !pyrowave_rate(ctx) => [
                steps(id),
                Some(ok(console::console_bitrate_kbps_type_action())),
            ],
            (Some(id @ RowId::Resolution), _) => [
                steps(id),
                Some(y(console::console_resolution_type_action())),
            ],
            (Some(id @ RowId::RenderScale), _) => [
                steps(id),
                Some(y(console::console_render_scale_type_action())),
            ],
            (Some(id), _) => [steps(id), None],
        };
        hints.into_iter().flatten().chain([back]).collect()
    }

    /// Back leads from a row to the sections, which the legend says on this page.
    fn names_every_key(&self) -> bool {
        true
    }

    fn title(&self) -> String {
        client::prefs_title().into()
    }
}

// `pub(crate)` so shell tests outside `screens` share `fake_home`.
#[cfg(test)]
pub(crate) mod tests;
