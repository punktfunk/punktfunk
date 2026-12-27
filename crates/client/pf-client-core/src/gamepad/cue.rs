//! How a menu pad plays a cue, over plain values. [`actuator`] picks the kind of actuator,
//! [`CueWrites`] holds the writes still to make and says which is due, [`port_plan`] decides
//! between a DualSense's audio port and its motors. The player ([`super::cue_player`]) asks,
//! and performs the answer on its SDL handle.
//!
//! No SDL type, so the table tests below run on the Mac.

use crate::haptics::{self, Feel};
use crate::switch_rumble::{self, encode};
use punktfunk_core::config::GamepadPref;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// The shortest run of a spinning motor that is felt, in ms: its weight has to start turning.
const SPUN_FLOOR_MS: u16 = 30;
/// The shortest rumble of a pad that plays rumble on linear actuators, in ms: a DualSense's
/// coils, a Steam Deck and a Steam Controller 2 answer at once.
const LINEAR_FLOOR_MS: u16 = 20;
/// The shortest rumble of a Switch pad through SDL, in ms: SDL writes one every 30 ms at most,
/// so it stops nothing sooner.
const SWITCH_FLOOR_MS: u16 = 35;

/// How long a Bluetooth pad's first cue waits for its port before the motors play it. The
/// port is one open HID handle, so it is there within a few ms.
const BT_OPEN_WAIT: Duration = Duration::from_millis(15);
/// An audio port or a HID node with no cue for this long closes.
const PORT_IDLE: Duration = Duration::from_secs(5);
/// A port that failed is tried again by the first cue after this long.
const PORT_RETRY: Duration = Duration::from_secs(30);

/// What plays a cue on a menu pad.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Actuator {
    /// A DualSense's voice coils, as PCM through its audio port.
    Coils,
    /// A Switch pad's two frequency bands, as rumble reports.
    Bands,
    /// The trackpads of a Steam Deck or a Steam Controller, as pulse trains.
    Pulses,
    /// Two motors, through SDL's rumble.
    Motors,
}

/// What a menu pad is, as far as a cue cares.
#[derive(Clone, Copy, Debug)]
pub(super) struct CuePad {
    pub(super) pref: GamepadPref,
    /// USB vendor and product id.
    pub(super) usb: (u16, u16),
    /// Steam Input's pad: the ids are Steam's, not those of the controller behind it.
    pub(super) steam_virtual: bool,
    /// Steam's pad for the own controls of the Deck this runs on.
    pub(super) deck: bool,
    /// A DualSense or its Edge whose haptics the player left on.
    pub(super) coils: bool,
    /// Two Joy-Cons SDL joined, each half open beside SDL's handle ([`joined_halves`]).
    pub(super) halves: bool,
}

/// One Joy-Con played alone.
fn lone_joycon(usb: (u16, u16)) -> bool {
    matches!(usb, (0x057E, 0x2006 | 0x2007))
}

pub(super) fn actuator(pad: &CuePad) -> Actuator {
    use GamepadPref as P;
    if pad.deck {
        return Actuator::Pulses;
    }
    if pad.steam_virtual {
        return Actuator::Motors;
    }
    if pad.coils {
        return Actuator::Coils;
    }
    if pad.halves || lone_joycon(pad.usb) {
        return Actuator::Bands;
    }
    match pad.pref {
        P::SwitchPro => Actuator::Bands,
        P::SteamController | P::SteamController2 | P::SteamController2Puck => Actuator::Pulses,
        P::Auto
        | P::Xbox360
        | P::XboxOne
        | P::XboxElite
        | P::DualSense
        | P::DualSenseEdge
        | P::DualShock4
        | P::SteamDeck
        | P::JoyConPair
        | P::Switch2Pro
        | P::Switch2GameCube
        | P::EightBitDoUltimate2
        | P::EightBitDoPro2
        | P::EightBitDoPro3
        | P::HoripadSteam
        | P::RazerKishiV2
        | P::RazerKishiV3
        | P::RazerKishiV3Pro
        | P::RazerKishiUltra => Actuator::Motors,
    }
}

/// Whether SDL's own driver joined this pair of the first Switch, `path` being what SDL calls
/// its node. A pair the system joined has an event device's path, and the system's driver owns
/// its rumble.
pub(super) fn joined_by_sdl(usb: (u16, u16), path: Option<&str>) -> bool {
    usb == (0x057E, 0x2008) && path == Some("nintendo_joycons_combined")
}

/// The HID nodes of a joined pair, `[left, right]`, out of every Nintendo node as its product id
/// and its path. SDL does not say which two Joy-Cons it joined: a pair has no serial, and its
/// path is the same for every pair. So the halves are known only when one left and one right
/// Joy-Con are all there is. With another one, or one in a charging grip, it is `None` and the
/// pair plays on its motors.
pub(super) fn joined_halves(nodes: impl IntoIterator<Item = (u16, String)>) -> Option<[String; 2]> {
    let (mut left, mut right) = (None, None);
    for (product, path) in nodes {
        let half = match product {
            0x2006 => &mut left,
            0x2007 => &mut right,
            // The grip, and the right and the left Joy-Con 2.
            0x200E | 0x2066 | 0x2067 => return None,
            _ => continue,
        };
        // The same path again is another usage of the same Joy-Con.
        if half.get_or_insert_with(|| path.clone()) != &path {
            return None;
        }
    }
    Some([left?, right?])
}

fn motor_floor_ms(pad: &CuePad) -> u16 {
    use GamepadPref as P;
    if lone_joycon(pad.usb) {
        return SWITCH_FLOOR_MS;
    }
    match pad.pref {
        P::SwitchPro | P::JoyConPair => SWITCH_FLOOR_MS,
        P::DualSense | P::DualSenseEdge => LINEAR_FLOOR_MS,
        P::SteamDeck | P::SteamController2 | P::SteamController2Puck => LINEAR_FLOOR_MS,
        P::Auto
        | P::Xbox360
        | P::XboxOne
        | P::XboxElite
        | P::DualShock4
        | P::SteamController
        | P::Switch2Pro
        | P::Switch2GameCube
        | P::EightBitDoUltimate2
        | P::EightBitDoPro2
        | P::EightBitDoPro3
        | P::HoripadSteam
        | P::RazerKishiV2
        | P::RazerKishiV3
        | P::RazerKishiV3Pro
        | P::RazerKishiUltra => SPUN_FLOOR_MS,
    }
}

/// One write to a pad.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum CueWrite {
    /// SDL's rumble call, which ends the level itself after `ms`.
    Motors { low: u16, high: u16, ms: u16 },
    /// A Switch rumble report, for a [`switch_rumble::Pacer`].
    Switch([u8; switch_rumble::REPORT_LEN]),
    /// A trackpad pulse train, as the feature report that starts it.
    Pulse([u8; 65]),
    /// A Steam Controller 2's trackpad pulse train, as the output report that starts it.
    PulseOut([u8; 8]),
}

/// One cue's writes on one pad, each at its time after `start`.
pub(super) struct CueWrites {
    pub(super) feel: Feel,
    pub(super) start: Instant,
    /// In time order, in ms after `start`.
    queue: VecDeque<(u16, CueWrite)>,
}

impl CueWrites {
    /// The writes of `feel`. For [`Actuator::Coils`] they are the motors', for a cue the audio
    /// port can't take.
    pub(super) fn new(feel: Feel, how: Actuator, pad: &CuePad, start: Instant) -> CueWrites {
        let writes = match how {
            Actuator::Bands => bands(&feel, pad),
            Actuator::Pulses => pulses(&feel, pad),
            Actuator::Coils | Actuator::Motors => motors(&feel, pad),
        };
        CueWrites {
            feel,
            start,
            queue: writes.into(),
        }
    }

    /// The same cue on the motors, for a pad that refused the write to its own actuator.
    pub(super) fn on_motors(&self, pad: &CuePad) -> CueWrites {
        CueWrites::new(self.feel, Actuator::Motors, pad, self.start)
    }

    /// The newest write due by `now`. Any before it is late and dropped.
    pub(super) fn due(&mut self, now: Instant) -> Option<CueWrite> {
        let at = now.saturating_duration_since(self.start).as_millis();
        let mut newest = None;
        while self.queue.front().is_some_and(|w| u128::from(w.0) <= at) {
            newest = self.queue.pop_front().map(|(_, write)| write);
        }
        newest
    }

    pub(super) fn done(&self) -> bool {
        self.queue.is_empty()
    }
}

/// SDL hands a Joy-Con pair's low level to the left half and the high one to the right, so
/// both halves take the stronger of the two.
fn motors(feel: &Feel, pad: &CuePad) -> Vec<(u16, CueWrite)> {
    let steps = haptics::motors(feel, motor_floor_ms(pad)).into_iter();
    steps
        .map(|s| {
            let (low, high) = if pad.pref == GamepadPref::JoyConPair {
                (s.low.max(s.high), s.low.max(s.high))
            } else {
                (s.low, s.high)
            };
            (
                s.at_ms,
                CueWrite::Motors {
                    low,
                    high,
                    ms: s.ms,
                },
            )
        })
        .collect()
}

/// Each step's report, then rest where the step ends. A step that starts as another ends
/// follows it without the rest ([`CueWrites::due`]).
fn bands(feel: &Feel, pad: &CuePad) -> Vec<(u16, CueWrite)> {
    // A Joy-Con alone is one hand: it plays either side in full.
    let pan = if lone_joycon(pad.usb) { 0.0 } else { feel.pan };
    let steps = haptics::bands(&Feel { pan, ..*feel });
    let mut writes = Vec::new();
    for (i, s) in steps.iter().enumerate() {
        let next = steps.get(i + 1).map_or(u16::MAX, |n| n.at_ms);
        writes.push((s.at_ms, CueWrite::Switch(encode(&s.sides))));
        let end = (s.at_ms + s.ms).min(next);
        writes.push((end, CueWrite::Switch(switch_rumble::NEUTRAL)));
    }
    writes
}

fn pulses(feel: &Feel, pad: &CuePad) -> Vec<(u16, CueWrite)> {
    use GamepadPref as P;
    // Only the second Steam Controller takes a pulse as an output report.
    let output = matches!(pad.pref, P::SteamController2 | P::SteamController2Puck);
    let steps = haptics::steam(feel).into_iter();
    steps
        .map(|s| match output {
            true => (s.at_ms, CueWrite::PulseOut(s.output_report())),
            false => (s.at_ms, CueWrite::Pulse(s.report())),
        })
        .collect()
}

/// Where a DualSense's audio port stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PortState {
    Opening,
    Open,
    /// It did not open, or the pad's audio device went away.
    Closed,
}

/// What a cue that wants the audio port does now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PortPlan {
    Play,
    Wait,
    Motors,
}

/// `waited` is how long the cue has been due. A wired pad's audio device takes far longer to
/// open than a cue may be late, so its first cue goes to the motors at once.
pub(super) fn port_plan(state: PortState, bluetooth: bool, waited: Duration) -> PortPlan {
    match state {
        PortState::Open => PortPlan::Play,
        PortState::Opening if bluetooth && waited < BT_OPEN_WAIT => PortPlan::Wait,
        PortState::Opening | PortState::Closed => PortPlan::Motors,
    }
}

/// Whether the port goes, `since` its last cue or, with none played, since it was opened. The
/// next cue then opens a new one.
pub(super) fn port_over(state: PortState, since: Duration) -> bool {
    match state {
        PortState::Opening => false,
        PortState::Open => since >= PORT_IDLE,
        PortState::Closed => since >= PORT_RETRY,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::menu_nav::{MenuPulse, MENU_REPEAT_INTERVAL};
    use crate::switch_rumble::NEUTRAL;
    use GamepadPref as P;

    const XBOX: CuePad = CuePad {
        pref: P::Xbox360,
        usb: (0x045E, 0x028E),
        steam_virtual: false,
        deck: false,
        coils: false,
        halves: false,
    };

    fn of(pref: GamepadPref) -> CuePad {
        CuePad { pref, ..XBOX }
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// Every write of `cue` on `pad` with the ms it falls due, asked once a ms.
    fn played(cue: MenuPulse, pad: &CuePad) -> Vec<(u64, CueWrite)> {
        let t0 = Instant::now();
        let mut writes = CueWrites::new(Feel::pad(cue), actuator(pad), pad, t0);
        let out = (0..500).filter_map(|t| Some((t, writes.due(t0 + ms(t))?)));
        let out = out.collect();
        assert!(writes.done());
        out
    }

    #[test]
    fn each_pad_has_its_actuator() {
        let steam_pad = CuePad {
            steam_virtual: true,
            ..of(P::SteamDeck)
        };
        let steam_sc2 = CuePad {
            steam_virtual: true,
            ..of(P::SteamController2)
        };
        let ds = CuePad {
            coils: true,
            ..of(P::DualSense)
        };
        let joycon = CuePad {
            usb: (0x057E, 0x2007),
            ..XBOX
        };
        let pair = CuePad {
            halves: true,
            ..of(P::JoyConPair)
        };
        let rows = [
            (ds, Actuator::Coils),
            // The player turned the coils off.
            (of(P::DualSense), Actuator::Motors),
            (of(P::SwitchPro), Actuator::Bands),
            (joycon, Actuator::Bands),
            // Its halves are not open, then they are.
            (of(P::JoyConPair), Actuator::Motors),
            (pair, Actuator::Bands),
            (of(P::Switch2Pro), Actuator::Motors),
            (of(P::SteamController), Actuator::Pulses),
            (of(P::SteamController2), Actuator::Pulses),
            (of(P::SteamController2Puck), Actuator::Pulses),
            (
                CuePad {
                    deck: true,
                    ..steam_pad
                },
                Actuator::Pulses,
            ),
            // Steam's pad for another controller, and a raw Deck with Steam not running.
            (steam_pad, Actuator::Motors),
            (steam_sc2, Actuator::Motors),
            (of(P::SteamDeck), Actuator::Motors),
            (XBOX, Actuator::Motors),
            (of(P::DualShock4), Actuator::Motors),
        ];
        for (pad, want) in rows {
            assert_eq!(actuator(&pad), want, "{pad:?}");
        }
    }

    /// Every beat reaches the motors at its time, no shorter than the pad's floor, and a held
    /// direction's step ends before the next.
    #[test]
    fn motors_play_every_step() {
        for (pref, floor) in [
            (P::Xbox360, SPUN_FLOOR_MS),
            (P::DualSense, LINEAR_FLOOR_MS),
            (P::JoyConPair, SWITCH_FLOOR_MS),
        ] {
            let pad = of(pref);
            for cue in MenuPulse::ALL {
                let writes = played(cue, &pad);
                let beats = haptics::beats(&Feel::pad(cue));
                let at: Vec<u64> = writes.iter().map(|w| w.0).collect();
                let want: Vec<u64> = beats.iter().map(|b| u64::from(b.at_ms)).collect();
                assert_eq!(at, want, "{cue:?} on {pref:?}");
                for (_, w) in writes {
                    let CueWrite::Motors { low, high, ms } = w else {
                        panic!("{w:?}");
                    };
                    assert!(ms >= floor && low.max(high) > 0, "{cue:?} on {pref:?}");
                    assert!(pref != P::JoyConPair || low == high, "{cue:?}");
                }
            }
            let CueWrite::Motors { ms, .. } = played(MenuPulse::Move, &pad)[0].1 else {
                panic!();
            };
            assert!(u128::from(ms) < MENU_REPEAT_INTERVAL.as_millis());
        }
    }

    /// A Switch pad rests between steps and at the end; steps that touch run on.
    #[test]
    fn bands_end_at_rest() {
        let pro = of(P::SwitchPro);
        for cue in MenuPulse::ALL {
            let writes = played(cue, &pro);
            assert_ne!(writes[0], (0, CueWrite::Switch(NEUTRAL)), "{cue:?}");
            let last = writes.last().map(|w| w.1.clone());
            assert_eq!(last, Some(CueWrite::Switch(NEUTRAL)), "{cue:?}");
        }
        let rest = |(t, w): &(u64, CueWrite)| (*w == CueWrite::Switch(NEUTRAL)).then_some(*t);
        let hold = played(MenuPulse::Hold, &pro);
        assert_eq!(hold.iter().filter_map(rest).collect::<Vec<_>>(), [120, 155]);
    }

    /// A Joy-Con alone plays a step to either side in full.
    #[test]
    fn a_lone_joycon_ignores_the_pan() {
        let joycon = CuePad {
            usb: (0x057E, 0x2006),
            ..XBOX
        };
        let right = Feel {
            pan: 1.0,
            ..Feel::pad(MenuPulse::Move)
        };
        let first = |feel, pad| bands(&feel, pad)[0].clone();
        assert_eq!(
            first(right, &joycon),
            first(Feel::pad(MenuPulse::Move), &joycon)
        );
        let pro = of(P::SwitchPro);
        assert_ne!(first(right, &pro), first(Feel::pad(MenuPulse::Move), &pro));
    }

    /// The left trackpad is side 1 in the report, the right one side 0.
    #[test]
    fn pulses_name_the_side_as_the_kernel_does() {
        for (pan, side) in [(-1.0, 1), (1.0, 0), (0.0, 2)] {
            let feel = Feel {
                pan,
                ..Feel::pad(MenuPulse::Move)
            };
            let CueWrite::Pulse(report) = pulses(&feel, &of(P::SteamController))[0].1 else {
                panic!("not a pulse");
            };
            assert_eq!(report[..4], [0, 0x8F, 8, side], "{pan}");
        }
    }

    /// Every beat of a cue starts a train on a Steam Controller 2, on a cable and on its Puck,
    /// and a panned one starts it under one thumb.
    #[test]
    fn a_steam_controller_2_pulses_in_output_reports() {
        for pref in [P::SteamController2, P::SteamController2Puck] {
            for cue in MenuPulse::ALL {
                let writes = played(cue, &of(pref));
                assert_eq!(
                    writes.len(),
                    haptics::beats(&Feel::pad(cue)).len(),
                    "{cue:?}"
                );
                for (_, w) in writes {
                    assert!(matches!(w, CueWrite::PulseOut([0x81, 3, ..])), "{w:?}");
                }
            }
            for (pan, side) in [(-1.0, 1), (1.0, 2)] {
                let feel = Feel {
                    pan,
                    ..Feel::pad(MenuPulse::Move)
                };
                let first = &pulses(&feel, &of(pref))[0].1;
                assert!(matches!(first, CueWrite::PulseOut([0x81, s, ..]) if *s == side));
            }
        }
    }

    /// The pan decides what each half of a pair plays, and a cue in both hands plays the same
    /// in each.
    #[test]
    fn a_pair_plays_the_pan_in_its_halves() {
        let pair = CuePad {
            halves: true,
            ..of(P::JoyConPair)
        };
        let levels = |pan| {
            let feel = Feel {
                pan,
                ..Feel::pad(MenuPulse::Move)
            };
            let CueWrite::Switch(report) = bands(&feel, &pair)[0].1 else {
                panic!("not a rumble report");
            };
            switch_rumble::halves(&report, 0).map(|half| {
                let half = half.first_chunk().expect("a report");
                switch_rumble::bands(half)[0].amp_high
            })
        };
        let [left, right] = levels(0.0);
        assert!(left > 0.0 && left == right);
        let [far, near] = levels(1.0);
        assert!(near == right && far < near * 0.5, "{far} {near}");
        assert_eq!(levels(-1.0), [near, far]);
    }

    /// The halves are known only while nothing else could be one of them.
    #[test]
    fn a_pair_is_told_only_when_it_is_alone() {
        let found = |nodes: &[(u16, &str)]| {
            joined_halves(
                nodes
                    .iter()
                    .map(|(product, path)| (*product, path.to_string())),
            )
        };
        let (left, right) = ((0x2006, "l"), (0x2007, "r"));
        let both = Some(["l".to_string(), "r".to_string()]);
        assert_eq!(found(&[right, left]), both, "in any order");
        assert_eq!(found(&[left, left, right]), both, "listed once a usage");
        assert_eq!(found(&[left, (0x2009, "pro"), right]), both);
        assert_eq!(found(&[left]), None);
        for other in [
            (0x2006, "l2"),
            (0x2007, "r2"),
            (0x200E, "grip"),
            (0x2066, "r of a Switch 2"),
        ] {
            assert_eq!(found(&[left, right, other]), None, "{other:?}");
        }
        let sdl = Some("nintendo_joycons_combined");
        assert!(joined_by_sdl((0x057E, 0x2008), sdl));
        assert!(!joined_by_sdl((0x057E, 0x2008), Some("/dev/input/event7")));
        assert!(!joined_by_sdl((0x057E, 0x2068), sdl), "a pair of Joy-Con 2");
    }

    /// A worker that comes late writes the newest step only.
    #[test]
    fn a_late_worker_skips_to_the_newest_write() {
        let t0 = Instant::now();
        let mut writes = CueWrites::new(Feel::pad(MenuPulse::Hold), Actuator::Motors, &XBOX, t0);
        let all = motors(&Feel::pad(MenuPulse::Hold), &XBOX);
        assert_eq!(writes.due(t0 + ms(90)).as_ref(), Some(&all[2].1));
        assert_eq!(writes.due(t0 + ms(90)), None);
        assert_eq!(writes.due(t0 + ms(130)).as_ref(), Some(&all[3].1));
        assert!(writes.done());
        let mut again = writes.on_motors(&XBOX);
        assert_eq!(
            again.due(t0).as_ref(),
            Some(&all[0].1),
            "the whole cue again"
        );
    }

    #[test]
    fn a_port_that_is_not_open_leaves_the_cue_to_the_motors() {
        use PortPlan::*;
        use PortState::*;
        let rows = [
            ((Open, false, 0), Play),
            ((Open, true, 0), Play),
            ((Opening, false, 0), Motors),
            ((Opening, true, 0), Wait),
            ((Opening, true, 15), Motors),
            ((Closed, false, 0), Motors),
            ((Closed, true, 0), Motors),
        ];
        for ((state, bluetooth, waited), want) in rows {
            let plan = port_plan(state, bluetooth, ms(waited));
            assert_eq!(plan, want, "{state:?} {bluetooth} {waited}");
        }
        assert!(!port_over(Opening, PORT_RETRY));
        assert!(!port_over(Open, PORT_IDLE - ms(1)) && port_over(Open, PORT_IDLE));
        assert!(!port_over(Closed, PORT_IDLE) && port_over(Closed, PORT_RETRY));
    }
}
