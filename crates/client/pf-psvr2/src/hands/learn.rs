//! [`Learner`]: finds where a headset's four cameras really look, from the lights of the
//! controllers in ordinary use. `hands/pf_hands_learn.h` says how, and what each number means.

use std::ptr::NonNull;

use super::sys::{self, Camera, Controller, Learned, Light};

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
