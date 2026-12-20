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
}

/// What a step waits for before its seconds count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    /// For the end of the sentence alone.
    Spoken,
    /// Both controllers are off.
    Off,
    /// This controller sends reports.
    On(Side),
    /// PS was pressed on either controller.
    Ps,
    /// Both controllers flash where the cameras see it.
    Lit,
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

/// No step waits longer than this for its controller, its press or the light.
fn patience_s(wait: Wait) -> f32 {
    if wait == Wait::Lit {
        20.0
    } else {
        90.0
    }
}

/// The part of the script whose first twenty seconds keep their pictures: hands up and still,
/// then the first raises.
pub const PICTURES_FROM_PART: u8 = 2;

/// The whole sitting, about six minutes with the sentences.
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
            "Switch both controllers off. Hold the PS button of each one until its light goes out.",
        );
        add(
            part,
            Up::Left,
            Wait::On(Side::Left),
            5.0,
            "Press PS on the left controller, and hold it up in front of you.",
        );
        add(
            part,
            Up::Both,
            Wait::On(Side::Right),
            5.0,
            "Press PS on the right controller, and hold it up too.",
        );
    };
    cold_start(1, &mut add);
    add(
        2,
        Up::Both,
        Wait::Lit,
        10.0,
        "Keep both up, and hold them still.",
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
    add(4, Up::Both, Wait::Spoken, 10.0, "Down at your hips.");
    add(
        5,
        Up::Both,
        Wait::Spoken,
        40.0,
        "Fast now, as in Beat Saber.",
    );
    add(
        6,
        Up::Both,
        Wait::Spoken,
        20.0,
        "Cross your hands, and cover one controller with the other.",
    );
    cold_start(7, &mut add);
    cold_start(7, &mut add);
    add(
        8,
        Up::Both,
        Wait::Spoken,
        4.0,
        "Put both controllers on the table.",
    );
    add(
        8,
        Up::Both,
        Wait::Spoken,
        26.0,
        "Look at them from all sides.",
    );
    add(
        9,
        Up::Nothing,
        Wait::Ps,
        2.0,
        "Tape both controllers to a board or a book. Press PS when they hold.",
    );
    add(9, Up::Both, Wait::Spoken, 20.0, "Wave the board slowly.");
    add(9, Up::Both, Wait::Spoken, 20.0, "Now fast.");
    steps
}

/// What changed at one moment of the script.
#[derive(Debug, Clone, PartialEq)]
pub enum Moment {
    Begins(Step),
    /// The sentence is over and what the step waited for is there, or it never came.
    Ready {
        came: bool,
    },
    Over,
}

/// Goes through the steps.
pub struct Player {
    steps: std::vec::IntoIter<Step>,
    now: Option<(Step, u64, Option<u64>)>,
}

impl Player {
    pub fn new(steps: Vec<Step>) -> Player {
        Player {
            steps: steps.into_iter(),
            now: None,
        }
    }

    /// Call often. `speaking`: the sentence is still being said. `came`: whether what a step
    /// waits for is there.
    pub fn at(&mut self, ns: u64, speaking: bool, came: impl Fn(Wait) -> bool) -> Option<Moment> {
        let past_s = |since: u64| ns.saturating_sub(since) as f32 * 1e-9;
        match &mut self.now {
            Some((step, _, Some(ready))) if past_s(*ready) < step.seconds => None,
            Some((step, began, ready @ None)) => {
                if speaking {
                    return None;
                }
                let came = came(step.wait);
                let given_up = past_s(*began) >= patience_s(step.wait);
                (came || given_up).then(|| {
                    *ready = Some(ns);
                    Moment::Ready { came }
                })
            }
            _ => {
                let Some(step) = self.steps.next() else {
                    self.now = None;
                    return Some(Moment::Over);
                };
                self.now = Some((step.clone(), ns, None));
                Some(Moment::Begins(step))
            }
        }
    }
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
        assert!((240.0..270.0).contains(&seconds), "{seconds}");
    }

    const S: u64 = 1_000_000_000;

    fn step(wait: Wait, seconds: f32) -> Step {
        Step {
            part: 1,
            number: 1,
            say: "",
            up: Up::Both,
            wait,
            seconds,
        }
    }

    #[test]
    fn a_steps_seconds_count_from_the_end_of_its_sentence() {
        let mut p = Player::new(vec![step(Wait::Spoken, 2.0)]);
        let yes = |_| true;
        assert!(matches!(p.at(S, false, yes), Some(Moment::Begins(_))));
        assert_eq!(p.at(4 * S, true, yes), None);
        assert_eq!(p.at(5 * S, false, yes), Some(Moment::Ready { came: true }));
        assert_eq!(p.at(6 * S, false, yes), None);
        assert_eq!(p.at(7 * S, false, yes), Some(Moment::Over));
    }

    #[test]
    fn a_step_waits_for_its_controller_but_not_for_ever() {
        let mut p = Player::new(vec![step(Wait::On(Side::Left), 1.0), step(Wait::Off, 1.0)]);
        let with = |there: Wait| move |w| w == there;
        p.at(0, false, with(Wait::Ps));
        assert_eq!(p.at(30 * S, false, with(Wait::Ps)), None);
        let left = with(Wait::On(Side::Left));
        assert_eq!(
            p.at(31 * S, false, left),
            Some(Moment::Ready { came: true })
        );
        assert!(matches!(p.at(32 * S, false, left), Some(Moment::Begins(_))));
        assert_eq!(p.at(121 * S, false, left), None);
        assert_eq!(
            p.at(122 * S, false, left),
            Some(Moment::Ready { came: false })
        );
    }
}
