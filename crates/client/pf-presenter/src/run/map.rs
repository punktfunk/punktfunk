//! The map of the sides, as the run loop drives it: what opens it (☰ on a console, the chip or
//! the hint tray's ☰, the ring's Split screen), whose presses reach it, and what it asks of the
//! window's [`Sides`] and the sides' streams. The compact map is the same panel for a controller
//! that comes into use during a split; until it picks a side it steers nothing.
//!
//! The map itself, its focus and its rules, is the console's (`pf-console-ui` `screens/map.rs`).

use super::*;
use pf_client_core::gamepad::MenuEvent;
use pf_client_core::sides::MapAction;

impl Shell {
    /// Opens the map on `side` for `who`, over its console or its stream.
    fn open_map(&mut self, side: SideId, who: Who) {
        if let Some(o) = self.overlay.as_mut() {
            o.open_map(side, &self.layout, who);
        }
    }

    /// A menu event of a controller on `side`, before the side hears it: ☰ on the side's
    /// console opens its map for that controller, and an open map hears only the one it is
    /// open for. `true` when the event is spent here.
    pub(super) fn map_menu(&mut self, side: SideId, console: bool, ev: &PadMenuEvent) -> bool {
        let Some(o) = self.overlay.as_ref() else {
            return false;
        };
        match o.map_open(side) {
            Some(who) => who != Who::Pad(ev.pad),
            None if ev.event == MenuEvent::Menu && console && self.browse => {
                self.open_map(side, Who::Pad(ev.pad));
                true
            }
            None => false,
        }
    }

    /// A menu event of a controller with no side during a split. The first press opens the
    /// compact map for it; a press of another controller with no side waits until that one
    /// picks. The pick places it.
    pub(super) fn sideless_menu_event(&mut self, ev: PadMenuEvent) {
        let Some(o) = self.overlay.as_mut() else {
            return;
        };
        match o.compact_for() {
            None => o.open_compact(&self.layout, ev.pad),
            Some(pad) if pad == ev.pad => {
                if let Some(MapAction::Move(Who::Pad(pad), side)) = o.compact_menu(ev.event) {
                    self.layout.place(pad, side);
                    self.sides_changed();
                }
            }
            Some(_) => {}
        }
    }

    /// Once a pass: a side's map whose controller disconnected closes unanswered, as does the
    /// compact map once its controller leaves use or the window has one side. Then each side's
    /// asks for the map and what its map answered, then the sides' facts again for every
    /// console when a stream came or went.
    pub(super) fn map_tick(&mut self, sides: &mut Vec<Side>) {
        if !self.browse {
            return;
        }
        let ids: Vec<SideId> = sides.iter().map(|s| s.id).collect();
        let pads = self.gamepad.pads();
        if let Some(o) = self.overlay.as_mut() {
            for &id in &ids {
                if o.map_open(id).is_some_and(|who| !opener_here(&pads, who)) {
                    o.close_map(id);
                }
            }
            let split = self.layout.count() > 1;
            if o.compact_for()
                .is_some_and(|pad| !compact_stays(&pads, pad, split))
            {
                o.close_compact();
            }
        }
        for id in ids {
            let Some(o) = self.overlay.as_mut() else {
                return;
            };
            if o.map_asked(id) {
                self.open_map(id, Who::Keyboard);
            }
            let Some(o) = self.overlay.as_mut() else {
                return;
            };
            if o.ring_asked_map(id) {
                let opener = at(sides, id).and_then(|i| sides[i].ring_opener);
                let who = self.ring_opener_who(id, opener);
                self.open_map(id, who);
            }
            while let Some(action) = self.overlay.as_mut().and_then(|o| o.take_map_action(id)) {
                self.map_action(sides, action);
            }
        }
        let streams: Vec<(SideId, bool)> = sides.iter().map(|s| (s.id, s.engaged())).collect();
        if streams != self.streams_told {
            self.streams_told = streams;
            if let Some(o) = self.overlay.as_mut() {
                o.set_sides(&self.layout);
            }
        }
    }

    /// Who opened `side`'s ring: the controller on wire pad `opener`, its player number less
    /// one, else the keyboard.
    fn ring_opener_who(&self, side: SideId, opener: Option<u8>) -> Who {
        let Some(index) = opener else {
            return Who::Keyboard;
        };
        let number = index.saturating_add(1);
        (self.gamepad.pads().iter())
            .filter(|p| p.side.is_none_or(|on| on == side))
            .find(|p| p.number == Some(number))
            .and_then(|p| p.id.parse().ok())
            .map_or(Who::Keyboard, Who::Pad)
    }

    /// Carries out what a map asked. Opening and closing go through [`Shell::open_side`] and
    /// [`Shell::close_side`]; a move puts a controller on its side, or the keyboard as a click
    /// does.
    fn map_action(&mut self, sides: &mut Vec<Side>, action: MapAction) {
        tracing::info!(?action, "map");
        match action {
            MapAction::Open(who) => {
                if who == Who::Keyboard {
                    let kb = keyboard_at(sides, &self.layout);
                    self.leave(&mut sides[kb]);
                }
                self.open_side(sides, who);
                return;
            }
            MapAction::Move(Who::Pad(pad), side) => self.layout.place(pad, side),
            MapAction::Move(Who::Keyboard, side) => {
                let kb = keyboard_at(sides, &self.layout);
                if sides[kb].id != side {
                    self.leave(&mut sides[kb]);
                    self.layout.click(side);
                }
            }
            MapAction::Close(side) => {
                self.close_side(sides, side);
                return;
            }
            MapAction::Stack => {
                self.layout.stack();
                ask_sizes(sides);
            }
            MapAction::Cancel => return,
        }
        self.sides_changed();
    }

    /// While the window is split, a controller that goes on over another of its links keeps
    /// its side under the new handle, and one that disconnects or rests leaves its side: it
    /// picks one again when it next comes into use.
    pub(super) fn placement_tick(&mut self, sides: &[Side]) {
        if self.layout.count() == 1 {
            return;
        }
        let pads = self.gamepad.pads();
        let mut moved = false;
        for (to, from) in pads
            .iter()
            .filter_map(|p| Some((p.id.parse().ok()?, p.was?)))
        {
            moved |= self.layout.hand(from, to);
        }
        let gone: Vec<u32> = (sides.iter())
            .flat_map(|side| self.layout.pads(side.id))
            .filter(|id| !in_use(&pads, *id))
            .collect();
        if gone.is_empty() && !moved {
            return;
        }
        for id in gone {
            self.layout.gone(id);
        }
        self.sides_changed();
    }

    /// Every controller in use now is on the window's one side, so a split keeps it there.
    pub(super) fn place_in_use(&mut self) {
        for p in self.gamepad.pads() {
            if let (Ok(id), true) = (p.id.parse(), p.number.is_some() && p.held.is_none()) {
                self.layout.came_into_use(id);
            }
        }
    }

    /// Once a pass: each side's console hears the player numbers of the connected controllers
    /// on the side. A number held for a controller that dropped out is not one of them.
    pub(super) fn players_tick(&mut self, sides: &[Side]) {
        let Some(o) = self.overlay.as_mut() else {
            return;
        };
        let pads = self.gamepad.pads();
        for side in sides {
            let numbers: Vec<u8> = (pads.iter())
                .filter(|p| p.side == Some(side.id) && p.held.is_none())
                .filter_map(|p| p.number)
                .collect();
            o.side_players(side.id, &numbers);
        }
    }

    /// The layout changed: the pad worker and every console hear it, and the window takes the
    /// smallest size its sides allow, within the room its display has. One side sets no limit.
    pub(super) fn sides_changed(&mut self) {
        self.gamepad.set_sides(&self.layout);
        let display = self.window.get_display();
        let room = display
            .and_then(|d| d.get_usable_bounds())
            .ok()
            .map(|area| {
                // Windows and X11 report the frame; Wayland reports none.
                let (top, left, bottom, right) = self.window.border_size().unwrap_or_default();
                let (frame_w, frame_h) = (u32::from(left + right), u32::from(top + bottom));
                (
                    area.width().saturating_sub(frame_w),
                    area.height().saturating_sub(frame_h),
                )
            });
        let least = self.layout.least(SIDE_MIN.0, SIDE_MIN.1).unwrap_or((0, 0));
        let (w, h) = within(least, room);
        if let Err(e) = self.window.set_minimum_size(w, h) {
            tracing::debug!(error = %e, "window minimum size not set");
        }
        if let (true, Some(o)) = (self.browse, self.overlay.as_mut()) {
            o.set_sides(&self.layout);
        }
    }
}

/// The smallest side, in window points: the console lays out down to 710×600 design units at
/// its smallest scale of 0.75, and a cut lands on an even pixel.
const SIDE_MIN: (u32, u32) = (534, 450);

/// `least` held to the `room` a display has for the window: a split never grows the window
/// past the screen's edge. No room known: `least`.
fn within(least: (u32, u32), room: Option<(u32, u32)>) -> (u32, u32) {
    room.map_or(least, |(w, h)| (least.0.min(w), least.1.min(h)))
}

/// The sides' parts changed: each stream asks for its new size once the debounce settles.
pub(super) fn ask_sizes(sides: &mut [Side]) {
    for st in sides.iter_mut().filter_map(|s| s.stream.as_mut()) {
        st.resize_pending = Some(Instant::now());
    }
}

/// A side's map stays open while its opener is the keyboard or a connected controller.
fn opener_here(pads: &[pf_client_core::gamepad::PadInfo], who: Who) -> bool {
    match who {
        Who::Keyboard => true,
        Who::Pad(id) => pads.iter().any(|p| p.id.parse() == Ok(id)),
    }
}

/// The compact map for controller `pad` stays while the window is split and `pad` is connected
/// and in use.
fn compact_stays(pads: &[pf_client_core::gamepad::PadInfo], pad: u32, split: bool) -> bool {
    split && in_use(pads, pad)
}

/// Controller `id` is connected with a number in use, or a place held for it.
fn in_use(pads: &[pf_client_core::gamepad::PadInfo], id: u32) -> bool {
    (pads.iter()).any(|p| p.id.parse() == Ok(id) && p.number.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pf_client_core::gamepad::PadInfo;

    /// Three or four sides need 900 points of height; an 800-point display gives what it has.
    #[test]
    fn a_split_never_asks_for_more_than_the_display_has() {
        assert_eq!(within((1068, 900), Some((1280, 760))), (1068, 760));
        assert_eq!(within((1068, 900), Some((1920, 1040))), (1068, 900));
        assert_eq!(within((1068, 900), None), (1068, 900));
        assert_eq!(
            within((0, 0), Some((1280, 760))),
            (0, 0),
            "one side: no limit"
        );
    }

    fn pad(id: &str, number: Option<u8>) -> PadInfo {
        PadInfo {
            id: id.into(),
            number,
            ..PadInfo::default()
        }
    }

    /// A side's map stays for the keyboard and for a connected controller. A controller that
    /// disconnected is listed only by the number held for it, so its map closes.
    #[test]
    fn a_map_closes_when_its_controller_disconnects() {
        let pads = [pad("1", Some(1)), pad("2", None), pad("held:3", Some(3))];
        #[rustfmt::skip]
        let rows = [
            ("a connected opener keeps its map", Who::Pad(1), true),
            ("a resting opener keeps its map", Who::Pad(2), true),
            ("an opener whose number is held closes it", Who::Pad(3), false),
            ("an opener that is gone closes it", Who::Pad(4), false),
            ("the keyboard keeps its map", Who::Keyboard, true),
        ];
        for (name, who, want) in rows {
            assert_eq!(opener_here(&pads, who), want, "{name}");
        }
    }

    /// The compact map stays only for a controller still in use while the window is split.
    #[test]
    fn the_compact_map_closes_with_its_controller_or_the_split() {
        let pads = [pad("1", Some(1)), pad("2", None), pad("held:3", Some(3))];
        #[rustfmt::skip]
        let rows = [
            ("a controller in use keeps it during a split", 1, true, true),
            ("a controller that rests closes it", 2, true, false),
            ("a controller whose number is held closes it", 3, true, false),
            ("a controller that is gone closes it", 4, true, false),
            ("one side again closes it", 1, false, false),
        ];
        for (name, id, split, want) in rows {
            assert_eq!(compact_stays(&pads, id, split), want, "{name}");
        }
    }
}
