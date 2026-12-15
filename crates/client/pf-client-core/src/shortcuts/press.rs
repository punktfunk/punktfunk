//! What a fired key-like shortcut presses on the host: a key combination, or a pad's Guide or
//! Quick Access. Pure: events out, the caller owns the clock and the wire.

use super::{Phase, TAP_PRESS};
use punktfunk_core::input::{key_vk, InputEvent, InputKind};
use std::time::Duration;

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

#[cfg(test)]
mod tests {
    use super::*;
    use punktfunk_core::input::gamepad::{BTN_A, BTN_GUIDE};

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
