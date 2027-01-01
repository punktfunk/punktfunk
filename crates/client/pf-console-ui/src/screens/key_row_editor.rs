//! Settings → Input → Quick actions → Keyboard row: the player's own buttons at the top of the
//! console's keyboard over a stream. Each is one key or a quick action.
//!
//! OK on a button opens a picker of what it can do, or removes it there; the plus after the last one
//! adds another. Y lifts a button, and OK on another takes it to that one's place, where the rest
//! close up. Left and right go through the row as it reads, from the end of a line on to the next.
//!
//! The row is part of the ring's settings, so writes go through the ring editor's [`Scope`]. Until
//! the first edit it is empty here. A phone's switch that hides its own row
//! (`OverlayConfig::row_hidden`) does not count on a console. [`view`] is what it looks like.

use super::preset::Scope;
use super::ring_editor::{ring_config, ring_platform};
use crate::glyphs::{Hint, HintKey};
use crate::screens::{Ctx, Focus, Outbox, ScreenState};
use pf_client_core::menu_nav::{MenuDir, MenuPulse};
use pf_client_core::overlay_actions::{
    catalogue, key_legend, CatalogueEntry, CatalogueGroup, GroupId, OverlayConfig, RowSlot,
};
use pf_l10n::{client as c, common, console as con};

mod view;

/// What the plus is called.
const ADD: &str = "add";
/// The picker's entries that are no quick action: a single key, which opens the keys, and Remove,
/// which stands where the ring's picker has the empty slot.
const KEY: &str = "key";
const REMOVE: &str = "";

/// What lies over the page, for the button that has focus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Over {
    Actions,
    Keys,
}

pub(crate) struct KeyRowEditorScreen {
    scope: Scope,
    /// The place of the button that has focus. The plus comes after the last one.
    on: usize,
    /// The button that the next OK takes to the place of the one it is on.
    lifted: Option<usize>,
    over: Option<Over>,
}

pub(crate) enum Msg {
    /// Focus came to the button at this place.
    On(usize),
    /// A step left or right.
    Along(MenuDir),
    /// OK or a press on the button at this place.
    Choose(usize),
    /// Y: it lifts the button that has focus, or puts the lifted one back.
    Lift,
    PutDown,
    /// An entry of the picker, by its id.
    Pick(String),
    /// A key of the tray, by its stored name.
    Key(&'static str),
    Close,
}

/// What each button of `row` is called, and then the plus. A row can hold one button twice.
fn names(row: &[RowSlot]) -> Vec<String> {
    let name = |(i, slot): (usize, &RowSlot)| {
        let twins = row[..i].iter().filter(|other| *other == slot).count();
        format!("{}#{twins}", slot.id())
    };
    let plus = std::iter::once(ADD.to_owned());
    row.iter().enumerate().map(name).chain(plus).collect()
}

impl KeyRowEditorScreen {
    pub(crate) fn new(scope: Scope) -> KeyRowEditorScreen {
        KeyRowEditorScreen {
            scope,
            on: 0,
            lifted: None,
            over: None,
        }
    }

    fn cfg(&self, ctx: &Ctx) -> OverlayConfig {
        let blob = &self.scope.settings(ctx).overlay_actions;
        ring_config(blob, ctx.device.platform)
    }

    fn row(&self, ctx: &Ctx) -> Vec<RowSlot> {
        self.cfg(ctx).row.unwrap_or_default()
    }

    /// The button that has focus. On the plus there is none.
    fn button(&self, ctx: &Ctx) -> Option<RowSlot> {
        self.row(ctx).into_iter().nth(self.on)
    }

    /// Keeps the row as `f` makes it and closes what lies over it. Focus goes to place `on` of it.
    /// `f` gets the row as it is stored now, which can be another than the one on show.
    fn edit(
        &mut self,
        on: usize,
        ctx: &mut Ctx,
        fx: &mut Outbox,
        f: impl FnOnce(&mut Vec<RowSlot>),
    ) {
        let platform = ctx.device.platform;
        self.scope.write("overlay_actions", ctx, fx, |s| {
            let mut cfg = ring_config(&s.overlay_actions, platform);
            f(cfg.row.get_or_insert_default());
            s.overlay_actions = cfg.to_json();
        });
        (self.on, self.over) = (on, None);
        fx.focus = names(&self.row(ctx)).into_iter().nth(on).map(Focus::On);
    }

    /// `slot` takes the place of the button that has focus. From the plus it is a new one, and focus
    /// stays on the plus for the next.
    fn put(&mut self, slot: RowSlot, ctx: &mut Ctx, fx: &mut Outbox) {
        let at = self.on;
        let adds = self.button(ctx).is_none();
        self.edit(at + usize::from(adds), ctx, fx, |row| {
            match row.get_mut(at) {
                Some(button) => *button = slot,
                None => row.push(slot),
            };
        });
    }

    /// The button at `from` goes to place `to`, and from the plus to the end of the row.
    fn carry(&mut self, from: usize, to: usize, ctx: &mut Ctx, fx: &mut Outbox) {
        let to = to.min(self.row(ctx).len().saturating_sub(1));
        if from == to {
            return;
        }
        self.edit(to, ctx, fx, |row| {
            if from < row.len() {
                let button = row.remove(from);
                row.insert(to.min(row.len()), button);
            }
        });
    }

    /// A single key first, then what a slot of the ring can hold, and Remove for a button that is
    /// there. With them the id of what the button does now.
    fn actions(&self, ctx: &Ctx) -> (Vec<CatalogueGroup>, String) {
        let single = |id: &str, label: &str, note| {
            let (id, label) = (id.into(), label.into());
            vec![CatalogueEntry { id, label, note }]
        };
        let button = self.button(ctx);
        let (current, key) = match &button {
            Some(RowSlot::Key(name)) => (KEY.to_owned(), key_legend(name)),
            Some(RowSlot::Action(slot)) => (slot.id(), String::new()),
            None => Default::default(),
        };
        let mut groups = vec![CatalogueGroup {
            id: GroupId::Input,
            title: c::ring_picker_title(),
            entries: single(KEY, c::ring_row_key(), key),
        }];
        groups.extend(catalogue(
            &self.cfg(ctx),
            ring_platform(ctx.device.platform),
        ));
        groups.retain(|g| g.id != GroupId::Empty);
        groups.extend(button.map(|_| CatalogueGroup {
            id: GroupId::Empty,
            title: "",
            entries: single(REMOVE, common::common_remove(), String::new()),
        }));
        (groups, current)
    }
}

impl ScreenState for KeyRowEditorScreen {
    type Msg = Msg;

    fn step(&mut self, msg: Msg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        match msg {
            Msg::On(at) => {
                self.on = at;
                return Some(MenuPulse::Move);
            }
            Msg::Along(dir) => {
                let by = if dir == MenuDir::Right { 1 } else { -1 };
                let to = self.on.checked_add_signed(by);
                let to = to.and_then(|to| names(&self.row(ctx)).into_iter().nth(to));
                let (to, pulse) = match to {
                    Some(name) => (Focus::On(name), MenuPulse::Move),
                    None => (Focus::Refused(dir), MenuPulse::Boundary),
                };
                fx.focus = Some(to);
                return Some(pulse);
            }
            Msg::Choose(at) => {
                self.on = at;
                let Some(from) = self.lifted.take() else {
                    self.over = Some(Over::Actions);
                    return Some(MenuPulse::Open);
                };
                self.carry(from, at, ctx, fx);
            }
            Msg::Lift if self.lifted.is_none() => {
                self.lifted = self.button(ctx).map(|_| self.on);
                if self.lifted.is_none() {
                    return Some(MenuPulse::Boundary);
                }
            }
            Msg::Lift | Msg::PutDown => {
                self.lifted = None;
                return Some(MenuPulse::Back);
            }
            Msg::Pick(id) if id == KEY => {
                self.over = Some(Over::Keys);
                return Some(MenuPulse::Open);
            }
            Msg::Pick(id) if id == REMOVE => {
                let at = self.on;
                self.edit(at, ctx, fx, |row| {
                    if at < row.len() {
                        row.remove(at);
                    }
                });
            }
            Msg::Pick(id) => self.put(RowSlot::parse(&id)?, ctx, fx),
            Msg::Key(name) => self.put(RowSlot::Key(name.into()), ctx, fx),
            Msg::Close => {
                // The keys were opened from the picker.
                self.over = (self.over == Some(Over::Keys)).then_some(Over::Actions);
                return Some(MenuPulse::Back);
            }
        }
        Some(MenuPulse::Confirm)
    }

    fn title(&self) -> String {
        c::ring_row_title().into()
    }

    fn title_icon(&self) -> Option<&'static str> {
        Some("keyboard")
    }

    fn hints(&self, ctx: &Ctx) -> Vec<Hint> {
        let confirm = |label| Hint::new(HintKey::Confirm, label);
        let back = |label| Hint::new(HintKey::Back, label);
        let lift = |label| Hint::new(HintKey::Secondary, label);
        let (leave, down) = (back(common::common_back()), con::console_hint_put_down());
        match self.over {
            Some(Over::Actions) => vec![
                confirm(common::common_choose()),
                back(common::common_cancel()),
            ],
            Some(Over::Keys) => vec![confirm(common::common_choose()), leave],
            None if self.lifted.is_some() => vec![
                confirm(con::console_hint_drop_here()),
                lift(down),
                back(down),
            ],
            None if self.button(ctx).is_none() => vec![confirm(common::common_add()), leave],
            None => vec![
                confirm(common::common_change()),
                lift(con::console_hint_lift()),
                leave,
            ],
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
