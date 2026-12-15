//! One key combination of the ring on the console: name, key, four modifiers, Save, Remove.
//! A key combination is typed keys a ring slot sends; a shortcut is a binding
//! ([`super::shortcuts`]).
//!
//! The disc preview is the same keycap the in-stream ring draws. The name is
//! typed on the keyboard tray (Steam's on a Deck); the key is picked on a
//! keyboard-shaped tray of the `KEY_GRID` names ([`KeyTray`], which the Shortcuts
//! page also draws). A new key combination takes the first empty ring slot. Writes go
//! through the ring editor's [`Scope`], so a preset's ring edits the preset.
//!
//! Pad form: design/touch-client-overlay.md.

use crate::anim::{approach, Spring, TRAY_C, TRAY_K};
use crate::glyphs::{draw_keycap_disc, Hint, HintKey};
use crate::pointer::Pointer;
use crate::screens::{Admits, Ctx, Outbox, ScreenView, TextEntry};
use crate::theme::{fill, stroke, Fonts, Frame, PanelStroke, W};
use crate::widgets::{permits, Charset, Entry, ListMsg, MenuList, RowSpec, ROW_MAX_W};
use pf_client_core::menu_nav::{MenuDir, MenuEvent, MenuPulse};
use pf_client_core::overlay_actions::{
    chord_chip, key_legend, OverlayConfig, Shortcut, ShortcutDraft, CHORD_MODIFIERS, KEY_GRID,
};
use pf_l10n::client as c;
use pf_l10n::console as con;
use skia_safe::{Canvas, Color4f, RRect, Rect};

use super::preset::Scope;
use super::ring_editor::ring_config;

const ROW_NAME: usize = 0;
const ROW_KEY: usize = 1;
const ROW_MODS: usize = 2;
const ROW_SAVE: usize = ROW_MODS + CHORD_MODIFIERS.len();
const ROW_REMOVE: usize = ROW_SAVE + 1;

fn row_count(d: &ShortcutDraft) -> usize {
    if d.id.is_some() {
        ROW_REMOVE + 1
    } else {
        ROW_SAVE + 1
    }
}

fn rows(d: &ShortcutDraft, typing: bool, picking: bool) -> Vec<RowSpec> {
    let mut v = Vec::with_capacity(ROW_REMOVE + 1);
    let mut name = RowSpec::field(
        c::ring_shortcut_name(),
        d.label.clone(),
        c::ring_shortcut_name_placeholder(),
    );
    name.header = Some(con::console_shortcut_section());
    name.caret = typing;
    v.push(name);
    let mut key = RowSpec::field(
        c::ring_shortcut_key(),
        d.chord.key.as_deref().map(key_legend).unwrap_or_default(),
        con::console_shortcut_key_choose(),
    );
    key.caret = picking;
    v.push(key);
    for (i, m) in CHORD_MODIFIERS.iter().enumerate() {
        let on = if d.chord.mods[i] {
            con::console_shortcut_modifier_on()
        } else {
            con::console_shortcut_modifier_off()
        };
        let mut row = RowSpec::field(key_legend(m), on.into(), "");
        row.header = (i == 0).then(c::ring_shortcut_modifiers);
        row.adjustable = true;
        v.push(row);
    }
    v.push(RowSpec::action(
        if d.id.is_some() {
            pf_l10n::common::common_save()
        } else {
            pf_l10n::common::common_add()
        },
        // A modifier alone is a combination: Win opens the Start menu.
        !d.chord.keys().is_empty(),
    ));
    if d.id.is_some() {
        v.push(RowSpec::action(c::ring_shortcut_remove(), true));
    }
    v
}

/// Pure upsert, so tests drive the blob without a store.
fn apply_draft(cfg: &mut OverlayConfig, d: &ShortcutDraft) {
    cfg.upsert_shortcut(d.id.as_deref(), &d.label, d.chord.keys());
}

fn remove_shortcut(cfg: &mut OverlayConfig, id: &str) {
    cfg.remove_shortcut(id);
}

/// Nearest key centre to `x` — Up/Down keep a keyboard column on staggered rows.
fn nearest_col(row: &[Rect], x: f32) -> usize {
    row.iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| {
            (a.center_x() - x)
                .abs()
                .total_cmp(&(b.center_x() - x).abs())
        })
        .map_or(0, |(i, _)| i)
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum TrayMsg {
    None,
    Pick(&'static str),
    Close,
}

/// A tray of keys rising from the bottom: the keyboard's, or a pad's buttons
/// ([`super::shortcuts`]). Each key is a stored name and the legend it shows.
pub(super) struct KeyTray {
    grid: Vec<Vec<(&'static str, String)>>,
    row: usize,
    col: usize,
    /// 0 hidden → 1 seated; shares the keyboard tray's spring.
    tray: Spring,
    flash: f64,
    /// Last drawn key rects — hit-testing and the column walk follow the sliding tray.
    keys: Vec<Vec<Rect>>,
}

impl KeyTray {
    const KEY_H: f64 = 38.0;
    const GAP: f64 = 6.0;
    const PAD: f64 = 14.0;
    /// Letter-key width in design units; word keys grow to the legend.
    const UNIT: f64 = 34.0;

    pub(super) fn new(grid: &[&[&'static str]], legend: impl Fn(&str) -> String) -> KeyTray {
        let grid: Vec<Vec<_>> = (grid.iter())
            .map(|row| row.iter().map(|n| (*n, legend(n))).collect())
            .collect();
        KeyTray {
            keys: grid
                .iter()
                .map(|r| vec![Rect::new_empty(); r.len()])
                .collect(),
            grid,
            row: 0,
            col: 0,
            tray: Spring::rest(0.0),
            flash: 0.0,
        }
    }

    /// The keys of `KEY_GRID`: a keyboard's, modifiers apart.
    pub(super) fn keys() -> KeyTray {
        KeyTray::new(&KEY_GRID, key_legend)
    }

    /// Focus `key` if it is on the grid; otherwise the first key.
    pub(super) fn seat_on(&mut self, key: Option<&str>) {
        let at = key.and_then(|name| {
            (self.grid.iter().enumerate())
                .find_map(|(r, row)| row.iter().position(|(k, _)| *k == name).map(|c| (r, c)))
        });
        (self.row, self.col) = at.unwrap_or((0, 0));
    }

    /// Design units, the padding included.
    pub(super) fn height(&self) -> f64 {
        let rows = self.grid.len() as f64;
        rows * Self::KEY_H + (rows - 1.0) * Self::GAP + 2.0 * Self::PAD
    }

    /// Step the tray spring. Returns 0 while hidden so the caller can skip drawing.
    pub(super) fn seat(&mut self, shown: bool, dt: f64) -> f64 {
        let target = if shown { 1.0 } else { 0.0 };
        self.tray.step(target, TRAY_K, TRAY_C, dt);
        self.tray.settle(target, 0.001, 0.01);
        self.flash = approach(self.flash, 0.0, dt, 0.08);
        self.tray.pos.clamp(0.0, 1.2)
    }

    pub(super) fn covers(&self, p: Pointer) -> bool {
        self.keys.iter().flatten().any(|r| p.hits(*r))
    }

    /// A press on a key picks it. Misses are swallowed — the tray is modal.
    pub(super) fn pointer(&mut self, p: Pointer) -> (TrayMsg, Option<MenuPulse>) {
        if !p.press() {
            return (TrayMsg::None, None);
        }
        let hit = self
            .keys
            .iter()
            .enumerate()
            .find_map(|(r, row)| p.pick(row).map(|c| (r, c)));
        let Some((r, c)) = hit else {
            return (TrayMsg::None, None);
        };
        (self.row, self.col) = (r, c);
        self.flash = 1.0;
        (TrayMsg::Pick(self.grid[r][c].0), Some(MenuPulse::Confirm))
    }

    pub(super) fn menu(&mut self, ev: MenuEvent) -> (TrayMsg, Option<MenuPulse>) {
        match ev {
            MenuEvent::Move(dir) => {
                let (r, c) = (self.row, self.col);
                let x = self.keys[r][c].center_x();
                let next = match dir {
                    MenuDir::Left if c > 0 => (r, c - 1),
                    MenuDir::Right if c + 1 < self.grid[r].len() => (r, c + 1),
                    MenuDir::Up if r > 0 => (r - 1, nearest_col(&self.keys[r - 1], x)),
                    MenuDir::Down if r + 1 < self.grid.len() => {
                        (r + 1, nearest_col(&self.keys[r + 1], x))
                    }
                    _ => return (TrayMsg::None, Some(MenuPulse::Boundary)),
                };
                (self.row, self.col) = next;
                (TrayMsg::None, Some(MenuPulse::Move))
            }
            MenuEvent::Confirm => {
                self.flash = 1.0;
                (
                    TrayMsg::Pick(self.grid[self.row][self.col].0),
                    Some(MenuPulse::Confirm),
                )
            }
            MenuEvent::Back | MenuEvent::Secondary => (TrayMsg::Close, Some(MenuPulse::Confirm)),
            _ => (TrayMsg::None, None),
        }
    }

    /// `chosen` keys are lit.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render(
        &mut self,
        canvas: &Canvas,
        ui: &Frame,
        fonts: &Fonts,
        w: f64,
        bottom: f64,
        seat: f64,
        k: f64,
        chosen: &[&str],
    ) {
        let kf = k as f32;
        let tray_w = (640.0 * k).min(w - 32.0 * k);
        let tray_h = self.height() * k;
        let x0 = (w - tray_w) / 2.0;
        let y0 = bottom - tray_h * seat;
        let rect = Rect::from_xywh(x0 as f32, y0 as f32, tray_w as f32, tray_h as f32);
        crate::theme::panel(
            canvas,
            ui,
            rect,
            22.0,
            Some(crate::theme::TRAY_FILL),
            PanelStroke::Plain(0.12),
            kf,
        );
        let (gap, key_h, unit) = (Self::GAP * k, Self::KEY_H * k, Self::UNIT * k);
        let size = 13.0 * k;
        for (r, row) in self.grid.iter().enumerate() {
            let widths: Vec<f64> = row
                .iter()
                .map(|(_, l)| (f64::from(fonts.measure(l, W::Medium, size)) + 16.0 * k).max(unit))
                .collect();
            let total: f64 = widths.iter().sum::<f64>() + gap * (row.len() as f64 - 1.0);
            let y = y0 + Self::PAD * k + r as f64 * (key_h + gap);
            let mut x = x0 + (tray_w - total) / 2.0;
            for (c, ((name, legend), kw)) in row.iter().zip(&widths).enumerate() {
                let kr = Rect::from_xywh(x as f32, y as f32, *kw as f32, key_h as f32);
                self.keys[r][c] = kr;
                let focused = r == self.row && c == self.col;
                let is_chosen = chosen.contains(name);
                let face = if focused {
                    let mut b = ui.accent(1.0);
                    if self.flash > 0.02 {
                        let f = self.flash as f32;
                        b = Color4f::new(
                            b.r + (1.0 - b.r) * 0.5 * f,
                            b.g + (1.0 - b.g) * 0.5 * f,
                            b.b,
                            1.0,
                        );
                    }
                    b
                } else if is_chosen {
                    ui.accent(0.35)
                } else {
                    ui.fg(0.08)
                };
                let rr = RRect::new_rect_xy(kr, 9.0 * kf, 9.0 * kf);
                canvas.draw_rrect(rr, &fill(face));
                if is_chosen && !focused {
                    canvas.draw_rrect(rr, &stroke(ui.accent(0.9), kf));
                }
                // Accent fill: legend ink is `on_accent`, not field `fg`.
                let ink = if focused { ui.on_accent() } else { ui.fg(1.0) };
                let tw = f64::from(fonts.measure(legend, W::Medium, size));
                fonts.draw(
                    canvas,
                    legend,
                    x + (kw - tw) / 2.0,
                    y + key_h / 2.0 + size * 0.36,
                    W::Medium,
                    size,
                    ink,
                );
                x += kw + gap;
            }
        }
    }
}

pub(crate) struct KeyComboEditorScreen {
    draft: ShortcutDraft,
    scope: Scope,
    list: MenuList,
    /// The name's keyboard.
    keyboard: TextEntry,
    keys: KeyTray,
    editing_name: bool,
    picking_key: bool,
}

impl KeyComboEditorScreen {
    pub(crate) fn new(
        _ctx: &Ctx,
        existing: Option<&Shortcut>,
        scope: Scope,
    ) -> KeyComboEditorScreen {
        let draft = existing.map_or_else(ShortcutDraft::default, ShortcutDraft::of);
        let mut list = MenuList::new();
        list.jump_to(if draft.chord.keys().is_empty() {
            ROW_KEY
        } else {
            ROW_NAME
        });
        KeyComboEditorScreen {
            draft,
            scope,
            list,
            keyboard: TextEntry::default(),
            keys: KeyTray::keys(),
            editing_name: false,
            picking_key: false,
        }
    }

    /// Edits the ring blob of the editor's scope through `f`.
    fn write(&self, ctx: &mut Ctx, fx: &mut Outbox, f: impl FnOnce(&mut OverlayConfig)) {
        let platform = ctx.device.platform;
        self.scope.write("overlay_actions", ctx, fx, |s| {
            let mut cfg = ring_config(&s.overlay_actions, platform);
            f(&mut cfg);
            s.overlay_actions = cfg.to_json();
        });
    }

    fn open_keys(&mut self) {
        self.keys.seat_on(self.draft.chord.key.as_deref());
        self.picking_key = true;
    }

    fn save(&mut self, ctx: &mut Ctx, fx: &mut Outbox) {
        if self.draft.chord.keys().is_empty() {
            fx.toast = Some(c::ring_shortcut_pick_key_first().into());
            self.list.jump_to(ROW_KEY);
            self.open_keys();
            return;
        }
        self.write(ctx, fx, |cfg| apply_draft(cfg, &self.draft));
        fx.toast = Some(con::console_shortcut_saved().into());
        fx.pop();
    }

    fn remove(&mut self, ctx: &mut Ctx, fx: &mut Outbox) {
        let Some(id) = self.draft.id.clone() else {
            return;
        };
        self.write(ctx, fx, |cfg| remove_shortcut(cfg, &id));
        fx.toast = Some(con::console_shortcut_removed().into());
        fx.pop();
    }

    fn admits(_: &str, ch: char) -> bool {
        permits(Charset::Free, ch)
    }

    fn activate(&mut self, row: usize, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        match row {
            ROW_NAME => self.editing_name = true,
            ROW_KEY => self.open_keys(),
            r if (ROW_MODS..ROW_SAVE).contains(&r) => self.draft.chord.mods[r - ROW_MODS] ^= true,
            ROW_SAVE => self.save(ctx, fx),
            _ => self.remove(ctx, fx),
        }
        Some(MenuPulse::Confirm)
    }

    /// Modifier rows: Left Off, Right On — same grammar as settings. Already-there recoils.
    fn adjust(&mut self, row: usize, delta: i32) -> Option<MenuPulse> {
        if !(ROW_MODS..ROW_SAVE).contains(&row) {
            return Some(MenuPulse::Boundary);
        }
        let on = &mut self.draft.chord.mods[row - ROW_MODS];
        let want = delta > 0;
        if *on == want {
            return Some(MenuPulse::Boundary);
        }
        *on = want;
        Some(MenuPulse::Move)
    }

    fn take_pick(&mut self, msg: TrayMsg) -> Option<MenuPulse> {
        match msg {
            TrayMsg::Pick(name) => {
                self.draft.chord.key = Some(name.to_string());
                self.picking_key = false;
                Some(MenuPulse::Confirm)
            }
            TrayMsg::Close => {
                self.picking_key = false;
                Some(MenuPulse::Confirm)
            }
            TrayMsg::None => None,
        }
    }
}

impl ScreenView for KeyComboEditorScreen {
    fn title(&self) -> String {
        if self.draft.id.is_some() {
            c::ring_shortcut_title().into()
        } else {
            c::ring_shortcut_new_title().into()
        }
    }

    fn edit_field(&self) -> Option<crate::screens::EditField> {
        let name = self.draft.label.as_str();
        self.editing_name
            .then(|| crate::screens::EditField::new(c::ring_shortcut_name(), name, false))
            .flatten()
    }

    fn field(&mut self) -> Option<(&mut String, Admits)> {
        self.editing_name
            .then_some((&mut self.draft.label, Self::admits))
    }

    fn closed(&mut self, _ctx: &mut Ctx) {
        self.editing_name = false;
    }

    fn menu(&mut self, ev: MenuEvent, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        if self.editing_name {
            let label = &mut self.draft.label;
            let (entry, pulse) = self.keyboard.menu(ev, ctx.device, label, Self::admits);
            if entry != Entry::Stay {
                self.editing_name = false;
            }
            return pulse;
        }
        if self.picking_key {
            let (msg, pulse) = self.keys.menu(ev);
            return self.take_pick(msg).or(pulse);
        }
        if ev == MenuEvent::Back {
            fx.pop();
            return None;
        }
        let (msg, pulse) = self.list.menu(ev, row_count(&self.draft));
        match msg {
            ListMsg::Activate => self.activate(self.list.cursor, ctx, fx),
            ListMsg::Adjust(d) => self.adjust(self.list.cursor, d),
            ListMsg::None => pulse,
        }
    }

    fn pointer(&mut self, p: Pointer, ctx: &mut Ctx, fx: &mut Outbox) -> bool {
        let tray = self
            .editing_name
            .then(|| (self.keyboard).pointer(p, ctx.device, &mut self.draft.label, Self::admits));
        if let Some(entry) = tray.flatten() {
            if entry.is_some_and(|e| e != Entry::Stay) {
                self.editing_name = false;
            }
            return entry.is_some();
        }
        if self.picking_key {
            if !self.keys.covers(p) {
                if p.press() {
                    self.picking_key = false;
                    return true;
                }
                return false;
            }
            let (msg, _) = self.keys.pointer(p);
            self.take_pick(msg);
            return true;
        }
        let (msg, _) = self.list.pointer(p, row_count(&self.draft));
        match msg {
            ListMsg::Activate => {
                self.activate(self.list.cursor, ctx, fx);
                true
            }
            ListMsg::Adjust(d) => {
                self.adjust(self.list.cursor, d);
                true
            }
            ListMsg::None => false,
        }
    }

    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        use pf_l10n::common as m;
        if self.editing_name {
            return self.keyboard.hints(ctx.device, m::common_done());
        }
        if self.picking_key {
            return vec![
                Hint::new(HintKey::Confirm, m::common_choose()),
                Hint::new(HintKey::Back, m::common_close()),
            ];
        }
        let mut hints = Vec::with_capacity(3);
        match self.list.cursor {
            ROW_NAME => hints.push(Hint::new(
                HintKey::Confirm,
                con::console_shortcut_hint_edit_name(),
            )),
            ROW_KEY => hints.push(Hint::new(
                HintKey::Confirm,
                con::console_shortcut_hint_choose_key(),
            )),
            r if (ROW_MODS..ROW_SAVE).contains(&r) => {
                hints.push(Hint::new(
                    HintKey::Adjust,
                    con::console_shortcut_hint_adjust(),
                ));
                hints.push(Hint::new(HintKey::Confirm, con::console_hint_toggle()));
            }
            ROW_SAVE => hints.push(Hint::new(HintKey::Confirm, m::common_save())),
            _ => hints.push(Hint::new(HintKey::Confirm, m::common_remove())),
        }
        hints.push(Hint::new(HintKey::Back, m::common_back()));
        hints
    }

    #[allow(clippy::too_many_arguments)]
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
        let kf = k as f32;
        crate::widgets::blurb(
            canvas,
            ui,
            fonts,
            c::ring_shortcut_modifiers_hint(),
            rect,
            k,
        );

        let top = rect.top + 40.0 * kf;
        let r = 30.0 * kf;
        let chip = chord_chip(&self.draft.chord.keys());
        let row_w = (ROW_MAX_W * k).min(f64::from(rect.width()) - 48.0 * k);
        let left = (f64::from(rect.center_x()) - row_w / 2.0) as f32;
        draw_keycap_disc(canvas, fonts, left + r, top + r, r, kf, &chip);
        let legend_x = f64::from(left + 2.0 * r + 18.0 * kf);
        fonts.draw(
            canvas,
            if chip.is_empty() {
                c::ring_shortcut_no_key()
            } else {
                chip.as_str()
            },
            legend_x,
            f64::from(top) + 26.0 * k,
            W::SemiBold,
            18.0 * k,
            ui.fg(if chip.is_empty() { 0.55 } else { 0.92 }),
        );
        fonts.draw(
            canvas,
            c::ring_shortcut_preview(),
            legend_x,
            f64::from(top) + 46.0 * k,
            W::Regular,
            12.0 * k,
            ui.fg(0.55),
        );

        // Shrink the list by whichever tray is seated so the edited row stays in view.
        self.keyboard.seat(self.editing_name, ctx.device, dt);
        let seat_keys = self.keys.seat(self.picking_key, dt);
        let tray_h = self.keyboard.reserve(k) + (self.keys.height() + 12.0) * k * seat_keys;
        let list_rect = Rect::from_ltrb(
            rect.left,
            top + 2.0 * r + 22.0 * kf,
            rect.right,
            rect.bottom - tray_h as f32,
        );
        let rows = rows(&self.draft, self.editing_name, self.picking_key);
        self.list.lift = self.keyboard.lift(rect, k);
        self.list.render(
            canvas,
            ui,
            list_rect,
            &rows,
            fonts,
            k,
            dt,
            !self.editing_name && !self.picking_key,
        );
        self.keyboard.render(canvas, ui, fonts, rect, k);
        if seat_keys > 0.0 {
            self.keys.render(
                canvas,
                ui,
                fonts,
                f64::from(rect.width()),
                f64::from(rect.bottom),
                seat_keys,
                k,
                &Vec::from_iter(self.draft.chord.key.as_deref()),
            );
        }
    }

    /// The field list, while neither tray covers it.
    fn list(&self) -> Option<&MenuList> {
        (!self.editing_name && !self.picking_key).then_some(&self.list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pf_client_core::overlay_actions::{RingPlatform, SlotId};

    /// Apply the blob directly, without a store or a screen.
    #[test]
    fn a_new_shortcut_lands_in_the_blob_and_the_first_empty_slot() {
        let blob = r#"{"v":2,"ring":["end_stream",null,null,null,null,null]}"#;
        let mut d = ShortcutDraft {
            label: "Task Manager".into(),
            ..ShortcutDraft::default()
        };
        d.chord.mods[0] = true;
        d.chord.mods[2] = true;
        d.chord.key = Some("escape".into());
        assert_eq!(d.chord.keys(), vec!["ctrl", "shift", "escape"]);
        let mut cfg = OverlayConfig::parse(blob, RingPlatform::Desktop);
        apply_draft(&mut cfg, &d);
        assert_eq!(cfg.shortcuts.len(), 1);
        assert_eq!(cfg.shortcuts[0].label, "Task Manager");
        assert_eq!(cfg.shortcuts[0].keys, vec!["ctrl", "shift", "escape"]);
        assert_eq!(cfg.ring[1], Some(SlotId::Shortcut("s1".into())));
        let back = ShortcutDraft::of(&cfg.shortcuts[0]);
        assert_eq!(back.id.as_deref(), Some("s1"));
        assert_eq!(back.chord.mods, [true, false, true, false]);
        assert_eq!(back.chord.key.as_deref(), Some("escape"));
        remove_shortcut(&mut cfg, "s1");
        assert!(cfg.shortcuts.is_empty());
        assert_eq!(cfg.ring[1], None);
    }

    #[test]
    fn the_rows_follow_the_draft() {
        let mut d = ShortcutDraft::default();
        let r = rows(&d, false, true);
        assert_eq!(r.len(), ROW_SAVE + 1);
        assert_eq!(r[ROW_NAME].header, Some("Shortcut"));
        assert_eq!(r[ROW_KEY].value.as_deref(), Some("Choose…"));
        assert!(r[ROW_KEY].value_dim && r[ROW_KEY].caret);
        assert_eq!(r[ROW_MODS].header, Some(c::ring_shortcut_modifiers()));
        assert!(r[ROW_MODS..ROW_SAVE]
            .iter()
            .all(|m| m.adjustable && m.value.as_deref() == Some("Off")));
        assert!(!r[ROW_SAVE].enabled, "no key, nothing to add");
        d.chord.mods[3] = true;
        assert!(
            rows(&d, false, false)[ROW_SAVE].enabled,
            "Win alone is a combination"
        );
        assert_eq!(chord_chip(&d.chord.keys()), "Win");
        d.chord.mods[3] = false;
        d.chord.key = Some("escape".into());
        d.chord.mods[1] = true;
        d.id = Some("s1".into());
        let r = rows(&d, true, false);
        assert_eq!(r.len(), ROW_REMOVE + 1);
        assert!(r[ROW_NAME].caret);
        assert_eq!(
            r[ROW_KEY].value.as_deref(),
            Some(key_legend("escape").as_str())
        );
        assert_eq!(r[ROW_MODS + 1].value.as_deref(), Some("On"));
        assert!(r[ROW_SAVE].enabled);
        assert_eq!(r[ROW_REMOVE].label, "Remove key combination");
        assert_eq!(row_count(&d), ROW_REMOVE + 1);
    }

    #[test]
    fn the_key_tray_walks_like_a_keyboard() {
        let mut t = KeyTray::keys();
        t.seat_on(Some("a"));
        assert_eq!((t.row, t.col), (3, 1));
        assert_eq!(t.menu(MenuEvent::Move(MenuDir::Right)).0, TrayMsg::None);
        assert_eq!(t.menu(MenuEvent::Confirm).0, TrayMsg::Pick("s"));
        // Undrawn rects are empty, so Up lands on column 0.
        assert_eq!(t.menu(MenuEvent::Move(MenuDir::Up)).0, TrayMsg::None);
        assert_eq!((t.row, t.col), (2, 0));
        t.seat_on(Some("not a key"));
        assert_eq!((t.row, t.col), (0, 0), "unknown: Esc");
        assert!(matches!(
            t.menu(MenuEvent::Move(MenuDir::Left)),
            (TrayMsg::None, Some(MenuPulse::Boundary))
        ));
        assert_eq!(t.menu(MenuEvent::Back).0, TrayMsg::Close);
    }

    /// `PF_CONSOLE_DUMP=dir cargo test -p pf-console-ui --lib dump_key_combo -- --ignored`
    /// writes the editor with its key tray up, at `PF_DUMP_SIZE` (1280x800 when unset) and
    /// `PF_DUMP_SCALE` (the shell's rule on the height when unset).
    #[test]
    #[ignore]
    fn dump_key_combo() {
        use crate::library::LibraryShared;
        let dump = crate::dump::Dump::from_env((1280, 800));
        let fonts = crate::theme::build_fonts().unwrap();
        let mut settings = pf_client_core::trust::Settings::default();
        let library = LibraryShared::default();
        let mut ctx = Ctx::test(&mut settings, &library);
        let mut editor = KeyComboEditorScreen::new(&ctx, None, Scope::Global);
        editor.draft.chord.mods[0] = true;
        editor.draft.chord.key = Some("escape".into());
        editor.open_keys();
        let rect = Rect::from_xywh(0.0, 0.0, dump.w as f32, dump.h as f32);
        let mut surface = dump.surface();
        for _ in 0..30 {
            let canvas = surface.canvas();
            canvas.clear(skia_safe::Color::from_rgb(18, 20, 28));
            editor.render(canvas, rect, dump.k(), 1.0 / 30.0, &fonts, &mut ctx);
        }
        dump.save(&mut surface, "key-combo-keys");
    }

    #[test]
    fn the_grid_cursor_keeps_its_column_across_staggered_rows() {
        let row: Vec<Rect> = (0..5)
            .map(|i| Rect::from_xywh(i as f32 * 40.0 + 20.0, 0.0, 34.0, 30.0))
            .collect();
        assert_eq!(nearest_col(&row, 0.0), 0);
        assert_eq!(nearest_col(&row, 118.0), 2);
        assert_eq!(nearest_col(&row, 999.0), 4);
        assert_eq!(nearest_col(&[], 10.0), 0);
    }
}
