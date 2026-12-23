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
    /// The headset's own turn as last seen above 1 degree, for the file.
    pub turn: Option<f64>,
}

/// A rig that passed every check, with a tracker made of it.
pub(super) struct NewRig {
    pub factory: Arc<FactoryRig>,
    pub rig: Rig,
    pub tracker: sys::Tracker,
    /// The headset's own turn, from the file the rig was read from.
    pub turn: Option<f64>,
    /// For the log: from the file, or learned now.
    pub stored: bool,
}

#[derive(Default)]
struct Mail {
    exposure: Option<Exposure>,
    rig: Option<NewRig>,
    stop: bool,
    /// The thread waits for an exposure.
    #[cfg(test)]
    idle: bool,
    /// The thread is at the gate, and how many pieces of work it went to.
    #[cfg(test)]
    held: (bool, u32),
}

#[derive(Default)]
pub(super) struct Desk {
    mail: Mutex<Mail>,
    wake: Condvar,
    /// Held by a test, it holds the thread inside a piece of work.
    #[cfg(test)]
    pub gate: Mutex<()>,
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

    /// Makes the tracker, then puts it out with its rig, in place of one nobody took.
    pub(super) fn hand_out(
        &self,
        factory: &Arc<FactoryRig>,
        rig: Rig,
        turn: Option<f64>,
        stored: bool,
    ) {
        let Some(tracker) = rig.tracker() else {
            tracing::warn!("learned vr camera rig refused by the tracker");
            return;
        };
        let new = NewRig {
            factory: factory.clone(),
            rig,
            tracker,
            turn,
            stored,
        };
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
            drop(mail);
            self.desk.wake.notify_one();
        }
    }

    /// The newest rig the thread put out. Never waits: one it is just putting out comes next time.
    pub(super) fn take_rig(&self) -> Option<NewRig> {
        try_lock(&self.desk.mail)?.rig.take()
    }

    /// Tells the thread to end after the piece of work it is at.
    pub(super) fn stop(&self) {
        lock(&self.desk.mail).stop = true;
        self.desk.wake.notify_one();
    }

    /// The thread is gone: dropping this waits for nothing.
    pub(super) fn ended(&self) -> bool {
        (self.thread.as_ref()).is_none_or(JoinHandle::is_finished)
    }
}

/// Waits for the thread: for one piece of work or one file write, if it was at one.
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
/// until the stop.
fn learn(desk: &Desk, factory: &Arc<FactoryRig>, store: Option<&Path>) -> Option<Arc<FactoryRig>> {
    let mut file = store.map(|dir| RigFile::new(dir, &factory.rig.calibration));
    let Some(mut learner) = begin(desk, factory, file.as_mut()) else {
        tracing::warn!("vr camera learner refused the factory's numbers");
        return None;
    };
    let mut before = learner.result();
    let mut logged_ns = None::<i64>;
    loop {
        let x = desk.next()?;
        if !Arc::ptr_eq(&x.factory, factory) {
            return Some(x.factory);
        }
        if let Some(file) = &mut file {
            file.turned(x.turn, x.t_ns);
        }
        let mut due = learner.add(x.t_ns, &x.lights);
        while due {
            #[cfg(test)]
            desk.pass_gate();
            due = learner.work();
            if desk.stopped() {
                return None;
            }
            let now = learner.result();
            if now.version != before.version {
                match Rig::learned(factory, &now) {
                    Ok(rig) => {
                        if let Some(file) = &mut file {
                            file.save(&now, x.turn, x.t_ns);
                        }
                        desk.hand_out(factory, rig, None, false);
                    }
                    Err(cause) => tracing::warn!(%cause, "learned vr camera rig refused"),
                }
            } else if now.stale > before.stale {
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

/// The learner, started from the stored rig, which goes to the tracker at once; from the factory's
/// numbers alone when there is none, or one that is not to be used.
fn begin(desk: &Desk, factory: &Arc<FactoryRig>, file: Option<&mut RigFile>) -> Option<Learner> {
    let (cameras, controllers) = (&factory.rig.cameras, &factory.rig.controllers);
    let new = |known: Option<&[sys::Camera; 4]>| Learner::new(cameras, known, controllers);
    let Some(file) = file else {
        return new(None);
    };
    let known = || {
        let Some(content) = file.read()? else {
            return Ok(None);
        };
        // The learner reads a known rig as none when a camera is further off than a factory's can be.
        let learner = new(Some(&content.rig.cameras)).filter(|l| l.result().learned != 0);
        let learner = learner.ok_or("cameras no factory could have made")?;
        let rig = Rig::learned(factory, &learner.result()).map_err(|e| e.to_string())?;
        Ok::<_, String>(Some((learner, rig, content)))
    };
    match known() {
        Ok(Some((learner, rig, content))) => {
            desk.hand_out(factory, rig, content.turn, true);
            file.keep(content);
            return Some(learner);
        }
        Ok(None) => {}
        Err(cause) => {
            let path = file.path().display();
            tracing::warn!(cause, %path, "stored vr camera rig not used");
        }
    }
    new(None)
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

#[cfg(test)]
impl Desk {
    /// Holds the mutex, as the thread does while it moves a value.
    pub(super) fn hold(&self) -> impl Drop + '_ {
        lock(&self.mail)
    }

    /// The moment of the exposure that waits.
    pub(super) fn waiting(&self) -> Option<i64> {
        lock(&self.mail).exposure.as_ref().map(|x| x.t_ns)
    }

    fn pass_gate(&self) {
        lock(&self.mail).held.0 = true;
        drop(lock(&self.gate));
        let held = &mut lock(&self.mail).held;
        *held = (false, held.1 + 1);
    }

    /// The thread stands before a piece of work, while the test holds the gate.
    pub(super) fn held(&self) -> bool {
        lock(&self.mail).held.0
    }

    pub(super) fn pieces(&self) -> u32 {
        lock(&self.mail).held.1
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
