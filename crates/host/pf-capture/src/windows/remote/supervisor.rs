//! A remote source's supervisor (immunity plan WP13 wiring): feeds the pure [`Classifier`]
//! from the clocks the source keeps plus the session encoder's own ([`EncoderTelemetry`]),
//! hands its verdicts to the pure [`Coordinator`], and tells the source which actuator to run.
//! The ladder runs on `Thresholds::default()`'s stall floor, and a gap with no activity
//! evidence is idle. [`Supervision::Classify`] runs the classifier alone, for the capture
//! worker's mirror.
//!
//! It runs ON the capture thread. The presentation restart is capture-thread-owned; the encoder
//! reset belongs to the stream loop, which polls for it and reports back. An `Encoder`
//! episode is proven by access units, every other class by new source frames. The host's
//! pipeline rebuild (punktfunk-host's `MAX_CAPTURE_REBUILDS`) is the rung above `Failed`.

use std::time::{Duration, Instant};

use crate::{CaptureEpisode, CaptureHealth};
use pf_frame::health::{
    Activity, ActivityKind, AuDebt, Classifier, EncoderTelemetry, HealthClass, Snapshot,
    StallClass, Thresholds,
};
use pf_frame::recovery::{Action, Budget, Coordinator, Event, Stage, StageOutcome, Summary};

fn stall_name(c: StallClass) -> &'static str {
    match c {
        StallClass::Worker => "worker",
        StallClass::Encoder => "encoder",
        StallClass::Presentation => "presentation",
        StallClass::Driver => "driver",
    }
}

/// `AuHeader::encoder_state` as its lowercase name; an unknown word reads as wedged, never as
/// encoding.
fn encoder_state(w: u32) -> &'static str {
    use pf_driver_proto::encode::au;
    match w {
        au::ENCODER_CLOSED => "closed",
        au::ENCODER_OPEN => "open",
        au::ENCODER_ENCODING => "encoding",
        _ => "wedged",
    }
}

fn stage_name(s: Stage) -> &'static str {
    match s {
        Stage::EncoderReset => "encoder_reset",
        Stage::SwapChainReset => "swap_chain_reset",
        Stage::PresentationReset => "presentation_reset",
        Stage::DriverCycle => "driver_cycle",
    }
}

/// Cursor travel over a frozen image that counts as INPUT evidence — a couple of real mouse
/// movements, comfortably above sub-pixel jitter.
const INPUT_EVIDENCE_PX: u32 = 64;
/// No canary before this much missed source, and at most one per interval.
const CANARY_AFTER: Duration = Duration::from_secs(5);
/// A canary that no source frame answered within this much is strong evidence.
const CANARY_ANSWER: Duration = Duration::from_secs(1);
/// Classification cadence outside an episode (the deadlines are seconds).
const TICK: Duration = Duration::from_millis(250);

/// What the supervisor may do about a gap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Supervision {
    /// Classify over the driver's clocks and walk the recovery ladder: IDD-push.
    Ladder,
    /// Classify only. A source quiet past `idle_after` is idle, never stalled, and no rung
    /// runs: a WGC mirror delivers only what changes.
    Classify { idle_after: Duration },
}

/// What the source sampled this tick.
pub(crate) struct Inputs {
    pub now: Instant,
    /// The last `FrameOrigin::Source` frame.
    pub last_source: Instant,
    pub source_seq: u64,
    /// Age of the driver worker's drain heartbeat; `None` before the encoder is open.
    pub heartbeat_age: Option<Duration>,
    /// Cursor travel since the last source frame.
    pub cursor_gap_px: u32,
    /// A presentation restart is in flight (`recovering_since`).
    pub recreating: bool,
    pub secure_desktop: bool,
    pub topology_held: bool,
    /// The session encoder's clocks; `None` for a submit-driven backend.
    pub encoder: Option<EncoderTelemetry>,
}

/// What the capturer does now.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Nothing,
    /// Present the composition canary (`pf_win_display::compose_probe`).
    Canary,
    Run(Stage),
    /// The episode closed on proof; `outage` spans the last good frame to the proving one.
    Recovered {
        summary: Summary,
        outage: Duration,
    },
    /// The ladder is exhausted; `gap` is the source gap to report in the typed fault.
    Failed {
        gap: Duration,
        summary: Summary,
    },
}

pub(crate) struct Supervisor {
    classifier: Classifier,
    /// `None` under [`Supervision::Classify`].
    coordinator: Option<Coordinator>,
    last_tick: Instant,
    /// The last verdict's source gap, for the typed fault when a stage report ends the ladder.
    last_gap: Duration,
    /// The source gap when the open episode began, and when: together they measure the outage.
    opened: Option<(Duration, Instant)>,
    /// When cursor travel first crossed the evidence bar in this gap.
    input_at: Option<Instant>,
    /// When the last canary was asked for; it rate-limits the next.
    canary_at: Option<Instant>,
    /// That canary reached the screen, so an unanswered one is evidence.
    canary_shown: bool,
    /// The encoder's `published_total` at the last tick: its delta is AU progress.
    published_last: u64,
    /// Since when the encoder owes an access unit; the encoder class convicts on its age.
    debt: AuDebt,
}

impl Supervisor {
    pub(crate) fn new(now: Instant, mode: Supervision) -> Self {
        let (thresholds, coordinator) = match mode {
            Supervision::Ladder => (
                Thresholds::default(),
                Some(Coordinator::new(Budget::default())),
            ),
            // The classifier then names no stall and no late frame, and idles at `idle_after`.
            Supervision::Classify { idle_after } => (
                Thresholds {
                    suspect_missed_intervals: 0,
                    suspect_floor: idle_after,
                    stall_floor: Duration::MAX,
                    arrival_late: Duration::MAX,
                    ..Thresholds::default()
                },
                None,
            ),
        };
        Self {
            classifier: Classifier::new(thresholds, now),
            coordinator,
            last_tick: now,
            last_gap: Duration::ZERO,
            opened: None,
            input_at: None,
            canary_at: None,
            canary_shown: false,
            published_last: 0,
            debt: AuDebt::default(),
        }
    }

    /// The ladder runs: the source feeds it the drain clock, not the delivery clock.
    pub(crate) fn ladder(&self) -> bool {
        self.coordinator.is_some()
    }

    /// An episode is open: the capturer's own recover-or-drop timers stand down.
    pub(crate) fn owns_episode(&self) -> bool {
        self.coordinator
            .as_ref()
            .is_some_and(Coordinator::owns_episode)
    }

    /// The coordinator's answer to `event`; nothing without a ladder.
    fn step(&mut self, now: Instant, event: Event) -> Action {
        self.coordinator
            .as_mut()
            .map_or(Action::None, |c| c.step(now, event))
    }

    fn episode_class(&self) -> Option<StallClass> {
        self.coordinator
            .as_ref()
            .and_then(Coordinator::current_class)
    }

    fn last_summary(&self) -> Option<&Summary> {
        self.coordinator
            .as_ref()
            .and_then(Coordinator::last_summary)
    }

    /// The operator-surface report (WP18): the last verdict, the driver encoder's own counters,
    /// and the last closed episode, with every enum spelled as its lowercase name.
    pub(crate) fn report(&self, now: Instant, enc: Option<&EncoderTelemetry>) -> CaptureHealth {
        let coordinator = self.coordinator.as_ref();
        let verdict = self.classifier.last();
        let (class, stall_class) = match verdict.map(|v| v.class) {
            None => ("healthy", None),
            Some(HealthClass::Healthy) => ("healthy", None),
            Some(HealthClass::Idle) => ("idle", None),
            Some(HealthClass::Suspect) => ("suspect", None),
            Some(HealthClass::Stalled(c)) => ("stalled", Some(stall_name(c))),
            Some(HealthClass::Recovering) => ("recovering", None),
            Some(HealthClass::Rebuilding) => ("rebuilding", None),
            Some(HealthClass::SecureDesktop) => ("secure_desktop", None),
        };
        CaptureHealth {
            class,
            stall_class,
            source_gap: verdict.map_or(Duration::ZERO, |v| v.source_gap),
            evidence: verdict.and_then(|v| v.evidence).map(|k| match k {
                ActivityKind::Input => "input",
                ActivityKind::Canary => "canary",
            }),
            present_to_arrival: enc.and_then(|e| e.present_to_arrival),
            late_frames: verdict.is_some_and(|v| v.late),
            encoder_state: enc.map(|e| encoder_state(e.state)),
            backend_opened: enc.map(|e| e.backend),
            detached: enc.map_or(0, |e| e.detached),
            published_total: enc.map_or(0, |e| e.published_total),
            dropped_total: enc.map_or(0, |e| e.dropped_total),
            source_seq: enc.map_or(0, |e| e.source_seq),
            current_stage: coordinator
                .and_then(Coordinator::current_stage)
                .map(stage_name),
            last_episode: self.last_summary().map(|s| CaptureEpisode {
                stall_class: stall_name(s.class),
                recovered: s.recovered,
                took: s.took,
                stages: s
                    .stages
                    .iter()
                    .map(|r| {
                        let outcome = match r.outcome {
                            Some(StageOutcome::Applied) => "applied",
                            Some(StageOutcome::Failed) => "failed",
                            Some(StageOutcome::Unsupported) => "unsupported",
                            None => "timed_out",
                        };
                        (stage_name(r.stage), outcome, r.took)
                    })
                    .collect(),
                consecutive_failures: s.consecutive_failures,
                cooldown: s.cooldown,
            }),
            episodes_suppressed: coordinator.map_or(0, Coordinator::suppressed),
            cooldown_remaining: coordinator
                .and_then(Coordinator::cooldown_until)
                .and_then(|t| t.checked_duration_since(now)),
        }
    }

    /// One tick of the classifier and coordinator over `i`. Access units published since the
    /// last tick prove an `Encoder` episode here, and one that owes none at its deadline has
    /// recovered; source frames prove every other class through [`Self::source_frame`].
    pub(crate) fn tick(&mut self, i: Inputs) -> Step {
        if !self.owns_episode() && i.now.saturating_duration_since(self.last_tick) < TICK {
            return Step::Nothing;
        }
        self.last_tick = i.now;
        let au_progress = i.encoder.map_or(0, |t| {
            let n = t.published_total.saturating_sub(self.published_last);
            self.published_last = t.published_total;
            n.min(u64::from(u32::MAX)) as u32
        });
        if i.cursor_gap_px >= INPUT_EVIDENCE_PX && self.input_at.is_none() {
            self.input_at = Some(i.now);
        }
        let au_owed_since = self.debt.sample(
            i.now,
            i.source_seq,
            i.encoder.map(|t| (t.opened_at, t.published_total)),
            self.classifier.thresholds().stall_floor,
        );
        let snap = Snapshot {
            now: i.now,
            drain_heartbeat: i.heartbeat_age.and_then(|a| i.now.checked_sub(a)),
            last_source: Some(i.last_source),
            source_seq: i.source_seq,
            au_owed_since,
            present_to_arrival: i.encoder.and_then(|t| t.present_to_arrival),
            activity: evidence(
                i.now,
                i.last_source,
                self.input_at,
                self.canary_at.filter(|_| self.canary_shown),
            ),
            topology_in_transaction: i.topology_held,
            rebuilding: i.recreating,
            secure_desktop: i.secure_desktop,
            encoder_detached: i.encoder.map_or(0, |t| t.detached),
        };
        let (verdict, changed) = self.classifier.observe(&snap);
        self.last_gap = verdict.source_gap;
        // Classify-only names nothing an operator acts on: only the ladder logs a change.
        if changed && self.ladder() {
            match verdict.class {
                HealthClass::Suspect | HealthClass::Stalled(_) => tracing::info!(
                    class = ?verdict.class,
                    gap_s = verdict.source_gap.as_secs(),
                    evidence = ?verdict.evidence,
                    "IDD push: capture health changed"
                ),
                _ => tracing::debug!(class = ?verdict.class, "IDD push: capture health changed"),
            }
        }
        let owned = self.owns_episode();
        // A frame inside the encoder owes for less than a tick: only an older debt counts.
        let owed = (self.episode_class() == Some(StallClass::Encoder)).then(|| {
            Event::Owed(au_owed_since.is_some_and(|t| i.now.saturating_duration_since(t) >= TICK))
        });
        let action = owed
            .into_iter()
            .chain([Event::Verdict(verdict.class), Event::Tick])
            .map(|event| self.step(i.now, event))
            .find(|a| *a != Action::None)
            .unwrap_or(Action::None);
        if !owned && self.owns_episode() {
            self.opened = Some((verdict.source_gap, i.now));
        }
        match self.act(i.now, action, verdict.source_gap) {
            Step::Nothing => {}
            step => return step,
        }
        if au_progress > 0 && self.episode_class() == Some(StallClass::Encoder) {
            let progress = Event::Progress {
                new_source_frames: au_progress,
                assignment_changed: false,
            };
            let action = self.step(i.now, progress);
            match self.act(i.now, action, verdict.source_gap) {
                Step::Nothing => {}
                step => return step,
            }
        }
        if verdict.wants_canary
            && self.ladder()
            && verdict.source_gap >= CANARY_AFTER
            && self
                .canary_at
                .is_none_or(|t| i.now.saturating_duration_since(t) >= CANARY_AFTER)
        {
            self.canary_at = Some(i.now);
            self.canary_shown = true;
            return Step::Canary;
        }
        Step::Nothing
    }

    /// The canary [`Step::Canary`] asked for could not be shown: it never counts as unanswered.
    /// The next interval asks again.
    pub(crate) fn canary_not_shown(&mut self) {
        self.canary_shown = false;
    }

    /// The running stage's actuator finished. What it rebuilt owes nothing yet.
    pub(crate) fn stage_done(&mut self, now: Instant, stage: Stage, outcome: StageOutcome) -> Step {
        self.debt = AuDebt::default();
        let action = self.step(now, Event::StageDone(stage, outcome));
        self.act(now, action, self.last_gap)
    }

    /// A NEW source frame arrived (never a regen or hold). Clears the gap's evidence; closes a
    /// proving episode once the budgeted count has landed, returning its summary and the
    /// measured outage. An `Encoder` episode is deaf to it: source frames kept flowing
    /// through that stall, so only access units can prove it.
    pub(crate) fn source_frame(&mut self, now: Instant) -> Option<(Summary, Duration)> {
        self.input_at = None;
        self.canary_at = None;
        if self.episode_class() == Some(StallClass::Encoder) {
            return None;
        }
        let progress = Event::Progress {
            new_source_frames: 1,
            assignment_changed: false,
        };
        // Two statements: `act` takes `&mut self`, so the coordinator step cannot be an
        // argument expression of it.
        let action = self.step(now, progress);
        match self.act(now, action, self.last_gap) {
            Step::Recovered { summary, outage } => Some((summary, outage)),
            _ => None,
        }
    }

    /// The measured outage of the episode closing now: the source gap at its opening plus its
    /// own length.
    fn outage(&mut self, now: Instant) -> Duration {
        self.opened.take().map_or(Duration::ZERO, |(gap, at)| {
            gap + now.saturating_duration_since(at)
        })
    }

    fn act(&mut self, now: Instant, action: Action, gap: Duration) -> Step {
        match action {
            Action::None => Step::Nothing,
            Action::Run(stage) => Step::Run(stage),
            Action::Recovered => {
                let outage = self.outage(now);
                self.last_summary()
                    .cloned()
                    .map_or(Step::Nothing, |summary| Step::Recovered { summary, outage })
            }
            Action::Failed => {
                let summary = self
                    .last_summary()
                    .cloned()
                    .expect("a failed episode leaves its summary");
                Step::Failed { gap, summary }
            }
        }
    }
}

/// The strongest activity evidence newer than the last source frame. An unanswered canary is
/// strong; cursor travel alone is weak (a hardware-cursor desktop composes nothing while the
/// pointer moves).
fn evidence(
    now: Instant,
    last_source: Instant,
    input_at: Option<Instant>,
    canary_at: Option<Instant>,
) -> Option<Activity> {
    let mut all = Vec::with_capacity(2);
    if let Some(at) = input_at {
        all.push(Activity {
            at,
            kind: ActivityKind::Input,
        });
    }
    if let Some(at) = canary_at.filter(|t| now.saturating_duration_since(*t) >= CANARY_ANSWER) {
        all.push(Activity {
            at,
            kind: ActivityKind::Canary,
        });
    }
    Activity::strongest_since(&all, Some(last_source))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs(now: Instant, last_source: Instant, cursor_gap_px: u32) -> Inputs {
        Inputs {
            now,
            last_source,
            source_seq: 1,
            heartbeat_age: Some(Duration::from_millis(5)),
            cursor_gap_px,
            recreating: false,
            secure_desktop: false,
            topology_held: false,
            encoder: None,
        }
    }

    fn enc(opened: Instant, published_total: u64, detached: u32) -> Option<EncoderTelemetry> {
        Some(EncoderTelemetry {
            opened_at: opened,
            published_total,
            detached,
            source_seq: 0,
            dropped_total: 0,
            drain_heartbeat: Some(opened),
            present_to_arrival: None,
            driver_split: None,
            au_repeat: false,
            state: 0,
            backend: "nvenc",
        })
    }

    /// A driver encoder that answers none of a flowing source, up to the tick that convicts
    /// it: the first unanswered frame is then a stall floor old.
    fn wedge(sv: &mut Supervisor, s: impl Fn(u64) -> Instant, detached: u32) -> Step {
        let mut step = Step::Nothing;
        for (at, seq) in [(1, 1), (2, 2), (16, 800), (17, 900)] {
            assert_eq!(step, Step::Nothing, "before {at} s");
            let mut i = inputs(s(at), s(at), 0);
            (i.source_seq, i.encoder) = (seq, enc(s(1), 60, detached));
            step = sv.tick(i);
        }
        step
    }

    /// A driver encoder wedged under a flowing source: the ladder opens at the encoder reset,
    /// which the loop runs; new access units — never source frames — close the episode.
    #[test]
    fn encoder_silence_under_flowing_source_is_proven_by_access_units() {
        let t0 = Instant::now();
        let s = |n: u64| t0 + Duration::from_secs(n);
        let mut sv = Supervisor::new(t0, Supervision::Ladder);
        assert_eq!(wedge(&mut sv, s, 0), Step::Run(Stage::EncoderReset));
        assert_eq!(
            sv.stage_done(s(17), Stage::EncoderReset, StageOutcome::Applied),
            Step::Nothing
        );
        for _ in 0..3 {
            assert_eq!(
                sv.source_frame(s(17)),
                None,
                "source frames prove nothing here"
            );
        }
        assert!(sv.owns_episode());
        let mut i = inputs(s(18), s(18), 0);
        i.encoder = enc(s(1), 63, 0);
        match sv.tick(i) {
            Step::Recovered { summary, outage } => {
                assert!(summary.recovered);
                assert_eq!(summary.stages[0].stage, Stage::EncoderReset);
                assert_eq!(outage, Duration::from_secs(1));
            }
            other => panic!("three new access units must close the episode, got {other:?}"),
        }
        assert!(!sv.owns_episode());
    }

    /// One frame after a still minute, read before its access unit is out, runs no rung.
    #[test]
    fn a_frame_after_a_still_minute_runs_no_rung() {
        let t0 = Instant::now();
        let s = |n: u64| t0 + Duration::from_secs(n);
        let mut sv = Supervisor::new(t0, Supervision::Ladder);
        let mut i = inputs(s(1), s(1), 0);
        i.encoder = enc(s(1), 60, 0);
        assert_eq!(sv.tick(i), Step::Nothing);
        let mut i = inputs(s(61), s(61), 0);
        (i.source_seq, i.encoder) = (2, enc(s(1), 60, 0));
        assert_eq!(sv.tick(i), Step::Nothing);
        assert!(!sv.owns_episode());
    }

    /// A reset on a still desktop publishes nothing to count: the episode closes at its
    /// deadline owing nothing, and no further rung runs.
    #[test]
    fn a_reset_on_a_still_desktop_recovers_without_another_rung() {
        let t0 = Instant::now();
        let s = |n: u64| t0 + Duration::from_secs(n);
        let mut sv = Supervisor::new(t0, Supervision::Ladder);
        assert_eq!(wedge(&mut sv, s, 0), Step::Run(Stage::EncoderReset));
        sv.stage_done(s(17), Stage::EncoderReset, StageOutcome::Applied);
        // The source stands still at 900 and the fresh encoder publishes nothing.
        let mut i = inputs(s(20), s(17), 0);
        (i.source_seq, i.encoder) = (900, enc(s(1), 60, 0));
        assert_eq!(sv.tick(i), Step::Nothing);
        let mut i = inputs(s(25), s(17), 0);
        (i.source_seq, i.encoder) = (900, enc(s(1), 60, 0));
        assert!(matches!(sv.tick(i), Step::Recovered { .. }));
        assert!(!sv.owns_episode());
    }

    /// The fresh encoder leaves a frame unanswered through the deadline: the ladder escalates.
    #[test]
    fn a_reset_that_leaves_a_frame_unanswered_escalates() {
        let t0 = Instant::now();
        let s = |n: u64| t0 + Duration::from_secs(n);
        let mut sv = Supervisor::new(t0, Supervision::Ladder);
        assert_eq!(wedge(&mut sv, s, 0), Step::Run(Stage::EncoderReset));
        sv.stage_done(s(17), Stage::EncoderReset, StageOutcome::Applied);
        for (at, seq) in [(18, 900), (19, 960)] {
            let mut i = inputs(s(at), s(at), 0);
            (i.source_seq, i.encoder) = (seq, enc(s(1), 60, 0));
            assert_eq!(sv.tick(i), Step::Nothing, "at {at} s");
        }
        let mut i = inputs(s(25), s(25), 0);
        (i.source_seq, i.encoder) = (1_300, enc(s(1), 60, 0));
        assert_eq!(sv.tick(i), Step::Run(Stage::SwapChainReset));
    }

    /// With no evidence nothing runs; cursor travel alone asks for a canary and never an
    /// actuator; an unanswered canary opens the presentation ladder, and three new source
    /// frames close it.
    #[test]
    fn supervisor_walks_idle_canary_presentation_reset_recovered() {
        let t0 = Instant::now();
        let s = |n: u64| t0 + Duration::from_secs(n);
        let mut sv = Supervisor::new(t0, Supervision::Ladder);
        // Static desktop, no evidence: idle forever.
        assert_eq!(sv.tick(inputs(s(60), t0, 0)), Step::Nothing);
        // Cursor travel past the floor: canary, not an actuator (weak evidence).
        assert_eq!(sv.tick(inputs(s(61), t0, 200)), Step::Canary);
        // An unanswered canary is strong: the presentation ladder opens.
        assert_eq!(
            sv.tick(inputs(s(62), t0, 200)),
            Step::Run(Stage::PresentationReset)
        );
        assert!(sv.owns_episode());
        assert_eq!(
            sv.stage_done(s(62), Stage::PresentationReset, StageOutcome::Applied),
            Step::Nothing
        );
        assert_eq!(sv.source_frame(s(63)), None);
        assert_eq!(sv.source_frame(s(63)), None);
        let (summary, outage) = sv.source_frame(s(63)).expect("three source frames recover");
        assert!(summary.recovered);
        // The outage is the whole hole: 62 s of missed source before the episode plus 1 s in it.
        assert_eq!(outage, Duration::from_secs(63));
        assert!(!sv.owns_episode());
    }

    /// A canary that never reached the screen is no evidence: the ladder stays shut, and the
    /// next canary waits out the interval.
    #[test]
    fn a_canary_nobody_saw_opens_nothing() {
        let t0 = Instant::now();
        let s = |n: u64| t0 + Duration::from_secs(n);
        let mut sv = Supervisor::new(t0, Supervision::Ladder);
        assert_eq!(sv.tick(inputs(s(61), t0, 200)), Step::Canary);
        sv.canary_not_shown();
        assert_eq!(sv.tick(inputs(s(62), t0, 200)), Step::Nothing);
        assert!(!sv.owns_episode());
        assert_eq!(sv.tick(inputs(s(66), t0, 200)), Step::Canary);
    }

    /// A wedged encoder whose two resets already detached threads (`detached == 2`) skips a
    /// third encoder reset and opens straight at the driver cycle.
    #[test]
    fn two_detached_threads_open_at_the_driver_cycle() {
        let t0 = Instant::now();
        let s = |n: u64| t0 + Duration::from_secs(n);
        let mut sv = Supervisor::new(t0, Supervision::Ladder);
        assert_eq!(wedge(&mut sv, s, 2), Step::Run(Stage::DriverCycle));
    }

    /// Classify-only, a WGC mirror: healthy under `idle_after`, idle past it, the secure
    /// desktop named first, and never a stall or a step, even under a frozen encoder.
    #[test]
    fn a_classify_only_source_is_idle_never_stalled() {
        let t0 = Instant::now();
        let s = |n: u64| t0 + Duration::from_secs(n);
        let idle_after = Duration::from_secs(2);
        let mut sv = Supervisor::new(t0, Supervision::Classify { idle_after });
        assert!(!sv.ladder());
        let mut tick = |now: u64, last_source: u64, secure: bool| {
            let mut i = inputs(s(now), s(last_source), 0);
            i.encoder = enc(s(1), 60, 0);
            i.secure_desktop = secure;
            assert_eq!(sv.tick(i), Step::Nothing, "a step at {now} s");
            sv.report(s(now), None).class
        };
        assert_eq!(tick(1, 1, false), "healthy");
        // Frames flow and the encoder has published nothing for 30 s: no encoder stall.
        assert_eq!(tick(31, 31, false), "healthy");
        assert_eq!(tick(32, 31, false), "healthy", "1 s quiet");
        assert_eq!(tick(34, 31, false), "idle", "3 s quiet");
        assert_eq!(tick(120, 31, false), "idle", "never a stall");
        assert_eq!(tick(121, 31, true), "secure_desktop");
        assert!(!sv.owns_episode());
        assert_eq!(sv.source_frame(s(122)), None);
        let health = sv.report(s(122), None);
        assert!(!health.late_frames && health.last_episode.is_none());
    }
}
