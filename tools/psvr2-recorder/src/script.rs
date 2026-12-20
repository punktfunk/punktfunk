//! What the Mac asks the wearer to do, step by step, and when each step ends.

use pf_psvr2::Side;

/// Which hands the cameras should see during a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Up {
    Nothing,
    Left,
    Both,
}

impl Up {
    pub fn name(self) -> &'static str {
        match self {
            Up::Nothing => "none",
            Up::Left => "left",
            Up::Both => "left,right",
        }
    }

    fn needs(self, side: Side) -> bool {
        match self {
            Up::Nothing => false,
            Up::Left => side == Side::Left,
            Up::Both => true,
        }
    }
}

/// What a step waits for before its seconds count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    /// For the end of the sentence alone.
    Spoken,
    /// The headset's wearing sensor says it is on a head.
    Worn,
    /// Both controllers are off.
    Off,
    /// This controller sends reports.
    On(Side),
    /// PS was pressed on either controller.
    Ps,
    /// Both controllers flash where the cameras see it.
    Lit,
}

impl Wait {
    /// A controller switched off or on: the step tells the wearer each one it sees.
    fn cold_start(self) -> bool {
        matches!(self, Wait::Off | Wait::On(_))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    /// The number in the recording: the part of the script, then the step in it.
    pub part: u8,
    pub number: u8,
    pub say: &'static str,
    pub up: Up,
    pub wait: Wait,
    pub seconds: f32,
}

const S: u64 = 1_000_000_000;
/// While a step waits, what it waits for is said again this often.
pub const REMIND_NS: u64 = 20 * S;
/// A controller that a step needs and that stays off this long ends the recording.
pub const LOST_NS: u64 = 90 * S;
/// A lost controller is named only once it stayed off this long: a power-off or a sleep lasts, a
/// radio gap ends sooner.
const LOST_SAID_NS: u64 = 2 * S;
/// The rehearsal's press, and what a press step says again.
const PRESS_ONE: &str = "Press PS on one controller.";

/// How long a step waits after its sentence before the recording ends. A press ends work with
/// both hands. The light gets one reminder.
fn patience_ns(wait: Wait) -> u64 {
    match wait {
        Wait::Lit => 2 * REMIND_NS,
        Wait::Ps => 300 * S,
        _ => 90 * S,
    }
}

/// What the Mac says again while a step waits, and the sentence that ends the recording when it
/// waited in vain. `None` for a step that waits for nothing.
fn waiting(wait: Wait) -> Option<(&'static str, &'static str)> {
    Some(match wait {
        Wait::Spoken => return None,
        Wait::Worn => (
            "Put the headset on.",
            "The headset is not on, so the recording stops.",
        ),
        Wait::Off => (
            "Hold PS on each controller until the Mac says it is off.",
            "The controllers did not switch off, so the recording stops.",
        ),
        Wait::On(Side::Left) => (
            "Press PS on the left controller.",
            "The left controller did not come on, so the recording stops.",
        ),
        Wait::On(Side::Right) => (
            "Press PS on the right controller.",
            "The right controller did not come on, so the recording stops.",
        ),
        Wait::Ps => (PRESS_ONE, "No PS press came, so the recording stops."),
        Wait::Lit => (
            "Hold both controllers up in front of you.",
            "The cameras did not see the lights, so the recording stops.",
        ),
    })
}

/// A controller switched off or on during a cold start.
pub fn turned(side: Side, on: bool) -> &'static str {
    match (side, on) {
        (Side::Left, false) => "Left is off.",
        (Side::Right, false) => "Right is off.",
        (Side::Left, true) => "Left is on.",
        (Side::Right, true) => "Right is on.",
    }
}

/// A controller that a step needs is off: what the Mac says, and how the recording ends when it
/// stays off.
pub fn lost(side: Side) -> (&'static str, &'static str) {
    match side {
        Side::Left => (
            "The left controller is off. Press PS on it.",
            "The left controller did not come back, so the recording stops.",
        ),
        Side::Right => (
            "The right controller is off. Press PS on it.",
            "The right controller did not come back, so the recording stops.",
        ),
    }
}

/// Said once cameras and lights are off after the last step.
pub const DONE: &str = "That was the last step. You can take the headset off.";
/// Said once cameras and lights are off after an error ended the recording.
pub const FAILED: &str =
    "Something went wrong, so the recording stopped. You can take the headset off.";
/// Said in place of a switch-off step's sentence when both controllers are off already: holding
/// PS would switch them on.
const ALREADY_OFF: &str = "Both controllers are off already.";

/// The part of the script whose first twenty seconds keep their pictures: hands up and still,
/// then the first raises.
pub const PICTURES_FROM_PART: u8 = 2;

/// The whole sitting, about eight minutes with the sentences.
pub fn sitting() -> Vec<Step> {
    let mut steps: Vec<Step> = Vec::new();
    let mut add = |part: u8, up: Up, wait: Wait, seconds: f32, say: &'static str| {
        let number = steps.iter().filter(|s| s.part == part).count() as u8 + 1;
        steps.push(Step {
            part,
            number,
            say,
            up,
            wait,
            seconds,
        });
    };
    let cold_start = |part: u8, add: &mut dyn FnMut(u8, Up, Wait, f32, &'static str)| {
        add(
            part,
            Up::Nothing,
            Wait::Off,
            1.0,
            "Switch both controllers off. Hold PS on each until the Mac says it is off.",
        );
        add(
            part,
            Up::Left,
            Wait::On(Side::Left),
            5.0,
            "Press PS on the left controller. Hold it up in front of you.",
        );
        add(
            part,
            Up::Both,
            Wait::On(Side::Right),
            5.0,
            "Press PS on the right controller. Hold it up too.",
        );
    };
    add(0, Up::Nothing, Wait::Worn, 1.0, "Put the headset on.");
    cold_start(1, &mut add);
    add(
        2,
        Up::Both,
        Wait::Lit,
        10.0,
        "Keep both up. Hold them still.",
    );
    for _ in 0..10 {
        add(3, Up::Nothing, Wait::Spoken, 2.4, "Behind your back.");
        add(3, Up::Both, Wait::Spoken, 2.4, "Up.");
    }
    add(
        4,
        Up::Both,
        Wait::Spoken,
        10.0,
        "Slowly now. Move both hands overhead.",
    );
    add(4, Up::Both, Wait::Spoken, 10.0, "Far out to the sides.");
    add(
        4,
        Up::Both,
        Wait::Spoken,
        10.0,
        "And slowly in a big circle.",
    );
    add(4, Up::Both, Wait::Spoken, 10.0, "Down at your hips.");
    add(
        4,
        Up::Both,
        Wait::Spoken,
        20.0,
        "Now one hand at a time. Move it slowly out to the side, behind you, and back to the front.",
    );
    add(
        5,
        Up::Both,
        Wait::Spoken,
        40.0,
        "Fast now, as in Beat Saber.",
    );
    add(
        5,
        Up::Both,
        Wait::Spoken,
        10.0,
        "Swing both hands fast. Stop dead. Again and again.",
    );
    add(
        6,
        Up::Both,
        Wait::Spoken,
        20.0,
        "Cross your hands. Cover one controller with the other.",
    );
    cold_start(7, &mut add);
    cold_start(7, &mut add);
    // With the headset on its wearer sees nothing, so nobody leans over the table: the headset goes
    // around the controllers in the hands, and is never still.
    add(
        8,
        Up::Nothing,
        Wait::Ps,
        2.0,
        "Take the headset off. Put both controllers on the table, a forearm apart. Then press PS on one.",
    );
    add(
        8,
        Up::Both,
        Wait::Spoken,
        20.0,
        "Hold the headset by its band. Do not cover its front. Move it slowly around the controllers, its front always pointing at them.",
    );
    add(
        8,
        Up::Both,
        Wait::Spoken,
        20.0,
        "Now come close, two hand widths. Turn it slowly left, right, up and down, far enough to point away from them.",
    );
    add(
        9,
        Up::Nothing,
        Wait::Ps,
        2.0,
        "Pick up both controllers. Put the headset on again. Press the controllers firmly together, ring against ring. Then press PS on one.",
    );
    add(
        9,
        Up::Both,
        Wait::Spoken,
        20.0,
        "Keep them pressed together. Move them as one piece, slowly.",
    );
    add(
        9,
        Up::Both,
        Wait::Spoken,
        20.0,
        "Now fast. Keep them together.",
    );
    steps
}

/// Every device action of the sitting once, in about ninety seconds: the headset on, a cold
/// start, the lights found, a press.
pub fn rehearsal() -> Vec<Step> {
    let mut steps: Vec<Step> = sitting()
        .into_iter()
        .filter(|s| s.part <= PICTURES_FROM_PART)
        .collect();
    steps.push(Step {
        part: PICTURES_FROM_PART + 1,
        number: 1,
        say: PRESS_ONE,
        up: Up::Nothing,
        wait: Wait::Ps,
        seconds: 2.0,
    });
    steps
}

/// Every sentence a sitting or a rehearsal can say, each once: the steps', then those the
/// recorder adds.
pub fn sentences() -> Vec<&'static str> {
    let steps: Vec<Step> = sitting().into_iter().chain(rehearsal()).collect();
    let mut all: Vec<&'static str> = steps.iter().map(|s| s.say).collect();
    for step in &steps {
        if let Some((again, end)) = waiting(step.wait) {
            all.extend([again, end]);
        }
    }
    for side in [Side::Left, Side::Right] {
        let (off, end) = lost(side);
        all.extend([turned(side, false), turned(side, true), off, end]);
    }
    all.extend([ALREADY_OFF, DONE, FAILED]);
    let mut seen = std::collections::HashSet::new();
    all.retain(|s| seen.insert(*s));
    all
}

/// What the recorder knows at a moment.
#[derive(Debug, Clone, Copy, Default)]
pub struct Seen {
    /// Something is being said, or waits to be.
    pub speaking: bool,
    /// Which controllers send reports, left then right.
    pub on: [bool; 2],
    /// PS was pressed since the step began.
    pub ps: bool,
    pub lit: bool,
    pub worn: bool,
}

impl Seen {
    fn came(&self, wait: Wait) -> bool {
        match wait {
            Wait::Spoken => true,
            Wait::Worn => self.worn,
            Wait::Off => self.on == [false; 2],
            Wait::On(side) => self.on[side as usize],
            Wait::Ps => self.ps,
            Wait::Lit => self.lit,
        }
    }
}

/// What changed at one moment of the script.
#[derive(Debug, Clone, PartialEq)]
pub enum Moment {
    Begins(Step),
    /// The sentence is over and what the step waited for is there.
    Ready,
    /// Say this: the step still waits.
    Remind(&'static str),
    /// A controller went off or came on during a cold start: on or off during a switch-off, the
    /// one asked for coming on otherwise.
    Turned(Side, bool),
    /// A controller that the step needs is off. Its seconds stop until it comes back.
    Lost(Side),
    /// The lost controller reports again. True when the Mac had named it lost.
    Back(Side, bool),
    /// What the step waited for never came. The recording ends with this sentence.
    Ends(&'static str),
    Over,
}

/// The step under way, with its clocks. Only time outside a lost controller counts.
struct Doing {
    step: Step,
    /// Since the end of its sentence, while it waits.
    waited_ns: Option<u64>,
    /// Since the end of its sentence or the last reminder.
    quiet_ns: u64,
    /// Since what it waited for came.
    counted_ns: Option<u64>,
    lost: Option<Lost>,
}

/// A controller that the step under way needs, and that is off.
struct Lost {
    side: Side,
    for_ns: u64,
    /// The Mac named it.
    told: bool,
}

/// Goes through the steps.
pub struct Player {
    steps: std::vec::IntoIter<Step>,
    now: Option<Doing>,
    last_ns: Option<u64>,
    /// Which controllers were on when last told.
    was_on: Option<[bool; 2]>,
}

impl Player {
    pub fn new(steps: Vec<Step>) -> Player {
        Player {
            steps: steps.into_iter(),
            now: None,
            last_ns: None,
            was_on: None,
        }
    }

    /// Call often.
    pub fn at(&mut self, ns: u64, seen: Seen) -> Option<Moment> {
        let dt = ns.saturating_sub(self.last_ns.replace(ns).unwrap_or(ns));
        if let Some(Doing {
            counted_ns: Some(counted),
            lost: None,
            ..
        }) = &mut self.now
        {
            *counted += dt;
        }
        let d = match &mut self.now {
            Some(d) if d.counted_ns.is_none_or(|c| c < seconds_ns(&d.step)) => d,
            _ => {
                let Some(mut step) = self.steps.next() else {
                    self.now = None;
                    return Some(Moment::Over);
                };
                if step.wait == Wait::Off && seen.on == [false; 2] {
                    step.say = ALREADY_OFF;
                }
                self.now = Some(Doing {
                    step: step.clone(),
                    waited_ns: None,
                    quiet_ns: 0,
                    counted_ns: None,
                    lost: None,
                });
                return Some(Moment::Begins(step));
            }
        };
        let wait = d.step.wait;
        let was = self.was_on.get_or_insert(seen.on);
        let turned = [Side::Left, Side::Right]
            .into_iter()
            .find(|&s| was[s as usize] != seen.on[s as usize]);
        if let Some(side) = turned {
            was[side as usize] = seen.on[side as usize];
            let on = seen.on[side as usize];
            if wait == Wait::Off || (wait == Wait::On(side) && on) {
                return Some(Moment::Turned(side, on));
            }
        }
        if !wait.cold_start() {
            if let Some(l) = &mut d.lost {
                if seen.on[l.side as usize] {
                    let back = Moment::Back(l.side, l.told);
                    (d.lost, d.quiet_ns) = (None, 0);
                    return Some(back);
                }
                l.for_ns += dt;
                d.quiet_ns += dt;
                let (again, end) = lost(l.side);
                if seen.speaking {
                    return None;
                }
                if l.for_ns >= LOST_NS {
                    return Some(Moment::Ends(end));
                }
                let due = match l.told {
                    true => d.quiet_ns >= REMIND_NS,
                    false => l.for_ns >= LOST_SAID_NS,
                };
                if !due {
                    return None;
                }
                (d.quiet_ns, l.told) = (0, true);
                return Some(Moment::Remind(again));
            }
            let off = [Side::Left, Side::Right]
                .into_iter()
                .find(|&s| d.step.up.needs(s) && !seen.on[s as usize]);
            if let Some(side) = off {
                d.lost = Some(Lost {
                    side,
                    for_ns: 0,
                    told: false,
                });
                return Some(Moment::Lost(side));
            }
        }
        if d.counted_ns.is_some() {
            return None;
        }
        if let Some(waited) = &mut d.waited_ns {
            *waited += dt;
            d.quiet_ns += dt;
        }
        if seen.speaking {
            return None;
        }
        let waited = *d.waited_ns.get_or_insert(0);
        if seen.came(wait) {
            d.counted_ns = Some(0);
            return Some(Moment::Ready);
        }
        let (again, end) = waiting(wait)?;
        if waited >= patience_ns(wait) {
            return Some(Moment::Ends(end));
        }
        if d.quiet_ns >= REMIND_NS {
            d.quiet_ns = 0;
            return Some(Moment::Remind(again));
        }
        None
    }
}

fn seconds_ns(step: &Step) -> u64 {
    (f64::from(step.seconds) * 1e9) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sitting_has_three_cold_starts_and_twenty_raises() {
        let steps = sitting();
        let starts = |side| steps.iter().filter(|s| s.wait == Wait::On(side)).count();
        assert_eq!((starts(Side::Left), starts(Side::Right)), (3, 3));
        // Ten raises of both hands.
        let raises = steps
            .windows(2)
            .filter(|w| w[0].part == 3 && w[1].part == 3);
        let raises = raises.filter(|w| w[0].up == Up::Nothing && w[1].up == Up::Both);
        assert_eq!(raises.count(), 10);
        let seconds: f32 = steps.iter().map(|s| s.seconds).sum();
        assert!((290.0..320.0).contains(&seconds), "{seconds}");
        let presses = steps.iter().filter(|s| s.wait == Wait::Ps);
        assert_eq!(presses.map(|s| s.part).collect::<Vec<_>>(), [8, 9]);
        assert_eq!((steps[0].part, steps[0].wait), (0, Wait::Worn));
    }

    #[test]
    fn the_rehearsal_does_each_device_action_once() {
        let waits: Vec<_> = rehearsal().iter().map(|s| s.wait).collect();
        let (left, right) = (Wait::On(Side::Left), Wait::On(Side::Right));
        assert_eq!(
            waits,
            [Wait::Worn, Wait::Off, left, right, Wait::Lit, Wait::Ps]
        );
        assert!(rehearsal()[..5].iter().zip(sitting()).all(|(r, s)| *r == s));
    }

    fn step(wait: Wait, up: Up, seconds: f32) -> Step {
        Step {
            part: 1,
            number: 1,
            say: "",
            up,
            wait,
            seconds,
        }
    }

    /// Calls the player every 10 ms from `from` to `to` seconds, and keeps what it says.
    fn run(p: &mut Player, from: f64, to: f64, seen: Seen) -> Vec<(f64, Moment)> {
        let mut out = Vec::new();
        let mut ms = (from * 1000.0) as u64;
        while ms < (to * 1000.0) as u64 {
            if let Some(m) = p.at(ms * 1_000_000, seen) {
                let over = matches!(m, Moment::Over | Moment::Ends(_));
                out.push((ms as f64 / 1000.0, m));
                if over {
                    break;
                }
            }
            ms += 10;
        }
        out
    }

    const ON: Seen = Seen {
        speaking: false,
        on: [true; 2],
        ps: false,
        lit: false,
        worn: false,
    };

    #[test]
    fn a_steps_seconds_count_from_the_end_of_its_sentence() {
        let mut p = Player::new(vec![step(Wait::Spoken, Up::Both, 2.0)]);
        assert!(matches!(p.at(S, ON), Some(Moment::Begins(_))));
        let talking = Seen {
            speaking: true,
            ..ON
        };
        assert_eq!(run(&mut p, 1.01, 5.0, talking), []);
        assert_eq!(
            run(&mut p, 5.0, 8.0, ON),
            [(5.0, Moment::Ready), (7.0, Moment::Over)]
        );
    }

    /// A wait is said again every twenty seconds, never while something is said, and ends the
    /// recording at its patience.
    #[test]
    fn a_wait_is_said_again_then_ends_the_recording() {
        let mut p = Player::new(vec![step(Wait::On(Side::Left), Up::Left, 1.0)]);
        let off = Seen {
            on: [false; 2],
            ..ON
        };
        let said = run(&mut p, 0.0, 100.0, off);
        let again = "Press PS on the left controller.";
        let end = "The left controller did not come on, so the recording stops.";
        let times: Vec<f64> = said.iter().map(|(t, _)| *t).collect();
        assert_eq!(times, [0.0, 20.01, 40.01, 60.01, 80.01, 90.01], "{said:?}");
        assert!(said[1..5].iter().all(|(_, m)| *m == Moment::Remind(again)));
        assert_eq!(said[5].1, Moment::Ends(end));

        let mut p = Player::new(vec![step(Wait::Lit, Up::Both, 1.0)]);
        let said = run(&mut p, 0.0, 50.0, ON);
        let hint = Moment::Remind("Hold both controllers up in front of you.");
        let end = Moment::Ends("The cameras did not see the lights, so the recording stops.");
        assert_eq!(said[1..], [(20.01, hint), (40.01, end)], "{said:?}");
    }

    /// A reminder that falls while something is said waits for its end.
    #[test]
    fn a_reminder_waits_for_the_voice() {
        let mut p = Player::new(vec![step(Wait::Ps, Up::Nothing, 1.0)]);
        run(&mut p, 0.0, 19.0, ON);
        let talking = Seen {
            speaking: true,
            ..ON
        };
        assert_eq!(run(&mut p, 19.0, 23.0, talking), []);
        let said = run(&mut p, 23.0, 24.0, ON);
        assert_eq!(
            said,
            [(23.0, Moment::Remind("Press PS on one controller."))]
        );
    }

    /// A switch-off tells of each controller that goes off or comes back on. A cold start that
    /// asks for one controller tells of that one coming.
    #[test]
    fn a_cold_start_tells_each_controller_that_turns() {
        let mut p = Player::new(vec![
            step(Wait::Off, Up::Nothing, 1.0),
            step(Wait::On(Side::Left), Up::Left, 1.0),
        ]);
        let mut said = run(&mut p, 0.0, 1.0, ON);
        // The left one goes, comes back after a gap, and goes again; then the right one goes.
        for (from, on) in [(1.0, [false, true]), (1.5, [true; 2]), (2.0, [false, true])] {
            said.extend(run(&mut p, from, from + 0.5, Seen { on, ..ON }));
        }
        let off = Seen {
            on: [false; 2],
            ..ON
        };
        said.extend(run(&mut p, 2.5, 4.0, off));
        // The right one comes, then the left.
        said.extend(run(
            &mut p,
            4.0,
            5.0,
            Seen {
                on: [false, true],
                ..ON
            },
        ));
        said.extend(run(&mut p, 5.0, 6.0, ON));
        let moments: Vec<_> = said.into_iter().map(|(_, m)| m).collect();
        assert!(matches!(moments[0], Moment::Begins(_)));
        let turned = |side, on| Moment::Turned(side, on);
        assert_eq!(
            moments[1..6],
            [
                turned(Side::Left, false),
                turned(Side::Left, true),
                turned(Side::Left, false),
                turned(Side::Right, false),
                Moment::Ready
            ]
        );
        assert!(matches!(moments[6], Moment::Begins(_)));
        assert_eq!(moments[7..], [turned(Side::Left, true), Moment::Ready]);
    }

    /// Holding PS on a controller that is off switches it on: with both off, the switch-off says
    /// so instead.
    #[test]
    fn a_switch_off_with_both_off_says_so() {
        let mut p = Player::new(vec![step(Wait::Off, Up::Nothing, 1.0)]);
        let off = Seen {
            on: [false; 2],
            ..ON
        };
        let said = run(&mut p, 0.0, 2.0, off);
        let Moment::Begins(begun) = &said[0].1 else {
            panic!("{said:?}")
        };
        assert_eq!(begun.say, ALREADY_OFF);
        assert_eq!(said[1..], [(0.01, Moment::Ready), (1.01, Moment::Over)]);
    }

    /// A controller that a step needs stops the step's seconds while it is off. The Mac names it
    /// after two seconds, and ends the recording when it stays off.
    #[test]
    fn a_lost_controller_stops_the_steps_clock() {
        let mut p = Player::new(vec![step(Wait::Spoken, Up::Both, 10.0)]);
        let mut said = run(&mut p, 0.0, 5.0, ON);
        let lost = Seen {
            on: [true, false],
            ..ON
        };
        said.extend(run(&mut p, 5.0, 30.0, lost));
        said.extend(run(&mut p, 30.0, 40.0, ON));
        let again = Moment::Remind("The right controller is off. Press PS on it.");
        assert_eq!(
            said[1..],
            [
                (0.01, Moment::Ready),
                (5.0, Moment::Lost(Side::Right)),
                (7.0, again.clone()),
                (27.0, again),
                (30.0, Moment::Back(Side::Right, true)),
                (35.01, Moment::Over),
            ],
        );

        let mut p = Player::new(vec![step(Wait::Spoken, Up::Left, 10.0)]);
        let left_off = Seen {
            on: [false, true],
            ..ON
        };
        let said = run(&mut p, 0.0, 100.0, left_off);
        let end = "The left controller did not come back, so the recording stops.";
        assert_eq!(said.last(), Some(&(90.01, Moment::Ends(end))));
    }

    /// A radio gap shorter than two seconds stops the clock and says nothing.
    #[test]
    fn a_short_gap_says_nothing() {
        let mut p = Player::new(vec![step(Wait::Spoken, Up::Both, 10.0)]);
        let mut said = run(&mut p, 0.0, 5.0, ON);
        said.extend(run(
            &mut p,
            5.0,
            6.5,
            Seen {
                on: [false, true],
                ..ON
            },
        ));
        said.extend(run(&mut p, 6.5, 20.0, ON));
        let moments: Vec<_> = said[1..].iter().map(|(_, m)| m.clone()).collect();
        let left = Side::Left;
        assert_eq!(
            moments,
            [
                Moment::Ready,
                Moment::Lost(left),
                Moment::Back(left, false),
                Moment::Over
            ]
        );
        assert_eq!(said.last().unwrap().0, 11.51);
    }

    /// A wait's patience stops too while a controller the step needs is off.
    #[test]
    fn a_waits_patience_pauses_while_a_controller_is_lost() {
        let mut p = Player::new(vec![step(Wait::Lit, Up::Both, 1.0)]);
        let mut said = run(&mut p, 0.0, 5.0, ON);
        said.extend(run(
            &mut p,
            5.0,
            35.0,
            Seen {
                on: [true, false],
                ..ON
            },
        ));
        said.extend(run(&mut p, 35.0, 100.0, ON));
        let end = "The cameras did not see the lights, so the recording stops.";
        assert_eq!(said.last(), Some(&(70.02, Moment::Ends(end))), "{said:?}");
    }
}
