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

use crate::glyphs::{draw_keycap_disc, Hint, HintKey};
use crate::pointer::Pointer;
use crate::screens::{Admits, Ctx, Outbox, ScreenView, TextEntry};
use crate::theme::{Fonts, Tone, Type, W};
use crate::widgets::{permits, Charset, Entry, KeyTray, ListMsg, MenuList, RowSpec, TrayMsg};
use crate::widgets::{LIST_FLOOR, ROW_MAX_W};
use pf_client_core::menu_nav::{MenuEvent, MenuPulse};
use pf_client_core::overlay_actions::{
    chord_chip, key_legend, OverlayConfig, Shortcut, ShortcutDraft, CHORD_MODIFIERS,
};
use pf_l10n::client as c;
use pf_l10n::console as con;
use skia_safe::{Canvas, Rect};

use super::preset::Scope;
use super::ring_editor::ring_config;

/// The chord beside the preview's keycap: larger than a row's label, as the disc is larger
/// than a key.
const CHORD: Type = Type {
    size: 18.0,
    weight: W::SemiBold,
};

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
            r if (ROW_MODS..ROW_SAVE).contains(&r) => {
                let on = &mut self.draft.chord.mods[r - ROW_MODS];
                *on = !*on;
                return Some(MenuPulse::Toggle(*on));
            }
            ROW_SAVE => self.save(ctx, fx),
            _ => self.remove(ctx, fx),
        }
        Some(match self.picking_key {
            true => MenuPulse::Open,
            false => MenuPulse::Confirm,
        })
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
        Some(MenuPulse::Toggle(want))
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
                Some(MenuPulse::Back)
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
        let tray = self.editing_name.then(|| {
            let (label, cue) = (&mut self.draft.label, &mut fx.cue);
            (self.keyboard).pointer(p, ctx.device, label, Self::admits, cue)
        });
        if let Some(entry) = tray.flatten() {
            if entry.is_some_and(|e| e != Entry::Stay) {
                self.editing_name = false;
            }
            return entry.is_some();
        }
        if self.picking_key {
            if !self.keys.covers(p) {
                if p.press() {
                    fx.cue = self.take_pick(TrayMsg::Close);
                    return true;
                }
                return false;
            }
            let (msg, _) = self.keys.pointer(p);
            fx.cue = self.take_pick(msg);
            return true;
        }
        let (msg, pulse) = self.list.pointer(p, row_count(&self.draft));
        fx.cue = match msg {
            ListMsg::Activate => self.activate(self.list.cursor, ctx, fx),
            ListMsg::Adjust(d) => self.adjust(self.list.cursor, d),
            ListMsg::None => pulse,
        };
        msg != ListMsg::None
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
        let r = 30.0 * kf;
        // The list keeps two rows over whichever tray is seated. Where the key tray leaves less,
        // the blurb, preview and list ride up together, under the title band, until two show.
        self.keyboard.seat(self.editing_name, ctx, dt);
        let seat_keys = self.keys.seat(self.picking_key, ui.reduce_motion, dt);
        let keys_h = (self.keys.height() + 12.0) * k * seat_keys;
        let tray_h = self.keyboard.reserve(k) + keys_h;
        let floor = (LIST_FLOOR * k) as f32;
        let below = rect.top + 40.0 * kf + 2.0 * r + 22.0 * kf;
        let rise = (below + floor - (rect.bottom - keys_h as f32)).clamp(0.0, below - rect.top);
        let list_top = below - rise;
        if rise > 0.0 {
            canvas.save();
            canvas.clip_rect(rect, None, true);
        }
        let head = Rect::from_ltrb(rect.left, rect.top - rise, rect.right, rect.bottom);
        crate::widgets::blurb(
            canvas,
            ui,
            fonts,
            c::ring_shortcut_modifiers_hint(),
            head,
            k,
        );

        let top = head.top + 40.0 * kf;
        let chip = chord_chip(&self.draft.chord.keys());
        let row_w = (ROW_MAX_W * k).min(f64::from(rect.width()) - 48.0 * k);
        let left = (f64::from(rect.center_x()) - row_w / 2.0) as f32;
        draw_keycap_disc(canvas, fonts, left + r, top + r, r, kf, &chip);
        let legend_x = f64::from(left + 2.0 * r + 18.0 * kf);
        let (chord, tone) = match chip.is_empty() {
            true => (c::ring_shortcut_no_key(), Tone::THIRD),
            false => (chip.as_str(), Tone::TEXT),
        };
        let base = f64::from(top) + 26.0 * k;
        fonts
            .at(CHORD, k)
            .draw(canvas, chord, legend_x, base, ui.ink(tone));
        let (note, base) = (c::ring_shortcut_preview(), f64::from(top) + 46.0 * k);
        let fine = fonts.at(Type::FINE, k);
        fine.draw(canvas, note, legend_x, base, ui.ink(Tone::THIRD));
        if rise > 0.0 {
            canvas.restore();
        }

        let bottom = (rect.bottom - tray_h as f32).max(list_top + floor);
        let list_rect = Rect::from_ltrb(rect.left, list_top, rect.right, bottom);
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

    /// With the key tray up the Key row stays in view over it, at the console's own size and
    /// at a side's: a half, and a quarter at the side floor. Where the tray leaves less than
    /// two rows the screen rides up; where it leaves more, nothing moves.
    #[test]
    fn the_key_row_stays_over_the_key_tray() {
        use crate::library::LibraryShared;
        let fonts = crate::theme::build_fonts().unwrap();
        let mut settings = pf_client_core::trust::Settings::default();
        let library = LibraryShared::default();
        let mut ctx = Ctx::test(&mut settings, &library);
        let floor = crate::theme::SIDE_FLOOR;
        for (w, h, k, rides) in [
            (1280, 800, 1.0, false),
            (710, 800, 1.0, false),
            (960, 540, floor, true),
        ] {
            let mut editor = KeyComboEditorScreen::new(&ctx, None, Scope::Global);
            editor.open_keys();
            // The shell's content: under its 88 dp title band, over its 86 dp hint band.
            let kf = k as f32;
            let rect = Rect::from_ltrb(0.0, 88.0 * kf, w as f32, h as f32 - 86.0 * kf);
            let mut surface = skia_safe::surfaces::raster_n32_premul((w, h)).unwrap();
            for _ in 0..60 {
                editor.render(surface.canvas(), rect, k, 1.0 / 60.0, &fonts, &mut ctx);
            }
            let tray = rect.bottom - (editor.keys.height() * k) as f32;
            let key = editor.list.row_rect(ROW_KEY).unwrap();
            assert!(
                key.top >= rect.top - 0.5 && key.bottom <= tray + 0.5,
                "{w}x{h}: the Key row {key:?} lies between {} and the tray at {tray}",
                rect.top
            );
            let under_preview = rect.top + 122.0 * kf;
            assert_eq!(key.top < under_preview, rides, "{w}x{h}: {key:?}");
        }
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
}
