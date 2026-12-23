//! [`Learner`]: finds where a headset's four cameras really look, from the lights of the
//! controllers in ordinary use. `hands/pf_hands_learn.h` says how, and what each number means.

use std::fmt;
use std::ptr::NonNull;
use std::sync::Arc;

use super::of_headset::FactoryRig;
use super::sys::{self, Camera, Controller, Learned, Light};
use super::Rig;
use crate::{CameraCalibration, LightReport};

/// What a rig must pass, one bit each: the header's `PF_LEARN_*`.
pub(crate) mod check {
    pub(crate) const POSES: u32 = 1;
    pub(crate) const HALVES: u32 = 2;
    pub(crate) const UNSEEN: u32 = 4;
    pub(crate) const LIGHTS: u32 = 8;
    pub(crate) const EXPLAINED: u32 = 16;
    pub(crate) const RANGE: u32 = 32;
    pub(crate) const CAMERAS: u32 = 64;

    /// The checks in this mask, for the log.
    pub(crate) fn names(mask: u32) -> String {
        let all = [
            (POSES, "poses"),
            (HALVES, "halves"),
            (UNSEEN, "unseen"),
            (LIGHTS, "lights"),
            (EXPLAINED, "explained"),
            (RANGE, "range"),
            (CAMERAS, "cameras"),
        ];
        let failed: Vec<&str> = (all.iter().filter(|(bit, _)| mask & bit != 0))
            .map(|(_, name)| *name)
            .collect();
        failed.join(" ")
    }

    /// No check. Given to [`super::Learner::ignore`], the next piece of work finds no memory.
    #[cfg(test)]
    pub(crate) const NO_MEMORY: u32 = 1 << 30;
}

/// One `pf_hands_learn` object, for one thread of low priority: [`Learner::work`] takes long.
pub(crate) struct Learner(NonNull<sys::LearnOpaque>);

// SAFETY: the object is plain memory with one owner, tied to no thread, so it may move between
// threads. The one static that all objects share is Eigen's cache sizes: set once, under C++'s
// guard, then read. Calls never overlap: `Learner` is not `Sync`, and the calls that change it take `&mut self`.
unsafe impl Send for Learner {}

impl Learner {
    /// Starts from the factory's cameras; `known` is a rig learned before. `None` when the library
    /// refuses a number.
    pub(crate) fn new(
        factory: &[Camera; 4],
        known: Option<&[Camera; 4]>,
        [left, right]: &[Controller; 2],
    ) -> Option<Learner> {
        let known = known.map_or(std::ptr::null(), |k| k.as_ptr());
        // SAFETY: four cameras each, or null for `known`, and two controllers, read during the
        // call only.
        let raw = unsafe { sys::pf_hands_learn_new(factory.as_ptr(), known, left, right) };
        NonNull::new(raw).map(Learner)
    }

    /// Stores one exposure's lights. True: [`Learner::work`] is due.
    pub(crate) fn add(&mut self, t_ns: i64, lights: &[Vec<Light>; 4]) -> bool {
        let at = lights.each_ref().map(|l| l.as_ptr());
        let count = lights
            .each_ref()
            .map(|l| u32::try_from(l.len()).unwrap_or(u32::MAX));
        // SAFETY: a live object; camera c's pointer is readable for `count[c]` lights.
        unsafe { sys::pf_hands_learn_add(self.0.as_ptr(), t_ns, at.as_ptr(), count.as_ptr()) }
    }

    /// Does one piece of the work. True: more is due.
    pub(crate) fn work(&mut self) -> bool {
        // SAFETY: a live object.
        unsafe { sys::pf_hands_learn_work(self.0.as_ptr()) }
    }

    /// The rig handed out last, and the numbers of the newest fit.
    pub(crate) fn result(&self) -> Learned {
        let mut out = Learned::default();
        // SAFETY: a live object; `out` is a local the call writes whole.
        unsafe { sys::pf_hands_learn_result(self.0.as_ptr(), &mut out) };
        out
    }

    /// The checks in this mask no longer hold a rig back.
    #[cfg(test)]
    pub(crate) fn ignore(&mut self, checks: u32) {
        // SAFETY: a live object.
        unsafe { sys::pf_hands_learn_ignore(self.0.as_ptr(), checks) }
    }
}

impl Drop for Learner {
    fn drop(&mut self) {
        // SAFETY: the object from `pf_hands_learn_new`, freed once.
        unsafe { sys::pf_hands_learn_free(self.0.as_ptr()) }
    }
}

/// What [`Learner`] makes of a recording, for `psvr2-recorder`. It starts from the factory's numbers
/// and does all work on the calling thread. The app drops the exposures that come while its
/// learner works, so its first rig may come some seconds earlier or later.
pub(crate) struct RecordingLearner {
    /// Or why there is none.
    learner: Result<(Arc<Rig>, Learner), String>,
    /// When the first rig passed, on the recording's clock.
    learned_ns: Option<i64>,
}

impl RecordingLearner {
    pub(crate) fn new(cameras: &CameraCalibration) -> RecordingLearner {
        let learner = FactoryRig::new(cameras)
            .map_err(|cause| cause.to_string())
            .and_then(|FactoryRig { rig, .. }| {
                let learner = Learner::new(&rig.cameras, None, &rig.controllers);
                Ok((rig, learner.ok_or("a number no camera can have")?))
            });
        RecordingLearner {
            learner,
            learned_ns: None,
        }
    }

    /// Takes an exposure made at `t_ns` on the headset's clock, which arrived at `at_ns` on the
    /// recording's.
    pub(crate) fn take(&mut self, report: &LightReport, t_ns: i64, at_ns: i64) {
        let Ok((rig, learner)) = &mut self.learner else {
            return;
        };
        let mut due = learner.add(t_ns, &rig.lights(report));
        while due {
            due = learner.work();
        }
        if self.learned_ns.is_none() && learner.result().version > 0 {
            self.learned_ns = Some(at_ns);
        }
    }
}

/// One line. What the app's log says of its newest fit has the same names here (`log` in
/// `learner_thread.rs`). `learned` holds camera 3 first, each list holds camera 0 first.
impl fmt::Display for RecordingLearner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let r = match &self.learner {
            Ok((_, learner)) => learner.result(),
            Err(cause) => return write!(f, "vr camera fit: none, {cause}"),
        };
        let (starts, fits, refused) = (r.starts, r.fits, check::names(r.refused));
        if fits == 0 {
            return write!(
                f,
                "vr camera fit: none, starts={starts} refused={refused:?}"
            );
        }
        write!(
            f,
            "vr camera fit: version={} learned=\"{:04b}\" refused={refused:?} poses={} cells={} \
             turned_deg={:.2?} moved_mm={:.2?} size={:.4?} explained={:.2?} left_px={:.2} \
             halves_px={:.2} unseen_px={:.2} stale={} starts={starts} fits={fits} first_rig_s=",
            r.version,
            r.learned,
            r.poses,
            r.cells,
            r.turned_deg,
            r.moved_mm,
            r.size,
            r.explained,
            r.left_px,
            r.halves_px,
            r.unseen_px,
            r.stale,
        )?;
        match self.learned_ns {
            Some(ns) => write!(f, "{:.1}", ns as f64 * 1e-9),
            None => f.write_str("never"),
        }
    }
}
