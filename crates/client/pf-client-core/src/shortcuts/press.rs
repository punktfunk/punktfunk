//! What a fired key-like shortcut presses on the host: a key combination, or a pad's Guide or
//! Quick Access ([`OwedEdges`]). Pure: events out, the caller owns the clock and the wire.

use super::{Phase, TAP_PRESS};
use punktfunk_core::input::{key_vk, InputEvent, InputKind};
use std::time::{Duration, Instant};

/// The wire events of a key combination in `phase`: every key down in order, then every key up
/// in reverse. [`Phase::Down`] is only the downs and [`Phase::Up`] only the ups. A tap sends both
/// at once, its ups as tap releases ([`InputEvent::tap_release`]), so the keys stay down long
/// enough for a game to see them. Empty when `keys` is empty or holds a name [`key_vk`] lacks.
pub fn key_events(keys: &[String], phase: Phase) -> Vec<InputEvent> {
    let vks: Option<Vec<u8>> = keys.iter().map(|k| key_vk(k)).collect();
    let vks = vks.unwrap_or_default();
    let event = |kind, vk: u8| InputEvent {
        kind,
        _pad: [0; 3],
        code: vk.into(),
        x: 0,
        y: 0,
        flags: 0,
    };
    let mut events = Vec::new();
    if phase != Phase::Up {
        events.extend(vks.iter().map(|&vk| event(InputKind::KeyDown, vk)));
    }
    if phase != Phase::Down {
        let ups = vks.iter().rev().map(|&vk| event(InputKind::KeyUp, vk));
        events.extend(ups.map(|up| match phase {
            Phase::Up => up,
            _ => up.tap_release(),
        }));
    }
    events
}

/// A pad button or button chord in `phase`, as `(bit, down, after)`: each press [`TAP_PRESS`]
/// after the one before, then every release together, last pressed first. [`Phase::Down`] is only
/// the presses and [`Phase::Up`] only the releases. Apart, because core folds per-transition
/// sends into one state, and because a chord's first button has to be held before its second
/// counts.
pub fn pad_events(presses: &[u32], phase: Phase) -> Vec<(u32, bool, Duration)> {
    let mut events = Vec::new();
    let mut up = Duration::ZERO;
    if phase != Phase::Up {
        let downs = presses.iter().zip(0u32..);
        events.extend(downs.map(|(&b, i)| (b, true, TAP_PRESS * i)));
        up = TAP_PRESS * presses.len() as u32;
    }
    if phase != Phase::Down {
        events.extend(presses.iter().rev().map(|&b| (b, false, up)));
    }
    events
}

/// Made-up pad edges still to go out, `(due, pad, bit, down)` in send order.
#[derive(Default)]
pub struct OwedEdges(Vec<(Instant, u8, u32, bool)>);

impl OwedEdges {
    /// Queues `presses` in `phase` on `pad` ([`pad_events`]): from `now`, or [`TAP_PRESS`] after
    /// the last edge `pad` still owes, so no press or pause between two is too short to see.
    pub fn push(&mut self, pad: u8, presses: &[u32], phase: Phase, now: Instant) {
        let owed = self.0.iter().filter(|e| e.1 == pad).map(|e| e.0).max();
        let start = owed.map_or(now, |t| now.max(t + TAP_PRESS));
        let edges = pad_events(presses, phase).into_iter();
        self.0
            .extend(edges.map(|(bit, down, after)| (start + after, pad, bit, down)));
    }

    /// Takes the edges due by `now`, as wire events.
    pub fn due(&mut self, now: Instant) -> Vec<InputEvent> {
        let mut events = Vec::new();
        self.0.retain(|&(due, pad, bit, down)| {
            if due <= now {
                events.push(button_event(pad, bit, down));
            }
            due > now
        });
        events
    }

    /// Forgets the edges of `pad`, or of every pad, and returns the releases the host still needs:
    /// those of presses that went out. An edge sent after a pad's removal plugs it in again, so
    /// a pad that leaves is flushed first.
    pub fn flush(&mut self, pad: Option<u8>) -> Vec<InputEvent> {
        let (mut unsent, mut events) = (Vec::new(), Vec::new());
        self.0.retain(|&(_, p, bit, down)| {
            if pad.is_some_and(|pad| pad != p) {
                return true;
            }
            if down {
                unsent.push((p, bit));
            } else if let Some(i) = unsent.iter().position(|&u| u == (p, bit)) {
                unsent.swap_remove(i);
            } else {
                events.push(button_event(p, bit, false));
            }
            false
        });
        events
    }
}

fn button_event(pad: u8, bit: u32, down: bool) -> InputEvent {
    InputEvent {
        kind: InputKind::GamepadButton,
        _pad: [0; 3],
        code: bit,
        x: down.into(),
        y: 0,
        flags: pad.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use punktfunk_core::input::gamepad::{BTN_A, BTN_GUIDE};

    /// `(pad, bit, down)` of each event.
    fn edges(events: Vec<InputEvent>) -> Vec<(u32, u32, bool)> {
        (events.iter().map(|e| (e.flags, e.code, e.x != 0))).collect()
    }

    #[test]
    fn a_pads_owed_edges_stay_apart_and_in_order() {
        let (mut owed, t) = (OwedEdges::default(), Instant::now());
        owed.push(0, &[BTN_GUIDE], Phase::Tap, t);
        owed.push(0, &[BTN_GUIDE], Phase::Tap, t);
        for (n, down) in [true, false, true, false].into_iter().enumerate() {
            let due = owed.due(t + TAP_PRESS * n as u32);
            assert_eq!(edges(due), [(0, BTN_GUIDE, down)], "edge {n}");
        }

        let chord = [BTN_GUIDE, BTN_A];
        owed.push(1, &chord, Phase::Down, t);
        owed.push(1, &chord, Phase::Up, t);
        assert_eq!(edges(owed.due(t)), [(1, BTN_GUIDE, true)]);
        assert_eq!(edges(owed.due(t + TAP_PRESS)), [(1, BTN_A, true)]);
        assert_eq!(
            edges(owed.due(t + TAP_PRESS * 2)),
            [(1, BTN_A, false), (1, BTN_GUIDE, false)]
        );
        assert!(owed.0.is_empty());
    }

    #[test]
    fn a_flush_releases_only_what_went_out_on_that_pad() {
        let (mut owed, t) = (OwedEdges::default(), Instant::now());
        for pad in 0..2 {
            owed.push(pad, &[BTN_GUIDE, BTN_A], Phase::Tap, t);
        }
        assert_eq!(owed.due(t).len(), 2, "each pad's Guide");
        assert_eq!(edges(owed.flush(Some(0))), [(0, BTN_GUIDE, false)]);
        assert_eq!(edges(owed.due(t + TAP_PRESS)), [(1, BTN_A, true)]);
        assert_eq!(owed.flush(None).len(), 2);
        assert!(owed.0.is_empty());
    }

    #[test]
    fn a_combination_goes_down_in_order_and_up_in_reverse() {
        let keys = ["alt", "tab"].map(String::from);
        let edges = |phase| -> Vec<(InputKind, u32, bool)> {
            (key_events(&keys, phase).iter())
                .map(|e| (e.kind, e.code, e.flags != 0))
                .collect()
        };
        let (down, up) = (InputKind::KeyDown, InputKind::KeyUp);
        assert_eq!(
            edges(Phase::Down),
            [(down, 0x12, false), (down, 0x09, false)]
        );
        assert_eq!(edges(Phase::Up), [(up, 0x09, false), (up, 0x12, false)]);
        let tap = [
            (down, 0x12, false),
            (down, 0x09, false),
            (up, 0x09, true),
            (up, 0x12, true),
        ];
        assert_eq!(edges(Phase::Tap), tap);
        assert_eq!(edges(Phase::Once), tap);
    }

    #[test]
    fn a_combination_with_an_unknown_key_sends_nothing() {
        let keys = ["ctrl", "hyper"].map(String::from);
        assert!(key_events(&keys, Phase::Tap).is_empty());
        assert!(key_events(&[], Phase::Tap).is_empty());
    }

    #[test]
    fn a_held_pad_chord_presses_apart_and_lets_go_together() {
        let chord = [BTN_GUIDE, BTN_A];
        assert_eq!(
            pad_events(&chord, Phase::Down),
            [(BTN_GUIDE, true, Duration::ZERO), (BTN_A, true, TAP_PRESS)]
        );
        assert_eq!(
            pad_events(&chord, Phase::Up),
            [
                (BTN_A, false, Duration::ZERO),
                (BTN_GUIDE, false, Duration::ZERO)
            ]
        );
    }
}
