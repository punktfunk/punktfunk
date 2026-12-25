//! Console settings: the couch-facing subset of the shared Settings store.
//!
//! One row per setting, in the sections of [`TABS`], named in a strip of tabs over the
//! list. Up from the first row, or B from any, reaches the sections; Left/Right there
//! switch them, Down returns. Left/right steps the focused value (clamped); A cycles
//! wrapping, except on Bitrate and Custom size, where it types; L1/R1 change section; B on the
//! sections closes. Every change writes the
//! store immediately so desktop shells round-trip the same file.
//! Each section remembers its cursor. Presets lists the catalog and ends on New preset;
//! a preset's own screens ([`super::preset`]) edit it through the host.
//!
//! Section names match `settings_sections` in `clients/shared/console-vectors.json`.
//! The rows themselves (ids, platform split, availability, spec, step) are [`rows`].

use super::preset::Scope;
use crate::glyphs::{Hint, HintKey};
use crate::pointer::Pointer;
use crate::screens::{Admits, Ctx, Outbox, Screen, ScreenView, TextEntry};
use crate::store::PresetEntry;
use crate::theme::Fonts;
use crate::widgets::{
    column, permits, Charset, Entry, Foot, ListMsg, MenuList, RowSpec, TabStrip, FOOT_DETAIL_H,
    TAB_STRIP_H,
};
use pf_client_core::menu_nav::{MenuDir, MenuEvent, MenuPulse};
use pf_l10n::{client, common, console};
use skia_safe::{Canvas, Rect};
use std::borrow::Cow;

pub(crate) mod rows;
use rows::*;

/// What the open typed field sets. A or Y opens it on Bitrate; A on Custom size or Y on
/// Resolution, for a width and then a height; Y on Render scale, for a percent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Typing {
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
    Palette,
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
                Screen::PresetMenu(super::preset::PresetMenu::new(p.id.clone(), p.name.clone()))
            }
            Page::PresetStarter => Screen::PresetStarter(super::preset::PresetStarter::new()),
            Page::Customize => Screen::Customize(super::library::CustomizeScreen::new()),
            Page::Palette => {
                Screen::Palette(super::palette::PaletteScreen::new(&ctx.settings.ui_palette))
            }
            Page::RingEditor => Screen::RingEditor(Box::new(
                super::ring_editor::RingEditorScreen::new(ctx, scope),
            )),
            Page::Shortcuts => {
                Screen::Shortcuts(super::shortcuts::ShortcutsScreen::new(ctx, scope))
            }
            Page::ResetPrompt => Screen::Prompt(super::prompt::PromptScreen::reset_settings()),
            Page::Licenses => Screen::Licenses(super::licenses::LicensesScreen::new(fx)),
        }
    }
}

pub(crate) struct SettingsScreen {
    list: MenuList,
    strip: TabStrip,
    tab: usize,
    /// Per-tab cursor so a detour does not reset the one you left.
    tab_cursors: [usize; TABS.len()],
    /// The catalog, re-read at most twice a second: a preset saved from its own screens
    /// lands through the host. Its overrides let a row say when a host's bound preset
    /// outranks the global value the row shows.
    presets: Vec<PresetEntry>,
    presets_at: f64,
    /// D-pad focus on the section strip. TV remotes have no shoulders and no Tab key.
    strip_focus: bool,
    /// The open typed field and its digits.
    typing: Option<(Typing, String)>,
    /// The typed field's keyboard.
    keyboard: TextEntry,
    /// The focused row's explainer and its mark, as this frame's render found them.
    detail: Cow<'static, str>,
    mark: Option<&'static str>,
    /// The explainer's band, design units: a line's, and a line more for each it wraps onto.
    detail_h: f64,
}

impl SettingsScreen {
    pub(crate) fn new(store: &dyn crate::store::SettingsStore) -> SettingsScreen {
        Self::with_presets(store.presets())
    }

    fn with_presets(presets: Vec<PresetEntry>) -> SettingsScreen {
        SettingsScreen {
            list: MenuList::new(),
            strip: TabStrip::new(),
            tab: 0,
            tab_cursors: [0; TABS.len()],
            presets,
            presets_at: 0.0,
            strip_focus: false,
            typing: None,
            keyboard: TextEntry::default(),
            detail: Cow::Borrowed(""),
            mark: None,
            detail_h: FOOT_DETAIL_H,
        }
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
            Typing::Bitrate => {
                ctx.write(|c| {
                    let ceiling_mbps = bitrate_ceiling_kbps(c.device.platform) / 1_000;
                    c.settings.bitrate_kbps = n.min(ceiling_mbps) * 1000;
                    true
                });
            }
            Typing::Scale => {
                ctx.write(|c| {
                    c.settings.render_scale = punktfunk_core::render_scale::from_percent(n);
                    true
                });
            }
            Typing::Width => self.typing = Some((Typing::Height(n), String::new())),
            Typing::Height(w) => {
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

    fn field_menu(&mut self, ev: MenuEvent, ctx: &mut Ctx) -> Option<MenuPulse> {
        let (_, text) = self.typing.as_mut()?;
        let (entry, pulse) = self.keyboard.menu(ev, ctx.device, text, Self::admits);
        if entry != Entry::Stay {
            self.commit_field(ctx);
        }
        pulse
    }

    /// The catalog as the store has it now, on every tab: an edit on a preset's own screens
    /// changes what the other tabs' rows mark.
    fn sync_presets(&mut self, ctx: &Ctx) {
        if (ctx.t - self.presets_at).abs() < 0.5 {
            return;
        }
        self.presets_at = ctx.t;
        let presets = ctx.store.presets();
        if presets != self.presets {
            self.presets = presets;
            if self.tab == PRESETS_TAB {
                self.list.cursor = self.list.cursor.min(self.presets.len());
            }
        }
    }

    /// Filtered by [`row_on`] / [`row_applies`], and [`advanced`] rows by Show advanced: a tab
    /// hiding changed ones ends on [`RowId::AdvancedChanged`], above General's reset. A
    /// [`surfaced`] row sits under the row it serves, outside Advanced. Presets comes from the
    /// catalog.
    fn row_ids(&self, ctx: &Ctx) -> Vec<RowId> {
        if self.tab != PRESETS_TAB {
            let offered = TABS[self.tab]
                .1
                .iter()
                .copied()
                .filter(|id| row_on(*id, ctx.device.platform) && row_applies(*id, ctx))
                // The Mac's picker stands in for the toggle, which presets keep.
                .filter(|id| !(*id == RowId::Fullscreen && is_mac(ctx)));
            let mut offered: Vec<RowId> = offered.collect();
            // A surfaced row moves directly under the row it serves.
            if let Some(at) = offered.iter().position(|id| surfaced(*id, ctx)) {
                let id = offered.remove(at);
                let under = offered.iter().position(|r| *r == RowId::PadType);
                offered.insert(under.map_or(at, |i| i + 1), id);
            }
            if ctx.settings.show_advanced {
                return offered;
            }
            let mut rows: Vec<RowId> = (offered.into_iter())
                .filter(|id| !advanced_here(*id, ctx))
                .collect();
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
        } else if advanced_here(id, ctx)
            && ids.iter().find(|r| advanced_here(**r, ctx)) == Some(&id)
        {
            spec.header = Some(client::prefs_advanced());
        }
        spec
    }

    /// Pull the cursor back. The smoothness buffer (and other writers) can shrink the list
    /// between frames.
    fn clamp_cursor(&mut self, len: usize) {
        if self.list.cursor >= len {
            self.list.jump_to(len.saturating_sub(1));
        }
    }

    #[cfg(test)]
    pub(crate) fn strip_focus_for_test(&self) -> bool {
        self.strip_focus
    }

    /// The section strip above the rows and the explainer band under them: the shell's
    /// trays run in this far so the rows bleed under both on one ramp, and a run-up
    /// further. The top run-up grows with what is scrolled under the strip, so the first
    /// row rests sharp. The keyboard lifts the bottom reach away, or the tray would slab
    /// the keys.
    pub(crate) fn pinned(&self, k: f64) -> (f32, f32) {
        let lead = self.lead(k);
        let top = TAB_STRIP_H * k + lead.min(f64::from(self.list.scrolled()));
        let bottom = self.detail_h * k * (1.0 - self.keyboard.seated().min(1.0)) + lead;
        (top as f32, bottom as f32)
    }

    /// A tray's run-up into the rows that bleed under it: the blur is under way where the
    /// pinned words start. None once the keyboard is up or nothing blurs.
    fn lead(&self, k: f64) -> f64 {
        if crate::blur::active() {
            crate::widgets::TRAY_LEAD * k * (1.0 - self.keyboard.seated().min(1.0))
        } else {
            0.0
        }
    }

    /// The rows' band: under the section strip, above the explainer's run-up and the
    /// keyboard. The focused row rests in it, clear of the blur.
    fn list_rect(&self, rect: Rect, k: f64) -> Rect {
        Rect::from_ltrb(
            rect.left,
            rect.top + (TAB_STRIP_H * k) as f32,
            rect.right,
            rect.bottom - (self.detail_h * k + self.keyboard.reserve(k) + self.lead(k)) as f32,
        )
    }

    /// Down from the shell's tabs lands on the section strip, not the rows under it.
    pub(crate) fn enter_from_top(&mut self) {
        self.strip_focus = true;
    }

    #[cfg(test)]
    pub(crate) fn tab_for_test(&self) -> usize {
        self.tab
    }

    /// The focused row's explainer, as the last frame drew it.
    #[cfg(test)]
    pub(crate) fn detail_for_test(&self) -> &str {
        &self.detail
    }

    /// Last-drawn row rect — hit tests press real coordinates.
    #[cfg(test)]
    pub(crate) fn row_rect_for_test(&self, i: usize) -> Option<Rect> {
        self.list.row_rect(i)
    }

    #[cfg(test)]
    pub(crate) fn section_for_test(&self) -> Section {
        TABS[self.tab].0
    }

    /// Where row `id` stands in the section on show.
    #[cfg(test)]
    pub(crate) fn row_index_for_test(&self, ctx: &Ctx, id: RowId) -> Option<usize> {
        self.row_ids(ctx).iter().position(|r| *r == id)
    }

    fn switch_tab(&mut self, delta: i32, ctx: &Ctx) -> Option<MenuPulse> {
        let n = TABS.len() as i32;
        self.show_tab((self.tab as i32 + delta).rem_euclid(n) as usize, ctx)
    }

    /// Park the outgoing tab's cursor, then jump. Pointer pills name a tab outright.
    fn show_tab(&mut self, tab: usize, ctx: &Ctx) -> Option<MenuPulse> {
        if tab >= TABS.len() {
            return None;
        }
        self.tab_cursors[self.tab] = self.list.cursor;
        self.tab = tab;
        // Remembered cursor can outlive a shorter tab (Presets catalog, smoothness buffer).
        let len = self.row_ids(ctx).len();
        self.list
            .jump_to(self.tab_cursors[self.tab].min(len.saturating_sub(1)));
        Some(MenuPulse::Tab)
    }

    /// The D-pad on the section strip: Left/Right walk it, wrapping; Down returns to the
    /// rows; Up is the shell's tab strip.
    fn sections_menu(&mut self, ev: MenuEvent, ctx: &Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        match ev {
            MenuEvent::Back => {
                fx.pop();
                None
            }
            MenuEvent::JumpBack => self.switch_tab(-1, ctx),
            MenuEvent::JumpForward => self.switch_tab(1, ctx),
            MenuEvent::Confirm => {
                self.strip_focus = false;
                Some(MenuPulse::Move)
            }
            MenuEvent::Move(MenuDir::Down) => {
                self.strip_focus = false;
                Some(MenuPulse::Move)
            }
            MenuEvent::Move(MenuDir::Left) => self.switch_tab(-1, ctx),
            MenuEvent::Move(MenuDir::Right) => self.switch_tab(1, ctx),
            MenuEvent::Move(_) => Some(MenuPulse::Boundary),
            _ => None,
        }
    }

    /// Shared by pad and pointer so a click and an A press cannot drift apart. An action row
    /// acts on A and is a boundary to a step; any other row steps its value and plays where
    /// it now stands ([`step_cue`]).
    fn apply_row(
        &mut self,
        msg: ListMsg,
        pulse: Option<MenuPulse>,
        ids: &[RowId],
        ctx: &mut Ctx,
        fx: &mut Outbox,
    ) -> Option<MenuPulse> {
        // List shrank between clamp and here: drop the keypress, do not panic.
        let Some(&focused) = ids.get(self.list.cursor) else {
            return pulse;
        };
        // An action row must not hit the settings save path.
        if let Some(action) = focused.action() {
            return match (msg, action) {
                (ListMsg::None, _) => pulse,
                (msg, RowAction::Update) => update_row(focused, msg, ctx, fx),
                (ListMsg::Adjust(_), _) | (ListMsg::Activate, RowAction::Info) => {
                    Some(MenuPulse::Boundary)
                }
                (ListMsg::Activate, RowAction::Open(page)) => {
                    let screen = page.screen(Scope::Global, &self.presets, ctx, fx);
                    fx.push(screen);
                    pulse
                }
                (ListMsg::Activate, RowAction::TypeSize) => {
                    self.typing = Some((Typing::Width, String::new()));
                    Some(MenuPulse::Confirm)
                }
                (ListMsg::Activate, RowAction::Jump(tab)) => {
                    fx.tab = Some(tab);
                    pulse
                }
                // Shows the advanced rows and lands on the first changed one.
                (ListMsg::Activate, RowAction::Reveal) => {
                    let first = changed_advanced(self.tab, ctx).first().copied();
                    ctx.write(|c| {
                        c.settings.show_advanced = true;
                        true
                    });
                    let ids = self.row_ids(ctx);
                    if let Some(i) = first.and_then(|id| ids.iter().position(|r| *r == id)) {
                        self.list.jump_to(i);
                    }
                    pulse
                }
            };
        }
        match focused {
            RowId::Hdr if hdr_asks_first(ctx) => {
                return match msg {
                    ListMsg::Activate | ListMsg::Adjust(1..) => {
                        fx.push(Screen::Prompt(
                            super::prompt::PromptScreen::hdr_without_headroom(Default::default()),
                        ));
                        pulse
                    }
                    ListMsg::Adjust(_) => Some(MenuPulse::Boundary),
                    ListMsg::None => pulse,
                };
            }
            // A remote has no Y: its OK types a rate, as a click does. PyroWave's quality is the
            // rate, so there OK flips Automatic and Fixed.
            RowId::Bitrate if matches!(msg, ListMsg::Activate) && !pyrowave_rate(ctx) => {
                self.typing = Some((Typing::Bitrate, String::new()));
                return Some(MenuPulse::Confirm);
            }
            _ => {}
        }
        // Cursor moves must not touch the disk.
        match msg {
            ListMsg::Adjust(delta) => {
                if ctx.write(|c| adjust(focused, delta, false, c)) {
                    Some(step_cue(focused, ctx))
                } else {
                    Some(MenuPulse::Boundary)
                }
            }
            ListMsg::Activate => {
                if ctx.write(|c| adjust(focused, 1, true, c)) {
                    Some(step_cue(focused, ctx))
                } else {
                    pulse
                }
            }
            ListMsg::None => pulse,
        }
    }

    /// The section tabs on the margin, under the shell's tabs, and the explainer on the
    /// rows' inner column. The shell draws these over its trays, after [`Self::render`].
    pub(crate) fn render_pinned(
        &mut self,
        canvas: &Canvas,
        rect: Rect,
        k: f64,
        dt: f64,
        fonts: &Fonts,
        ctx: &Ctx,
    ) {
        let ui = ctx.ui;
        let list_rect = self.list_rect(rect, k);
        let labels: Vec<&str> = TABS.iter().map(|(section, _)| section.name()).collect();
        self.strip.render(
            canvas,
            ui,
            Rect::from_ltrb(rect.left, rect.top, rect.right, list_rect.top),
            &labels,
            self.tab,
            self.strip_focus,
            fonts,
            k,
            dt,
        );
        // The explainer under the list, led by the row's mark; above the keyboard when up.
        let band = Rect::from_ltrb(
            rect.left,
            list_rect.bottom + self.lead(k) as f32,
            rect.right,
            rect.bottom,
        );
        let span = explainer_span(ui, rect, k);
        self.foot().paint(canvas, ui, fonts, band, span, k);
    }

    /// The focused row's explainer, as [`Self::render`] found it.
    fn foot(&self) -> Foot<'_> {
        Foot {
            detail: Some(&self.detail),
            mark: self.mark,
            ..Default::default()
        }
    }
}

/// A press on an About update row. The switch asks the updater to flip; the Update row
/// checks, or opens what a check found. The updater stores both, so nothing here writes.
fn update_row(id: RowId, msg: ListMsg, ctx: &Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
    use super::update::{open, row_press, RowPress};
    use crate::model::{ConsoleCmd, UpdateAsk};
    let u = ctx.device.update.as_ref()?;
    match (id, &msg) {
        (RowId::UpdateCheck, ListMsg::Activate | ListMsg::Adjust(_)) if !u.check_locked => {
            let (delta, wrap) = match msg {
                ListMsg::Adjust(delta) => (delta, false),
                _ => (1, true),
            };
            let mut on = u.auto_check;
            if toggle(&mut on, delta, wrap).is_none() {
                return Some(MenuPulse::Boundary);
            }
            fx.cmds
                .push(ConsoleCmd::AppUpdate(UpdateAsk::AutoCheck(on)));
            Some(MenuPulse::Toggle(on))
        }
        (RowId::Update, ListMsg::Activate) => match row_press(u) {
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

/// The explainer's run under the rows, px: the rows' inner column.
fn explainer_span(ui: &crate::theme::Frame, rect: Rect, k: f64) -> (f64, f64) {
    let col = column(ui, rect, k);
    (f64::from(col.left) + 16.0 * k, f64::from(col.right))
}

impl ScreenView for SettingsScreen {
    fn edit_field(&self) -> Option<crate::screens::EditField> {
        let (typing, text) = self.typing.as_ref()?;
        let label = match typing {
            Typing::Bitrate => client::player_bitrate_kbps_entry(),
            Typing::Scale => client::player_render_scale_entry(),
            Typing::Width => console::console_resolution_width_entry(),
            Typing::Height(_) => console::console_resolution_height_entry(),
        };
        crate::screens::EditField::new(label, text, true)
    }

    fn field(&mut self) -> Option<(&mut String, Admits)> {
        let (_, text) = self.typing.as_mut()?;
        Some((text, Self::admits))
    }

    /// Every way out of the field commits it: the typed number is the setting.
    fn closed(&mut self, ctx: &mut Ctx) {
        self.commit_field(ctx);
    }

    /// OK went down on the focused row: it dips before the release acts.
    fn press(&mut self) {
        if self.strip_focus {
            self.strip.press();
        } else if self.typing.is_none() {
            self.list.dip();
        }
    }

    /// Strip first: pills sit above the list, so a press there is never a row.
    fn pointer(&mut self, p: Pointer, ctx: &mut Ctx, fx: &mut Outbox) -> bool {
        let tray = (self.typing.as_mut()).and_then(|(_, text)| {
            (self.keyboard).pointer(p, ctx.device, text, Self::admits, &mut fx.cue)
        });
        if let Some(entry) = tray {
            if entry.is_some_and(|e| e != Entry::Stay) {
                self.commit_field(ctx);
            }
            return entry.is_some();
        }
        if let Some(tab) = self.strip.pointer(p) {
            if p.press() {
                fx.cue = self.show_tab(tab, ctx);
            }
            return true;
        }
        // A press on the rows takes D-pad focus back from the strip.
        if p.press() {
            self.strip_focus = false;
        }
        let ids = self.row_ids(ctx);
        self.clamp_cursor(ids.len());
        // A press on the interface size's track seeks to the nearest size.
        let track = ids.iter().position(|r| *r == RowId::UiSize);
        if let Some(i) = track.filter(|i| p.press() && self.list.on_track(*i, p)) {
            if let Some(frac) = self.list.track_frac(i, p.x) {
                use punktfunk_core::hud::UI_SCALE_PCTS;
                self.list.cursor = i;
                let at = (frac * (UI_SCALE_PCTS.len() - 1) as f32).round() as usize;
                ctx.write(|c| {
                    c.settings.ui_scale_pct = UI_SCALE_PCTS[at];
                    true
                });
                fx.cue = Some(step_cue(RowId::UiSize, ctx));
                return true;
            }
        }
        let Some((msg, pulse)) = self.list.taken(p, ids.len()) else {
            return false;
        };
        fx.cue = self.apply_row(msg, pulse, &ids, ctx, fx);
        true
    }

    fn menu(&mut self, ev: MenuEvent, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        if self.typing.is_some() {
            return self.field_menu(ev, ctx);
        }
        if self.strip_focus {
            return self.sections_menu(ev, ctx, fx);
        }
        match ev {
            MenuEvent::JumpBack => return self.switch_tab(-1, ctx),
            MenuEvent::JumpForward => return self.switch_tab(1, ctx),
            // Back and Up from row 0 focus the sections, not a boundary.
            MenuEvent::Back => {
                self.strip_focus = true;
                return Some(MenuPulse::Back);
            }
            MenuEvent::Move(MenuDir::Up) if self.list.cursor == 0 => {
                self.strip_focus = true;
                return Some(MenuPulse::Move);
            }
            _ => {}
        }
        let ids = self.row_ids(ctx);
        self.clamp_cursor(ids.len());
        // Y opens the typed bitrate, size or scale. On the version it opens the developer's
        // Feel screen, which no hint offers.
        if ev == MenuEvent::Secondary {
            let typing = match ids.get(self.list.cursor) {
                Some(RowId::Version) => {
                    fx.push(Screen::Feel(super::feel::FeelScreen::new()));
                    return Some(MenuPulse::Open);
                }
                Some(RowId::Bitrate) if !pyrowave_rate(ctx) => Typing::Bitrate,
                Some(RowId::Resolution) => Typing::Width,
                Some(RowId::RenderScale) => Typing::Scale,
                _ => return None,
            };
            self.typing = Some((typing, String::new()));
            return Some(MenuPulse::Confirm);
        }
        let (msg, pulse) = self.list.menu(ev, ids.len());
        self.apply_row(msg, pulse, &ids, ctx, fx)
    }

    /// What a screen reader speaks: the section while the strip holds focus, otherwise the
    /// focused row's label and the value drawn beside it.
    fn announcement(&self, ctx: &Ctx) -> Option<String> {
        if self.strip_focus {
            return Some(TABS[self.tab].0.spoken().into());
        }
        let ids = self.row_ids(ctx);
        let row = self.spec(*ids.get(self.list.cursor)?, &ids, ctx);
        Some(match row.value {
            Some(value) => format!("{}, {}", row.label, value),
            None => row.label,
        })
    }

    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        if let Some((typing, _)) = &self.typing {
            let done = if *typing == Typing::Width {
                common::common_next()
            } else {
                common::common_done()
            };
            return self.keyboard.hints(ctx.device, done);
        }
        let done = || Hint::new(HintKey::Back, common::common_done());
        let adjust = || Hint::new(HintKey::Adjust, common::common_adjust());
        // Strip-focused: hints describe the D-pad, not the rows.
        if self.strip_focus {
            return vec![
                Hint::new(HintKey::Adjust, console::console_hint_section()),
                Hint::new(HintKey::Confirm, console::console_hint_rows()),
                done(),
            ];
        }
        let ids = self.row_ids(ctx);
        let focused = ids.get(self.list.cursor).copied();
        let mut hints = vec![Hint::new(
            HintKey::Shoulders,
            console::console_hint_section(),
        )];
        hints.extend(match (focused, focused.and_then(RowId::action)) {
            (Some(RowId::Preset(_)), _) => vec![
                Hint::new(HintKey::Confirm, console::console_hint_preset_options()),
                done(),
            ],
            (Some(RowId::NewPreset), _) => vec![
                Hint::new(HintKey::Confirm, console::console_hint_create()),
                done(),
            ],
            (Some(RowId::ResetSettings), _) => {
                vec![
                    Hint::new(HintKey::Confirm, console::console_hint_reset()),
                    done(),
                ]
            }
            (Some(RowId::CustomSize), _) => vec![
                Hint::new(HintKey::Confirm, console::console_resolution_type_action()),
                done(),
            ],
            (Some(id @ (RowId::Update | RowId::UpdateCheck)), _) => {
                let u = super::update::view(ctx.device);
                let ok = match id {
                    RowId::UpdateCheck if u.check_locked => None,
                    RowId::UpdateCheck => Some(common::common_change()),
                    _ => match super::update::row_press(u) {
                        super::update::RowPress::Open => Some(common::common_open()),
                        super::update::RowPress::Check => {
                            Some(pf_l10n::client::appupdate_check_now())
                        }
                        super::update::RowPress::Wait => None,
                    },
                };
                let ok = ok.map(|word| Hint::new(HintKey::Confirm, word));
                ok.into_iter().chain([done()]).collect()
            }
            (None, _) | (_, Some(RowAction::Info)) => vec![done()],
            // Every other action row opens what it names.
            (_, Some(_)) => vec![Hint::new(HintKey::Confirm, common::common_open()), done()],
            (Some(RowId::Bitrate), _) if !pyrowave_rate(ctx) => vec![
                adjust(),
                Hint::new(
                    HintKey::Confirm,
                    console::console_bitrate_kbps_type_action(),
                ),
                done(),
            ],
            (Some(RowId::Resolution), _) => vec![
                adjust(),
                Hint::new(
                    HintKey::Secondary,
                    console::console_resolution_type_action(),
                ),
                done(),
            ],
            (Some(RowId::RenderScale), _) => vec![
                adjust(),
                Hint::new(
                    HintKey::Secondary,
                    console::console_render_scale_type_action(),
                ),
                done(),
            ],
            _ => vec![
                adjust(),
                Hint::new(HintKey::Confirm, common::common_change()),
                done(),
            ],
        });
        hints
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
        self.keyboard.seat(self.typing.is_some(), ctx, dt);
        self.sync_presets(ctx);
        let ids = self.row_ids(ctx);
        self.clamp_cursor(ids.len());
        // The explainer's band grows with its lines, and the rows end above it.
        let focused = ids.get(self.list.cursor).copied();
        self.detail = focused.map_or(Cow::Borrowed(""), |id| detail(id, ctx));
        self.mark = focused.map(row_icon);
        let span = explainer_span(ui, rect, k);
        self.detail_h = self.foot().detail_band(ui, fonts, span, k) / k;
        let list_rect = self.list_rect(rect, k);
        let mut rows: Vec<RowSpec> = ids.iter().map(|id| self.spec(*id, &ids, ctx)).collect();
        // Field-open: the row being typed shows the digits so far and the caret.
        if let Some((typing, text)) = self.typing.as_ref() {
            // The size types into Custom size when that row opened the field.
            let size_row = match ids.get(self.list.cursor) {
                Some(RowId::CustomSize) => RowId::CustomSize,
                _ => RowId::Resolution,
            };
            let (row, value) = match typing {
                Typing::Bitrate if text.is_empty() => {
                    (RowId::Bitrate, common::common_unit_mbits().into())
                }
                Typing::Bitrate => (RowId::Bitrate, common::common_mbits(text)),
                Typing::Scale if text.is_empty() => (RowId::RenderScale, "%".into()),
                Typing::Scale => (RowId::RenderScale, common::common_percent(text)),
                Typing::Width if text.is_empty() => {
                    (size_row, client::player_resolution_width().into())
                }
                Typing::Width => (size_row, format!("{text} × \u{2026}")),
                Typing::Height(w) if text.is_empty() => {
                    (size_row, console::console_resolution_typing_height(w))
                }
                Typing::Height(w) => (size_row, format!("{w} × {text}")),
            };
            if let Some(i) = ids.iter().position(|id| *id == row) {
                rows[i].value = Some(value);
                rows[i].value_dim = text.is_empty();
                rows[i].caret = true;
            }
        }
        // Rows run on under the section strip and the explainer, on the shell's trays;
        // with the keyboard up they stay in their band, or a tray would slab the keys.
        self.list.bleed = self.keyboard.seated() == 0.0;
        self.list.lift = self.keyboard.lift(rect, k);
        self.list.render(
            canvas,
            ui,
            list_rect,
            &rows,
            fonts,
            k,
            dt,
            // No row focus ring while the tray or the strip holds it.
            self.typing.is_none() && !self.strip_focus,
        );
        self.keyboard.render(canvas, ui, fonts, rect, k);
    }

    fn title(&self) -> String {
        client::prefs_title().into()
    }

    fn list(&self) -> Option<&MenuList> {
        Some(&self.list)
    }
}

// `pub(crate)` so shell tests outside `screens` share `fake_home`.
#[cfg(test)]
pub(crate) mod tests;
