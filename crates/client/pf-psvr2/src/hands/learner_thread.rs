//! [`LearnerThread`]: learns where the headset's cameras look while the player plays, on a thread
//! of its own, and hands each better rig to the tracker's side.
//!
//! The two sides share one mutex, [`Mail`]'s: exposures go in, rigs come out. [`LearnerThread::give`]
//! and [`LearnerThread::take_rig`], which the USB callback calls, only try it. The thread holds it to
//! move one value in or out, never through a piece of the learner's work, a file or a new tracker,
//! and takes no other lock of [`Hands`](super::Hands).
//!
//! One thread serves every headset its `Hands` meets, one after the other: an exposure of another
//! headset ends the learner at work and starts one for that headset, with that headset's file.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::JoinHandle;

use super::learn::{check, Learner};
use super::of_headset::FactoryRig;
use super::stored_rig::RigFile;
use super::{sys, try_lock, Rig, MS};
use crate::headset::lock;

/// Between two log lines about the learner's fits.
const LOG_EVERY_NS: i64 = 60_000 * MS;

/// One exposure's lights, moved onto the four-term lens.
pub(super) struct Exposure {
    /// The headset it is of.
    pub factory: Arc<FactoryRig>,
    /// On the exposures' clock.
    pub t_ns: i64,
    pub lights: [Vec<sys::Light>; 4],
    /// The turn taken back from camera 0, as last above 1 degree, for the file.
    pub turn: Option<f64>,
    /// The stored rig was put in by then, so `turn` starts from the stored one.
    pub stored: bool,
}

/// A rig that passed every check, with a tracker made of it.
pub(super) struct NewRig {
    pub factory: Arc<FactoryRig>,
    pub rig: Rig,
    pub tracker: sys::Tracker,
    /// The turn in the file the rig was read from.
    pub turn: Option<f64>,
    /// From the file, or learned now.
    pub stored: bool,
    /// How often a camera had moved before this rig was learned. With more of them than the rig in
    /// use, that one is known to be wrong.
    pub moved: u32,
}

#[derive(Default)]
struct Mail {
    exposure: Option<Exposure>,
    rig: Option<NewRig>,
    stop: bool,
    /// The thread waits for an exposure.
    #[cfg(test)]
    idle: bool,
    #[cfg(test)]
    test: Held,
}

#[derive(Default)]
pub(super) struct Desk {
    mail: Mutex<Mail>,
    wake: Condvar,
}

impl Desk {
    /// Waits for the next exposure. `None`: stop.
    fn next(&self) -> Option<Exposure> {
        let mut mail = lock(&self.mail);
        loop {
            if mail.stop {
                return None;
            }
            if let Some(x) = mail.exposure.take() {
                #[cfg(test)]
                (mail.idle = false);
                return Some(x);
            }
            #[cfg(test)]
            (mail.idle = true);
            mail = (self.wake.wait(mail)).unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn stopped(&self) -> bool {
        lock(&self.mail).stop
    }

    /// The rig in `found` with a tracker made of it, or why it is not to be used.
    fn new_rig(
        &self,
        factory: &Arc<FactoryRig>,
        found: &sys::Learned,
        moved: u32,
    ) -> Result<NewRig, String> {
        let rig = Rig::learned(factory, found).map_err(|e| e.to_string())?;
        let tracker = rig.tracker();
        #[cfg(test)]
        let tracker = tracker.filter(|_| !lock(&self.mail).test.refuse);
        Ok(NewRig {
            factory: factory.clone(),
            rig,
            tracker: tracker.ok_or("no tracker can be made of it")?,
            turn: None,
            stored: false,
            moved,
        })
    }

    /// Puts a rig out, in place of one nobody took.
    pub(super) fn put_out(&self, new: NewRig) {
        let before = lock(&self.mail).rig.replace(new);
        // Freed here: the callback must find the mutex free as often as it can.
        drop(before);
    }
}

pub(super) struct LearnerThread {
    desk: Arc<Desk>,
    thread: Option<JoinHandle<()>>,
}

impl LearnerThread {
    /// Starts it for the headset `factory` says; `store` is where the headsets' files are.
    pub(super) fn start(
        factory: Arc<FactoryRig>,
        store: Option<PathBuf>,
    ) -> std::io::Result<LearnerThread> {
        let desk = Arc::new(Desk::default());
        let own = desk.clone();
        #[cfg(test)]
        let log = tracing::dispatcher::get_default(Clone::clone);
        let thread = std::thread::Builder::new()
            .name("vr-rig-learner".into())
            .spawn(move || {
                #[cfg(test)]
                let _log = tracing::dispatcher::set_default(&log);
                give_way();
                let mut next = Some(factory);
                while let Some(factory) = next {
                    next = learn(&own, &factory, store.as_deref());
                }
            })?;
        Ok(LearnerThread {
            desk,
            thread: Some(thread),
        })
    }

    /// Leaves `exposure` for the thread and wakes it. Never waits: when the thread has not taken the
    /// one before, or is at the mutex, the exposure is dropped.
    pub(super) fn give(&self, exposure: Exposure) {
        let Some(mut mail) = try_lock(&self.desk.mail) else {
            return;
        };
        if mail.exposure.is_none() && !mail.stop {
            mail.exposure = Some(exposure);
            #[cfg(test)]
            (mail.test.exposures += 1);
            drop(mail);
            self.desk.wake.notify_one();
        }
    }

    /// The newest rig the thread put out. Never waits: one it is just putting out comes next time.
    pub(super) fn take_rig(&self) -> Option<NewRig> {
        try_lock(&self.desk.mail)?.rig.take()
    }

    /// Tells the thread to end after what it is at.
    pub(super) fn stop(&self) {
        lock(&self.desk.mail).stop = true;
        self.desk.wake.notify_one();
    }

    /// The thread is gone: dropping this waits for nothing.
    pub(super) fn ended(&self) -> bool {
        (self.thread.as_ref()).is_none_or(JoinHandle::is_finished)
    }
}

/// Waits for what the thread is at: a piece of work with the file's mark if the piece saw a camera
/// move, the making of a tracker, a file write, or a start from the stored file.
impl Drop for LearnerThread {
    fn drop(&mut self) {
        self.stop();
        if let Some(thread) = self.thread.take() {
            if thread.join().is_err() {
                tracing::warn!("vr camera learner ended by a panic");
            }
        }
    }
}

/// The stream goes first: on a Mac this class may run on the efficiency cores alone.
fn give_way() {
    #[cfg(target_os = "macos")]
    // SAFETY: changes the calling thread's own class, and takes no pointer.
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0);
    }
}

/// Learns one headset's rig until an exposure of another headset comes, which is returned, or
/// until the stop. It is read before each piece of work and before a rig is written.
fn learn(desk: &Desk, factory: &Arc<FactoryRig>, store: Option<&Path>) -> Option<Arc<FactoryRig>> {
    let mut file = store.map(|dir| RigFile::new(dir, &factory.rig.calibration));
    let Some((mut learner, stored)) = begin(desk, factory, file.as_mut()) else {
        tracing::warn!("vr camera learner refused the factory's numbers");
        loop {
            let x = desk.next()?;
            if !Arc::ptr_eq(&x.factory, factory) {
                return Some(x.factory);
            }
        }
    };
    let mut before = learner.result();
    let mut moved = 0;
    let mut logged_ns = None::<i64>;
    loop {
        let x = desk.next()?;
        if !Arc::ptr_eq(&x.factory, factory) {
            return Some(x.factory);
        }
        // Until the stored rig is in use, the turn is one the headset is still climbing through.
        let turn = x.turn.filter(|_| x.stored || !stored);
        if let Some(file) = &mut file {
            file.turned(turn, x.t_ns);
        }
        let mut due = learner.add(x.t_ns, &x.lights);
        while due {
            if desk.stopped() {
                return None;
            }
            #[cfg(test)]
            desk.pass_gate();
            due = learner.work();
            let now = learner.result();
            if now.version != before.version {
                match desk.new_rig(factory, &now, moved) {
                    Ok(new) => {
                        if desk.stopped() {
                            return None;
                        }
                        if let Some(file) = &mut file {
                            file.save(&now, turn, x.t_ns);
                        }
                        desk.put_out(new);
                    }
                    Err(cause) => tracing::warn!(cause, "learned vr camera rig refused"),
                }
            } else if now.stale > before.stale {
                moved += 1;
                tracing::warn!("a vr camera moved, its rig is learned again");
                if let Some(file) = &mut file {
                    file.mark_stale(x.t_ns);
                }
            }
            let quiet = logged_ns.is_some_and(|at| x.t_ns.abs_diff(at) < LOG_EVERY_NS as u64);
            if now.fits != before.fits && !quiet {
                logged_ns = Some(x.t_ns);
                log(&now);
            }
            before = now;
        }
    }
}

/// The learner, and whether it starts from the stored rig, which goes to the tracker at once. It
/// starts from the factory's numbers alone when there is none, or one that is not to be used.
fn begin(
    desk: &Desk,
    factory: &Arc<FactoryRig>,
    file: Option<&mut RigFile>,
) -> Option<(Learner, bool)> {
    let (cameras, controllers) = (&factory.rig.cameras, &factory.rig.controllers);
    let new = |known: Option<&[sys::Camera; 4]>| Learner::new(cameras, known, controllers);
    let Some(file) = file else {
        return Some((new(None)?, false));
    };
    let known = || {
        let Some(content) = file.read()? else {
            return Ok(None);
        };
        let learner = new(Some(&content.rig.cameras)).ok_or("a number no camera can have")?;
        // The learner reads a known rig as none when a camera is further off than a factory's can
        // be. No camera is learned then, and no tracker made.
        let rig = desk.new_rig(factory, &learner.result(), 0)?;
        Ok::<_, String>(Some((learner, rig, content)))
    };
    match known() {
        Ok(Some((learner, rig, content))) => {
            desk.put_out(NewRig {
                turn: content.turn,
                stored: true,
                ..rig
            });
            file.keep(content);
            return Some((learner, true));
        }
        Ok(None) => {}
        Err(cause) => {
            tracing::warn!(cause, file = %file.name(), "stored vr camera rig not used");
        }
    }
    Some((new(None)?, false))
}

/// One line on the newest fit, passed or not.
fn log(r: &sys::Learned) {
    tracing::info!(
        version = r.version,
        learned = format!("{:04b}", r.learned),
        refused = check::names(r.refused),
        poses = r.poses,
        cells = r.cells,
        turned_deg = ?r.turned_deg,
        moved_mm = ?r.moved_mm,
        size = ?r.size,
        explained = ?r.explained,
        left_px = r.left_px,
        halves_px = r.halves_px,
        unseen_px = r.unseen_px,
        "vr camera fit"
    );
}

/// What a test tells the thread, and what it says back.
#[cfg(test)]
#[derive(Default)]
struct Held {
    /// The thread stands before the piece of work with this number, from 0, or any after it.
    from: Option<u32>,
    /// It does.
    now: bool,
    /// Pieces done or begun.
    pieces: u32,
    /// Exposures left for the thread.
    exposures: u32,
    /// The tracker refuses every rig.
    refuse: bool,
}

/// Holds the thread before a piece of work, as if inside it, while it lives.
#[cfg(test)]
pub(super) struct Gate(Arc<Desk>);

#[cfg(test)]
impl Drop for Gate {
    fn drop(&mut self) {
        lock(&self.0.mail).test.from = None;
        self.0.wake.notify_one();
    }
}

#[cfg(test)]
impl Desk {
    /// Holds the mutex, as the thread does while it moves a value.
    pub(super) fn hold(&self) -> impl Drop + '_ {
        lock(&self.mail)
    }

    /// Holds the thread before piece `from` of its work.
    pub(super) fn gate(self: &Arc<Desk>, from: u32) -> Gate {
        lock(&self.mail).test.from = Some(from);
        Gate(self.clone())
    }

    fn pass_gate(&self) {
        let mut mail = lock(&self.mail);
        while mail.test.from.is_some_and(|from| mail.test.pieces >= from) {
            mail.test.now = true;
            mail = (self.wake.wait(mail)).unwrap_or_else(PoisonError::into_inner);
        }
        mail.test.now = false;
        mail.test.pieces += 1;
    }

    /// The moment of the exposure that waits.
    pub(super) fn waiting(&self) -> Option<i64> {
        lock(&self.mail).exposure.as_ref().map(|x| x.t_ns)
    }

    pub(super) fn held(&self) -> bool {
        lock(&self.mail).test.now
    }

    pub(super) fn pieces(&self) -> u32 {
        lock(&self.mail).test.pieces
    }

    pub(super) fn exposures(&self) -> u32 {
        lock(&self.mail).test.exposures
    }

    pub(super) fn refuse(&self, refuse: bool) {
        lock(&self.mail).test.refuse = refuse;
    }
}

#[cfg(test)]
impl LearnerThread {
    /// The thread has done all its work and waits for an exposure, or is gone.
    pub(super) fn settled(&self) -> bool {
        let mail = lock(&self.desk.mail);
        self.ended() || (mail.idle && mail.exposure.is_none())
    }

    /// Waits for that.
    pub(super) fn settle(&self) {
        while !self.settled() {
            std::thread::sleep(std::time::Duration::from_micros(20));
        }
    }

    pub(super) fn desk(&self) -> &Arc<Desk> {
        &self.desk
    }

    pub(super) fn handle(&self) -> &JoinHandle<()> {
        self.thread.as_ref().expect("a running thread")
    }
}
