//! The stand-in: a KWin output nobody streams, up while a game stream keeps every monitor off.
//!
//! KWin powers its screens back on at any local input, and nothing switches that off. A
//! disabled output stays off, but KWin refuses to disable the last one, and a game stream has
//! no output of ours to leave enabled. [`raise`] makes one the size of the primary monitor and
//! disables the monitors under it as an exclusive desktop stream does ([`KwinDisplay`]).
//! KWin files that setup under a monitor set of its own, so the desk's own is untouched.
//!
//! [`crate::panel_dpms`] holds it, one per host.

use super::{enabled_physicals, KwinDisplay, HELD_DARK, REPAIRED_HINT};
use crate::backend::VirtualDisplay;
use crate::policy::Topology;
use crate::topology_journal as journal;
use crate::Mode;
use anyhow::{ensure, Context, Result};
use std::sync::atomic::{AtomicBool, Ordering};

/// The stand-in's output name; KWin shows it as [`SHOWN`].
pub(super) const NAME: &str = "punktfunk-stand-in";
pub(super) const SHOWN: &str = "Virtual-punktfunk-stand-in";

/// A stand-in is up that no desktop stream has taken over. `create` sets it under its lock.
pub(super) static UP: AtomicBool = AtomicBool::new(false);

pub(crate) struct StandIn {
    /// Dropping it takes the output away.
    output: crate::VirtualOutput,
    /// Journal seqs of the monitors that are off for as long as this is up.
    seqs: Vec<u64>,
    /// The desk's main monitor, `None` when no monitor was on as this went up.
    main: Option<String>,
}

/// Whether a stand-in can hold what a display of `backend` darkened.
pub(crate) fn holds_for(backend: &str) -> bool {
    backend == crate::Compositor::Kwin.id()
}

/// The monitors of `on` that a stream which turns them off would turn off: all but those the
/// operator keeps on.
pub(super) fn to_darken(on: Vec<(String, String)>) -> Vec<String> {
    let keep = crate::policy::prefs().get().keep_monitors;
    (on.into_iter().map(|(name, _)| name))
        .filter(|name| !keep.iter().any(|k| k.eq_ignore_ascii_case(name)))
        .collect()
}

/// Put the stand-in up and turn the monitors off, those of `seqs` included: an ending desktop
/// stream hands over its seqs instead of running them, and its outputs in `leaving`, which go
/// here. `Err` has run the seqs, so the monitors are on.
pub(crate) fn raise(seqs: Vec<u64>, leaving: &mut Vec<Box<dyn Send>>) -> Result<StandIn> {
    let heads = super::outputs::list()?;
    let lit = || heads.iter().filter(|m| m.enabled && !m.managed);
    let main = lit().find(|m| m.primary).or_else(|| lit().next());
    let (width, height) = main.map_or((1920, 1080), |m| m.desktop_size());
    let mode = Mode {
        width: width.unsigned_abs(),
        height: height.unsigned_abs(),
        refresh_hz: 60,
        refresh_mhz: 0,
    };
    let mut display = KwinDisplay::default();
    display.topology = Some(Topology::Exclusive);
    display.stand_in = true;
    display.pending_undo = seqs;
    display.gives_way = std::mem::take(leaving);
    let screen = crate::Screen::without_client(display.kind(), mode);
    let created = match display.create(&screen) {
        // KWin left the new output disabled, and the create repaired that for the next one.
        Err(e) if e.to_string().contains(REPAIRED_HINT) => display.create(&screen),
        created => created,
    };
    *leaving = std::mem::take(&mut display.gives_way);
    // Taken here on failure too: the display's own drop would come back to the hold for them.
    let seqs = display.take_undo_seqs();
    let output = match created {
        Ok(output) => output,
        Err(e) => {
            bring_back(&seqs, None);
            return Err(e).context("create the stand-in");
        }
    };
    let still_on = to_darken(enabled_physicals());
    if !still_on.is_empty() {
        bring_back(&seqs, Some(output));
        anyhow::bail!("KWin left {still_on:?} on");
    }
    Ok(StandIn {
        output,
        seqs,
        main: main.map(|m| m.connector.clone()),
    })
}

/// Turn the monitors of `seqs` back on, then take `output` away: the other way round KWin would
/// have no output for a moment.
fn bring_back(seqs: &[u64], output: Option<crate::VirtualOutput>) {
    UP.store(false, Ordering::Relaxed);
    let asleep = journal::apply(seqs, &mut KwinDisplay::default());
    drop(output);
    journal::sleep_later(crate::Compositor::Kwin.id(), asleep);
}

impl StandIn {
    pub(crate) fn lower(self) {
        bring_back(&self.seqs, Some(self.output));
    }

    /// Hand the monitors to what takes this one's place: their seqs, and the output to drop once
    /// that has one of its own.
    pub(crate) fn hand_over(self) -> (Vec<u64>, crate::VirtualOutput) {
        UP.store(false, Ordering::Relaxed);
        (self.seqs, self.output)
    }

    pub(crate) fn main(&self) -> Option<&str> {
        self.main.as_deref()
    }

    /// Turn `connector` back on for a stream that shows it. `false` when it is not off here.
    pub(crate) fn light(&self, connector: &str) -> Result<bool> {
        let held = || HELD_DARK.lock().unwrap_or_else(|e| e.into_inner());
        let Some(mode) = held().remove(connector) else {
            return Ok(false);
        };
        super::outputs::reenable(&[(connector.to_string(), mode.clone())]);
        let on = enabled_physicals()
            .iter()
            .any(|(name, _)| name == connector);
        if !on {
            held().insert(connector.to_string(), mode);
        }
        ensure!(on, "KWin left {connector} off");
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kwin::mgmt;
    use crate::panel_dpms::{self, acquire_on_headless_kwin, release_stream_darken};
    use std::time::{Duration, Instant};

    const DESKTOP: &str = "Virtual-punktfunk";

    /// The monitors that are on, by name.
    fn lit() -> Vec<String> {
        let mut on: Vec<_> = enabled_physicals().into_iter().map(|(n, _)| n).collect();
        on.sort();
        on
    }

    /// Our outputs, by name, and which of them is primary.
    fn ours() -> Vec<(String, bool)> {
        let heads = super::super::outputs::list().expect("list");
        (heads.into_iter().filter(|m| m.managed && m.enabled))
            .map(|m| (m.connector, m.primary))
            .collect()
    }

    fn primary() -> Option<String> {
        let heads = super::super::outputs::list().expect("list");
        heads.into_iter().find(|m| m.primary).map(|m| m.connector)
    }

    type Desktop = (KwinDisplay, crate::VirtualOutput);

    fn desktop(topology: Topology) -> Desktop {
        let mut display = KwinDisplay::default();
        display.topology = Some(topology);
        let mode = Mode {
            width: 1600,
            height: 900,
            refresh_hz: 120,
            refresh_mhz: 0,
        };
        let screen = crate::Screen::without_client(display.kind(), mode);
        let out = display.create(&screen).expect("desktop stream");
        (display, out)
    }

    /// End a desktop stream as the registry does (`run_undo`).
    fn end((mut display, output): Desktop) {
        let mut leaving: Vec<Box<dyn Send>> = vec![Box::new(output)];
        let seqs = panel_dpms::inherit("kwin", display.take_undo_seqs(), &mut leaving);
        journal::apply(&seqs, &mut display);
    }

    fn scale_of(output: &str) -> f64 {
        let mut sess = mgmt::watch();
        mgmt::actual_dims(sess.as_mut(), output).map_or(0.0, |(.., scale)| scale)
    }

    /// Run `run`, then see exactly the monitors `on`, also when KWin has had time to load the
    /// setup it stored.
    fn step(clock: Instant, what: &str, on: &[String], run: impl FnOnce()) {
        let at = Instant::now();
        println!("{:>8} ms {what}", clock.elapsed().as_millis());
        run();
        println!("  took {} ms, ours {:?}", at.elapsed().as_millis(), ours());
        assert_eq!(lit(), on, "{what}");
        std::thread::sleep(Duration::from_millis(2500));
        assert_eq!(lit(), on, "{what}, later");
    }

    /// Prints every change of the lit monitors from here on, and answers its clock.
    fn watch() -> Instant {
        let clock = Instant::now();
        std::thread::spawn(move || {
            let mut last = Vec::new();
            loop {
                let now = lit();
                if now != last {
                    println!("  {:>6} ms on: {now:?}", clock.elapsed().as_millis());
                    last = now;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        clock
    }

    fn game() {
        acquire_on_headless_kwin(!lit().is_empty());
    }

    /// Every order a game stream (a hold) and a desktop stream can start and end in: the
    /// monitors stay off until the last one ends, then all come back with the primary they had.
    #[test]
    #[ignore = "needs a headless KWin with two heads; run with --ignored"]
    fn live_kwin_monitors_stay_off_until_the_last_stream_ends() {
        let before = super::super::outputs::list().expect("list");
        let (all, was_primary) = (lit(), primary());
        let bare = all.len() == 2 && before.iter().all(|m| !m.managed);
        assert!(bare, "{before:?}");
        let clock = watch();
        let step = |what: &str, on: &[String], run: &mut dyn FnMut()| step(clock, what, on, run);
        let none: &[String] = &[];
        let stand_in = [(SHOWN.to_string(), true)];
        let desk_alone = [(DESKTOP.to_string(), true)];
        let mut desk = None;
        for topology in [Topology::Exclusive, Topology::Primary, Topology::Extend] {
            println!("== {topology:?}: game alone");
            step("game starts", none, &mut game);
            assert_eq!(ours(), stand_in);
            step("game ends", &all, &mut release_stream_darken);
            assert!(ours().is_empty());
            assert_eq!(primary(), was_primary);

            println!("== desktop, game, desktop ends first");
            step("desktop starts", none, &mut || {
                desk = Some(desktop(Topology::Exclusive))
            });
            step("game starts", none, &mut game);
            assert_eq!(ours(), desk_alone);
            step("desktop ends", none, &mut || end(desk.take().unwrap()));
            assert_eq!(ours(), stand_in);
            step("game ends", &all, &mut release_stream_darken);
            assert_eq!(primary(), was_primary);

            println!("== game, {topology:?} desktop, desktop ends first");
            step("game starts", none, &mut game);
            step("desktop starts", none, &mut || {
                desk = Some(desktop(topology))
            });
            assert_eq!(ours(), desk_alone);
            step("desktop ends", none, &mut || end(desk.take().unwrap()));
            assert_eq!(ours(), stand_in);
            step("game ends", &all, &mut release_stream_darken);

            println!("== game, {topology:?} desktop, game ends first");
            step("game starts", none, &mut game);
            step("desktop starts", none, &mut || {
                desk = Some(desktop(topology))
            });
            step("game ends", none, &mut release_stream_darken);
            step("desktop ends", &all, &mut || end(desk.take().unwrap()));
            assert!(ours().is_empty());
        }
        let modes = |l: Vec<crate::monitors::PhysicalMonitor>| -> Vec<_> {
            l.into_iter().map(|m| (m.connector, m.x, m.width)).collect()
        };
        let after = super::super::outputs::list().expect("list");
        assert_eq!(modes(after), modes(before), "the desk is as it was");
    }

    /// A streamed monitor lights under a game, a monitor the user disabled stays off after one,
    /// a desktop keeps the scale it was set to, and streams that start together leave one
    /// output of ours.
    #[test]
    #[ignore = "needs a headless KWin with two heads and kscreen-doctor; run with --ignored"]
    fn live_kwin_a_game_stream_leaves_the_users_own_setup() {
        let (all, was_primary) = (lit(), primary());
        assert_eq!(all.len(), 2);
        let clock = watch();
        let step = |what: &str, on: &[String], run: &mut dyn FnMut()| step(clock, what, on, run);
        let none: &[String] = &[];
        let one = &all[..1];
        let mut desk = None;

        println!("== one monitor is streamed under a game");
        step("game starts", none, &mut game);
        assert_eq!(panel_dpms::held_main(), was_primary);
        step("monitor lit", one, &mut || {
            assert!(crate::registry::relight(&one[0], None))
        });
        assert!(!crate::registry::relight(&one[0], None), "it is on");
        step("game ends", &all, &mut release_stream_darken);
        assert_eq!(primary(), was_primary);

        println!("== a desktop at 150 % around games");
        let mut start = || desk = Some(desktop(Topology::Exclusive));
        step("desktop starts", none, &mut start);
        let mut sess = mgmt::watch();
        mgmt::set_scale(sess.as_mut(), DESKTOP, 1.5).expect("scale");
        step("desktop ends", &all, &mut || end(desk.take().unwrap()));
        step("game starts", none, &mut game);
        step("game ends", &all, &mut release_stream_darken);
        let mut start = || desk = Some(desktop(Topology::Exclusive));
        step("desktop starts", none, &mut start);
        println!("  scale {}", scale_of(DESKTOP));
        assert_eq!(scale_of(DESKTOP), 1.5);
        step("desktop ends", &all, &mut || end(desk.take().unwrap()));

        println!("== both start at once");
        for desktop_waits in [0, 5, 15] {
            step("both start", none, &mut || {
                std::thread::scope(|s| {
                    let made = s.spawn(|| {
                        std::thread::sleep(Duration::from_millis(desktop_waits));
                        desktop(Topology::Exclusive)
                    });
                    game();
                    desk = Some(made.join().expect("desktop"));
                })
            });
            assert_eq!(ours(), [(DESKTOP.to_string(), true)]);
            step("desktop ends", none, &mut || end(desk.take().unwrap()));
            step("game ends", &all, &mut release_stream_darken);
        }

        println!("== the user has one monitor off");
        let disable = format!("output.{}.disable", all[1]);
        step("disabled", one, &mut || {
            let ran = std::process::Command::new("kscreen-doctor")
                .arg(&disable)
                .status();
            assert!(ran.expect("kscreen-doctor").success());
            std::thread::sleep(Duration::from_secs(1));
        });
        step("game starts", none, &mut game);
        step("game ends", one, &mut release_stream_darken);
        let mut start = || desk = Some(desktop(Topology::Exclusive));
        step("desktop starts", none, &mut start);
        step("desktop ends", one, &mut || end(desk.take().unwrap()));
        assert!(ours().is_empty());
    }
}
