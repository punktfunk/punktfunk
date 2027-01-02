//! Settings → Input → Quick actions: the ring over a stream, and what its slots hold.
//!
//! The stick or the D-pad goes round the slots. OK opens a picker of what a slot can hold. Y lifts
//! what is in one, and OK on another swaps the two; a pointer carries it there. Beside the ring, or
//! under it where the screen is not wide, a row for each key combination opens
//! [`super::key_combo_editor::KeyComboEditorScreen`]. Where the console's own keyboard types into a
//! stream, one more row opens [`super::key_row_editor::KeyRowEditorScreen`]. [`view`] is what it
//! looks like.
//!
//! Writes go through a [`Scope`]: the device's settings, or a preset's. The page reads the ring from
//! there each frame, so a save in the editor of a combination shows when that pops.

use super::key_combo_editor::KeyComboEditorScreen;
use super::key_row_editor::KeyRowEditorScreen;
use super::preset::Scope;
use crate::glyphs::{Hint, HintKey};
use crate::screens::{Ctx, Focus, Outbox, Screen, ScreenState};
use crate::view::Hosted;
use pf_client_core::menu_nav::{MenuDir, MenuPulse};
use pf_client_core::overlay_actions::{OverlayConfig, RingPlatform, SlotId};
use pf_client_core::trust::Settings;
use pf_l10n::{client as c, common, console as con};

mod view;

/// The default ring a console platform starts from: a touch device's, a desktop's or a console's.
pub(crate) fn ring_platform(platform: crate::platform::Platform) -> RingPlatform {
    platform.facts().ring
}

/// The ring a settings blob describes on `platform`; an empty blob is that platform's default.
pub(crate) fn ring_config(blob: &str, platform: crate::platform::Platform) -> OverlayConfig {
    OverlayConfig::parse(blob, ring_platform(platform))
}

/// What the ring is called, for focus to go to it.
const RING: &str = "ring";
/// The slot at 6 o'clock, over the rows: a step down goes on from it to them.
const LOWEST: usize = 3;
/// How many slots there are. The centre is none.
const SLOTS: usize = 6;

/// A row beside the ring.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Line {
    /// The key combination with this id.
    Combo(String),
    Add,
    /// The keyboard row.
    KeyRow,
    Reset,
}

impl Line {
    fn id(&self) -> &str {
        match self {
            Line::Combo(id) => id,
            Line::Add => "add",
            Line::KeyRow => "key row",
            Line::Reset => "reset",
        }
    }
}

/// The rows from the top, on a platform with a keyboard row or without.
fn lines(cfg: &OverlayConfig, key_row: bool) -> Vec<Line> {
    let combos = cfg.shortcuts.iter().map(|s| Line::Combo(s.id.clone()));
    let key_row = key_row.then_some(Line::KeyRow);
    (combos.chain([Line::Add]).chain(key_row))
        .chain([Line::Reset])
        .collect()
}

/// What a pointer has taken out of a slot, where it took it and how far it has it, design units.
#[derive(Clone, Copy)]
struct Carry {
    slot: usize,
    from: (f64, f64),
    by: (f64, f64),
}

impl Carry {
    /// A pointer that goes no further than this has pressed the slot.
    const SLOP: f64 = 10.0;

    fn moved(&self) -> bool {
        self.by.0.hypot(self.by.1) > Self::SLOP
    }
}

pub(crate) struct RingEditorScreen {
    scope: Scope,
    /// The slot that the controller is on.
    slot: usize,
    /// The row that has focus. Without one the ring has it.
    on: Option<Line>,
    /// Where the stick is held, also while a row or the picker has focus. The steps that ride along
    /// with a held stick are none on the ring.
    stick: Option<u8>,
    /// The stick took focus to the rows: the step that comes with it is none.
    swallow: bool,
    /// The slot whose content the next OK swaps with that of the slot it is on.
    lifted: Option<usize>,
    carried: Option<Carry>,
    /// The slot that the picker is open for.
    picking: Option<usize>,
    /// Reset fires on the second press, with no other step between.
    reset_armed: bool,
}

/// What a player does.
pub(crate) enum Msg {
    /// The stick went to a sixth of the circle, or was let go.
    Stick(Option<u8>),
    /// A step on the ring.
    Turn(MenuDir),
    /// OK on the slot.
    Slot,
    Lift,
    PutDown,
    /// A pointer pressed this slot, there.
    Take(usize, (f64, f64)),
    /// It has what was in the slot there now.
    Carry(f64, f64),
    /// It lets go of that, over a slot or beside them all.
    Drop(Option<usize>),
    /// It is gone, and what it carried is back in its slot.
    Lost,
    /// Focus came to a row, or to the ring.
    On(Option<usize>),
    /// OK on a row.
    Choose(usize),
    /// A step on the rows that is not for the next one of them.
    Leave(MenuDir),
    Pick(String),
    Close,
}

impl RingEditorScreen {
    pub(crate) fn new(scope: Scope) -> RingEditorScreen {
        RingEditorScreen {
            scope,
            slot: 0,
            on: None,
            stick: None,
            swallow: false,
            lifted: None,
            carried: None,
            picking: None,
            reset_armed: false,
        }
    }

    fn cfg(&self, ctx: &Ctx) -> OverlayConfig {
        let blob = &self.scope.settings(ctx).overlay_actions;
        ring_config(blob, ctx.device.platform)
    }

    fn lines(&self, ctx: &Ctx) -> Vec<Line> {
        let console = ring_platform(ctx.device.platform) == RingPlatform::Console;
        lines(&self.cfg(ctx), console)
    }

    fn carries(&self) -> bool {
        self.lifted.is_some() || self.carried.is_some()
    }

    /// Keeps the ring as `f` makes it.
    fn write(&self, ctx: &mut Ctx, fx: &mut Outbox, f: impl FnOnce(&mut OverlayConfig)) {
        let mut cfg = self.cfg(ctx);
        f(&mut cfg);
        let save = |s: &mut Settings| s.overlay_actions = cfg.to_json();
        self.scope.write("overlay_actions", ctx, fx, save);
    }

    fn go(&mut self, slot: usize) -> Option<MenuPulse> {
        self.slot = slot;
        Some(MenuPulse::Move)
    }

    /// From the lowest slot on to the first row.
    fn descend(&self, ctx: &Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let first = self.lines(ctx).swap_remove(0);
        fx.focus = Some(Focus::On(first.id().into()));
        Some(MenuPulse::Move)
    }

    fn stick(&mut self, at: Option<u8>, ctx: &Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        let was = std::mem::replace(&mut self.stick, at);
        // Let go, it leaves the slot as it is: the centre is none.
        let to = usize::from(at?) % SLOTS;
        if self.on.is_some() || self.picking.is_some() {
            return None;
        }
        if to != self.slot {
            return self.go(to);
        }
        if to != LOWEST || was.is_some() || self.carries() {
            return None;
        }
        self.swallow = true;
        self.descend(ctx, fx)
    }

    fn turn(&mut self, dir: MenuDir, ctx: &Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        if self.stick.is_some() {
            return None;
        }
        self.go(match dir {
            MenuDir::Right => (self.slot + 1) % SLOTS,
            MenuDir::Left => (self.slot + SLOTS - 1) % SLOTS,
            MenuDir::Up => 0,
            MenuDir::Down if self.slot == LOWEST && !self.carries() => {
                return self.descend(ctx, fx);
            }
            MenuDir::Down => LOWEST,
        })
    }

    /// OK on a row. Reset takes a second one; each other row opens an editor.
    fn choose(&mut self, line: Line, ctx: &mut Ctx, fx: &mut Outbox) -> MenuPulse {
        let armed = std::mem::take(&mut self.reset_armed);
        let cfg = self.cfg(ctx);
        let existing = match &line {
            Line::Reset if armed => {
                // An empty blob is the platform's default.
                let save = |s: &mut Settings| s.overlay_actions.clear();
                self.scope.write("overlay_actions", ctx, fx, save);
                fx.toast = Some(con::console_ring_reset_toast().into());
                return MenuPulse::Confirm;
            }
            Line::Reset => {
                self.reset_armed = true;
                return MenuPulse::Boundary;
            }
            Line::KeyRow => {
                let editor = KeyRowEditorScreen::new(self.scope.clone());
                fx.push(Screen::KeyRowEditor(Hosted::of(editor)));
                return MenuPulse::Confirm;
            }
            Line::Combo(id) => cfg.shortcut(id),
            Line::Add => None,
        };
        let editor = KeyComboEditorScreen::new(existing, self.scope.clone());
        fx.push(Screen::KeyComboEditor(Hosted::of(editor)));
        MenuPulse::Confirm
    }
}

impl ScreenState for RingEditorScreen {
    type Msg = Msg;

    fn step(&mut self, msg: Msg, ctx: &mut Ctx, fx: &mut Outbox) -> Option<MenuPulse> {
        // Focus comes to the row with the step to swallow still ahead.
        let swallowed = !matches!(msg, Msg::On(_)) && std::mem::take(&mut self.swallow);
        match msg {
            Msg::Stick(at) => return self.stick(at, ctx, fx),
            Msg::Turn(dir) => return self.turn(dir, ctx, fx),
            Msg::Slot => match self.lifted.take() {
                Some(from) if from != self.slot => {
                    let to = self.slot;
                    self.write(ctx, fx, |cfg| cfg.ring.swap(from, to));
                }
                Some(_) => {}
                None => {
                    self.picking = Some(self.slot);
                    return Some(MenuPulse::Open);
                }
            },
            Msg::Lift => {
                self.lifted = Some(self.slot).filter(|slot| self.lifted != Some(*slot));
            }
            Msg::PutDown => {
                self.lifted = None;
                return Some(MenuPulse::Back);
            }
            Msg::Take(slot, from) => {
                let by = (0.0, 0.0);
                self.carried = Some(Carry { slot, from, by });
                (self.slot, self.lifted) = (slot, None);
                fx.focus = Some(Focus::On(RING.into()));
                return None;
            }
            Msg::Carry(x, y) => {
                let c = self.carried.as_mut()?;
                c.by = (x - c.from.0, y - c.from.1);
                return None;
            }
            // The pointer that carries a disc plays nothing until its press turns out to be a pick.
            Msg::Drop(to) => {
                match (self.carried.take(), to) {
                    (Some(c), _) if !c.moved() => {
                        self.picking = Some(c.slot);
                        return Some(MenuPulse::Open);
                    }
                    (Some(c), Some(to)) => self.write(ctx, fx, |cfg| cfg.ring.swap(c.slot, to)),
                    _ => {}
                }
                return None;
            }
            Msg::Lost => {
                self.carried = None;
                return None;
            }
            Msg::On(row) => {
                self.on = row.map(|i| self.lines(ctx).swap_remove(i));
                self.reset_armed = false;
                return Some(MenuPulse::Move);
            }
            Msg::Choose(i) => {
                let line = self.lines(ctx).swap_remove(i);
                return Some(self.choose(line, ctx, fx));
            }
            Msg::Leave(_) if swallowed => return None,
            Msg::Leave(MenuDir::Up) => {
                self.slot = LOWEST;
                fx.focus = Some(Focus::On(RING.into()));
                return Some(MenuPulse::Move);
            }
            Msg::Leave(dir) => {
                self.reset_armed = false;
                fx.focus = Some(Focus::Refused(dir));
                return Some(MenuPulse::Boundary);
            }
            Msg::Pick(id) => {
                if let Some(slot) = self.picking.take() {
                    self.write(ctx, fx, |cfg| cfg.ring[slot] = SlotId::parse(&id));
                }
            }
            Msg::Close => {
                self.picking = None;
                return Some(MenuPulse::Back);
            }
        }
        Some(MenuPulse::Confirm)
    }

    fn title(&self) -> String {
        c::ring_editor_title().into()
    }

    fn title_icon(&self) -> Option<&'static str> {
        Some("ellipsis")
    }

    fn hints(&self, _: &Ctx) -> Vec<Hint> {
        let confirm = |label| Hint::new(HintKey::Confirm, label);
        let back = |label| Hint::new(HintKey::Back, label);
        let leave = back(common::common_back());
        let lift = |label| Hint::new(HintKey::Secondary, label);
        let down = con::console_hint_put_down();
        match &self.on {
            _ if self.picking.is_some() => vec![
                confirm(common::common_choose()),
                back(common::common_cancel()),
            ],
            None if self.carries() => {
                vec![
                    confirm(con::console_hint_drop_here()),
                    lift(down),
                    back(down),
                ]
            }
            None => vec![
                confirm(common::common_change()),
                lift(con::console_hint_lift()),
                leave,
            ],
            Some(Line::Combo(_) | Line::KeyRow) => vec![confirm(common::common_edit()), leave],
            Some(Line::Add) => vec![confirm(common::common_add()), leave],
            Some(Line::Reset) => vec![confirm(common::common_reset()), leave],
        }
    }
}

#[cfg(test)]
mod tests;
