//! One key combination of the ring on the console: name, key, four modifiers, Save, Remove.
//! A key combination is typed keys a ring slot sends; a shortcut is a binding
//! ([`super::shortcuts`]).
//!
//! The name is typed on the keyboard tray (Steam's on a Deck); the key is picked on a tray of the
//! `KEY_GRID` names, which the Shortcuts page also shows. Nothing is written before Save. A new key
//! combination takes the first empty ring slot. Writes go through the ring editor's [`Scope`], so
//! a preset's ring edits the preset. [`view`] is what it looks like.
//!
//! Pad form: design/touch-client-overlay.md.

use crate::glyphs::{Hint, HintKey};
use crate::screens::{Ctx, Focus, Outbox, ScreenState};
use crate::view::kit::{Typed, Typing};
use crate::widgets::{permits, Charset, Entry};
use pf_client_core::menu_nav::MenuPulse;
use pf_client_core::overlay_actions::{OverlayConfig, Shortcut, ShortcutDraft};
use pf_l10n::{client as c, common, console as con};

use super::preset::Scope;
use super::ring_editor::ring_config;

mod view;

/// A row of the form. A modifier goes by its place in
/// [`CHORD_MODIFIERS`](pf_client_core::overlay_actions::CHORD_MODIFIERS).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Field {
    Name,
    Key,
    Modifier(usize),
    Save,
    Remove,
}

/// The rows from the top. Only a combination that was saved before has the last one.
const FIELDS: [Field; 8] = [
    Field::Name,
    Field::Key,
    Field::Modifier(0),
    Field::Modifier(1),
    Field::Modifier(2),
    Field::Modifier(3),
    Field::Save,
    Field::Remove,
];

impl Field {
    fn id(self) -> String {
        format!("{self:?}")
    }
}

pub(crate) struct KeyComboEditorScreen {
    draft: ShortcutDraft,
    scope: Scope,
    /// The name's field, while it is open.
    typing: Option<Typing>,
    /// The tray of keys is up.
    picking: bool,
    /// The row that has focus.
    on: Field,
}

pub(crate) enum Msg {
    On(Field),
    Choose(Field),
    /// A step to the left turns a modifier off, one to the right turns it on.
    Turn(Field, bool),
    Typed(Typed),
    /// A key of the tray, by its stored name.
    Key(&'static str),
    /// Back from the tray, or a press beside its keys.
    Close,
}

impl KeyComboEditorScreen {
    pub(crate) fn new(existing: Option<&Shortcut>, scope: Scope) -> KeyComboEditorScreen {
        let draft = existing.map_or_else(ShortcutDraft::default, ShortcutDraft::of);
        KeyComboEditorScreen {
            // A combination starts with its key.
            on: match draft.chord.keys().is_empty() {
                true => Field::Key,
                false => Field::Name,
            },
            draft,
            scope,
            typing: None,
            picking: false,
        }
    }

    fn fields(&self) -> &'static [Field] {
        &FIELDS[..FIELDS.len() - usize::from(self.draft.id.is_none())]
    }

    /// A modifier alone is a combination: Win opens the Start menu.
    fn is_empty(&self) -> bool {
        self.draft.chord.keys().is_empty()
    }

    /// Edits the ring of the editor's scope through `f`, and leaves with `toast`.
    fn write(
        &self,
        ctx: &mut Ctx,
        fx: &mut Outbox,
        toast: &str,
        f: impl FnOnce(&mut OverlayConfig),
    ) {
        let platform = ctx.device.platform;
        self.scope.write("overlay_actions", ctx, fx, |s| {
            let mut cfg = ring_config(&s.overlay_actions, platform);
            f(&mut cfg);
            s.overlay_actions = cfg.to_json();
        });
        fx.toast = Some(toast.into());
        fx.pop();
    }

    /// OK on `field`. Save with no key yet opens the keys first.
    fn choose(&mut self, field: Field, ctx: &mut Ctx, fx: &mut Outbox) -> MenuPulse {
        match field {
            Field::Name => self.typing = Some(Typing::new(ctx.device)),
            Field::Key => self.picking = true,
            Field::Modifier(i) => return self.turn(field, !self.draft.chord.mods[i]),
            Field::Save if self.is_empty() => {
                fx.toast = Some(c::ring_shortcut_pick_key_first().into());
                fx.focus = Some(Focus::On(Field::Key.id()));
                self.picking = true;
            }
            Field::Save => {
                let d = &self.draft;
                self.write(ctx, fx, con::console_shortcut_saved(), |cfg| {
                    cfg.upsert_shortcut(d.id.as_deref(), &d.label, d.chord.keys());
                });
            }
            Field::Remove => {
                let id = self.draft.id.as_deref().unwrap_or_default();
                self.write(ctx, fx, con::console_shortcut_removed(), |cfg| {
                    cfg.remove_shortcut(id);
                });
            }
        }
        match self.picking {
            true => MenuPulse::Open,
            false => MenuPulse::Confirm,
        }
    }

    /// A step past the side a modifier is on is refused, as on every settings row.
    fn turn(&mut self, field: Field, on: bool) -> MenuPulse {
        match field {
            Field::Modifier(i) if self.draft.chord.mods[i] != on => {
                self.draft.chord.mods[i] = on;
                MenuPulse::Toggle(on)
            }
            _ => MenuPulse::Boundary,
        }
    }

    fn typed(&mut self, typed: Typed, fx: &mut Outbox) -> Option<MenuPulse> {
        let admits = |_: &str, ch| permits(Charset::Free, ch);
        let (entry, pulse) = (self.typing?).step(typed, &mut self.draft.label, admits, fx);
        if entry != Entry::Stay {
            self.typing = None;
        }
        pulse
    }
}

impl ScreenState for KeyComboEditorScreen {
    type Msg = Msg;

    fn step(&mut self, msg: Msg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        match msg {
            Msg::On(field) => {
                self.on = field;
                return Some(MenuPulse::Move);
            }
            Msg::Turn(field, on) => return Some(self.turn(field, on)),
            Msg::Typed(typed) => return self.typed(typed, fx),
            Msg::Choose(field) => return Some(self.choose(field, ctx, fx)),
            Msg::Key(name) => {
                self.draft.chord.key = Some(name.into());
                self.picking = false;
            }
            Msg::Close => {
                self.picking = false;
                return Some(MenuPulse::Back);
            }
        }
        Some(MenuPulse::Confirm)
    }

    fn title(&self) -> String {
        match self.draft.id {
            Some(_) => c::ring_shortcut_title().into(),
            None => c::ring_shortcut_new_title().into(),
        }
    }

    fn title_icon(&self) -> Option<&'static str> {
        Some("keyboard")
    }

    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        if let Some(typing) = &self.typing {
            return typing.hints(ctx.device, common::common_done());
        }
        let confirm = |label| Hint::new(HintKey::Confirm, label);
        if self.picking {
            return vec![
                confirm(common::common_choose()),
                Hint::new(HintKey::Back, common::common_close()),
            ];
        }
        let ok = match self.on {
            Field::Name => con::console_shortcut_hint_edit_name(),
            Field::Key => con::console_shortcut_hint_choose_key(),
            Field::Modifier(_) => con::console_hint_toggle(),
            Field::Save => common::common_save(),
            Field::Remove => common::common_remove(),
        };
        let mut hints = vec![confirm(ok), Hint::new(HintKey::Back, common::common_back())];
        if let Field::Modifier(_) = self.on {
            let adjust = con::console_shortcut_hint_adjust();
            hints.insert(0, Hint::new(HintKey::Adjust, adjust));
        }
        hints
    }
}

#[cfg(test)]
mod tests;
