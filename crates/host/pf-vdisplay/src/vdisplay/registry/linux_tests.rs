//! The Linux pool driven through a [`FakeDisplay`].
//!
//! The pool, its linger timer and the policy store are process globals, and the linger
//! comes from the environment. Every test therefore runs its body in a child of this test
//! binary ([`in_child`]): an unconfigured host with an empty scratch home.
//!
//! A test asserts the backend calls in order, read off the fake's log, and the pooled
//! display's `lifecycle::State`.

use super::*;
use crate::fake::{Call, FakeDisplay};
use crate::topology_journal::{Head, Undo};
use crate::{registry, DisplayOwnership};

const MODE: Mode = Mode {
    width: 1920,
    height: 1080,
    refresh_hz: 60,
    refresh_mhz: 0,
};
const SMALL: Mode = Mode {
    width: 1280,
    height: 720,
    refresh_hz: 60,
    refresh_mhz: 0,
};
const QHD: Mode = Mode {
    width: 2560,
    height: 1440,
    refresh_hz: 60,
    refresh_mhz: 0,
};
const UHD: Mode = Mode {
    width: 3840,
    height: 2160,
    refresh_hz: 60,
    refresh_mhz: 0,
};

/// For a child whose released displays must stay kept for the length of the test.
const KEPT: &[(&str, &str)] = &[("PUNKTFUNK_MONITOR_LINGER_MS", "60000")];

/// [`crate::fake::in_child`] for this module.
fn in_child(test: &str, env: &[(&str, &str)], body: fn()) {
    crate::fake::in_child(module_path!(), test, env, body)
}

fn acquire(fake: &FakeDisplay, mode: Mode, quit_now: bool) -> VirtualOutput {
    acquire_with(fake, mode, Arc::new(AtomicBool::new(quit_now)))
}

fn acquire_with(fake: &FakeDisplay, mode: Mode, quit: impl Into<QuitFlag>) -> VirtualOutput {
    registry::acquire(
        &mut fake.boxed(),
        mode,
        None,
        crate::Glass::default(),
        quit,
        None,
    )
    .expect("acquire")
}

/// Backend and lifecycle of every pooled display, in pool order.
fn pool() -> Vec<(&'static str, lifecycle::State)> {
    let es = reg().entries.lock().unwrap();
    es.iter().map(|e| (e.backend, e.life)).collect()
}

/// Mode of every pooled display, in pool order.
fn modes() -> Vec<Mode> {
    reg()
        .entries
        .lock()
        .unwrap()
        .iter()
        .map(|e| e.mode)
        .collect()
}

/// A `kwin` fake serving device `n`, reporting the identity slot that device resolves to.
fn owned_by(n: u8) -> FakeDisplay {
    let fake = FakeDisplay::new("kwin");
    let slot = crate::identity::resolve_slot(Some([n; 32]), (MODE.width, MODE.height));
    assert!(slot.is_some(), "device {n} has a slot");
    fake.script(|s| {
        s.identity_slot = slot;
        s.client_fp = Some([n; 32]);
    });
    fake
}

/// Put the registry's display events in `fake`'s log, in order with its calls.
fn log_events(fake: &FakeDisplay) {
    let fake = fake.clone();
    let sink = move |ev| match ev {
        crate::DisplayEvent::Created { .. } => fake.log(note("created")),
        crate::DisplayEvent::Released { count } => fake.log(note(&format!("released {count}"))),
    };
    let set = crate::DISPLAY_EVENT_SINK.set(Box::new(sink));
    assert!(set.is_ok(), "one sink per child");
}

fn note(what: &str) -> Call {
    Call::Note(what.into())
}

/// A gamescope bare spawn: a compositor of its own.
fn spawning(name: &'static str) -> FakeDisplay {
    let fake = FakeDisplay::new(name);
    fake.script(|s| s.ownership = DisplayOwnership::Spawned);
    fake
}

/// A backend whose every create prepares a topology restore.
fn restoring(name: &'static str) -> FakeDisplay {
    let fake = FakeDisplay::new(name);
    fake.script(|s| s.restore = true);
    fake
}

/// What the registry asks of a backend around a create it then pools.
fn created(first_in_group: bool, mode: Mode) -> Vec<Call> {
    vec![
        Call::SetFirstInGroup(first_in_group),
        Call::SetSessionCastHandoff(true),
        Call::Create(mode),
        Call::SetSessionCastHandoff(false),
        Call::TakeTopologyRestore,
    ]
}

/// Wait until `last` ends `fake`'s log: the linger timer tears down on its own thread.
fn wait_for(fake: &FakeDisplay, last: &Call) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while fake.calls().last() != Some(last) {
        assert!(
            Instant::now() < deadline,
            "no {last:?} in {:?}",
            fake.calls()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_first_acquire_creates_then_pools_the_display() {
    let name = "a_first_acquire_creates_then_pools_the_display";
    in_child(name, &[], || {
        let fake = FakeDisplay::new("kwin");
        log_events(&fake);
        let out = acquire(&fake, MODE, false);
        let mut want = created(true, MODE);
        want.push(note("created"));
        assert_eq!(fake.take_calls(), want);
        assert_eq!((out.node_id, out.reused_gen), (1, None));
        assert!(out.pool_gen.is_some() && out.ownership == DisplayOwnership::Owned);
        assert_eq!(pool(), [("kwin", lifecycle::State::Active { refs: 1 })]);
    });
}

/// keep_alive is off on an unconfigured host, so the last lease tears the display
/// down. The restore re-lights the desk before the output goes.
#[test]
fn the_last_release_restores_the_desk_before_the_output_drops() {
    let name = "the_last_release_restores_the_desk_before_the_output_drops";
    in_child(name, &[], || {
        let fake = restoring("kwin");
        log_events(&fake);
        let out = acquire(&fake, MODE, false);
        fake.take_calls();
        drop(out);
        assert_eq!(
            fake.take_calls(),
            [
                Call::RestoreRan(1),
                Call::KeepaliveDropped(1),
                note("released 1")
            ]
        );
        assert!(pool().is_empty());
    });
}

/// Desktop displays of one backend are one group. A later member is told it is not
/// first. The group's restore moves to whichever member outlives the other, and runs when
/// that one leaves.
#[test]
fn a_group_hands_its_restore_to_the_member_that_outlives_it() {
    let name = "a_group_hands_its_restore_to_the_member_that_outlives_it";
    in_child(name, &[], || {
        let fake = restoring("kwin");
        let first = acquire(&fake, MODE, false);
        fake.take_calls();
        // A later exclusive member finds the heads already off.
        fake.script(|s| s.restore = false);
        let second = acquire(&fake, MODE, false);
        assert_eq!(fake.take_calls(), created(false, MODE));

        drop(first);
        assert_eq!(fake.take_calls(), [Call::KeepaliveDropped(1)]);
        assert_eq!(pool(), [("kwin", lifecycle::State::Active { refs: 1 })]);
        drop(second);
        assert_eq!(
            fake.take_calls(),
            [Call::RestoreRan(1), Call::KeepaliveDropped(2)]
        );
    });
}

/// A create whose session cast then fails is still a display the pool took and tore down:
/// its `Created` pairs with the `Released` the teardown reports.
#[test]
fn a_failed_first_cast_pairs_created_with_released() {
    let name = "a_failed_first_cast_pairs_created_with_released";
    in_child(name, &[], || {
        let fake = FakeDisplay::new("hyprland");
        fake.script(|s| {
            s.output_name = Some("PF-1");
            s.cast_fails = true;
        });
        log_events(&fake);
        let quit = Arc::new(AtomicBool::new(false));
        assert!(registry::acquire(
            &mut fake.boxed(),
            MODE,
            None,
            crate::Glass::default(),
            quit,
            None
        )
        .is_err());
        let notes: Vec<Call> = fake
            .take_calls()
            .into_iter()
            .filter(|c| matches!(c, Call::Note(_)))
            .collect();
        assert_eq!(notes, [note("created"), note("released 1")]);
        assert!(pool().is_empty());
    });
}

/// A lit 1920×1080 head named `name` at `(x, y)`, at 100 %.
fn head(name: &str, x: i32, y: i32) -> crate::monitors::PhysicalMonitor {
    crate::monitors::PhysicalMonitor {
        connector: name.into(),
        description: name.into(),
        width: MODE.width,
        height: MODE.height,
        refresh_mhz: 60_000,
        x,
        y,
        scale: 1.0,
        primary: false,
        enabled: true,
        extent: None,
        managed: true,
    }
}

/// A fake KWin whose next create comes up as head `name` at `(x, y)`, beside `heads`.
fn kwin_head(fake: &FakeDisplay, name: &'static str, (x, y): (i32, i32)) {
    fake.script(|s| {
        s.placing = crate::fake::RESTORING;
        s.output_name = Some(name);
        s.heads.push(head(name, x, y));
    });
}

/// Every pooled display's place as `/display/state` reads it.
fn places() -> Vec<(i32, i32)> {
    let snap = registry::snapshot().displays;
    snap.iter().map(|d| d.position).collect()
}

/// Console pins on KWin: the first member goes to its pin, and so does a later one pinned at
/// the origin, which KWin would not pick on its own.
#[test]
fn members_go_to_their_pins() {
    let name = "members_go_to_their_pins";
    in_child(name, &[], || {
        std::fs::write(
            pf_paths::config_dir().join("display-settings.json"),
            br#"{"layout":{"mode":"manual","positions":{"1":{"x":1920,"y":0},"2":{"x":0,"y":0}}}}"#,
        )
        .unwrap();
        let fake = FakeDisplay::new("kwin");
        fake.script(|s| s.identity_slot = Some(1));
        kwin_head(&fake, "Virtual-a", (0, 0));
        let _first = acquire(&fake, MODE, false);
        let moved = |c: &Call| matches!(c, Call::PlaceHeads(_));
        let calls: Vec<Call> = fake.take_calls().into_iter().filter(moved).collect();
        assert_eq!(
            calls,
            [Call::PlaceHeads(vec![("Virtual-a".into(), 1920, 0)])]
        );
        fake.script(|s| s.identity_slot = Some(2));
        kwin_head(&fake, "Virtual-b", (3840, 0));
        let _second = acquire(&fake, MODE, false);
        let calls: Vec<Call> = fake.take_calls().into_iter().filter(moved).collect();
        assert_eq!(calls, [Call::PlaceHeads(vec![("Virtual-b".into(), 0, 0)])]);
        assert_eq!(places(), [(1920, 0), (0, 0)]);
    });
}

/// Two displays in a row on a fake KWin that serves `backend_by_id`, and their leases.
fn two_in_a_row() -> (FakeDisplay, [VirtualOutput; 2]) {
    let fake = FakeDisplay::new("kwin");
    fake.serve_by_name();
    fake.script(|s| s.identity_slot = Some(1));
    kwin_head(&fake, "Virtual-a", (0, 0));
    let first = acquire(&fake, MODE, false);
    fake.script(|s| s.identity_slot = Some(2));
    kwin_head(&fake, "Virtual-b", (1920, 0));
    let second = acquire(&fake, MODE, false);
    assert_eq!(places(), [(0, 0), (1920, 0)]);
    fake.take_calls();
    (fake, [first, second])
}

/// A layout saved in the console moves the displays already up, once.
#[test]
fn a_saved_layout_moves_the_screens_already_up() {
    let name = "a_saved_layout_moves_the_screens_already_up";
    in_child(name, &[], || {
        let (fake, _up) = two_in_a_row();
        let below = crate::policy::Position { x: 0, y: 1080 };
        crate::policy::prefs()
            .update(|p| {
                *p = p
                    .clone()
                    .with_manual_layout([("2".to_string(), below)].into());
                true
            })
            .unwrap();
        registry::arrange_all(false);
        let moved = |c: &Call| matches!(c, Call::PlaceHeads(_));
        let calls: Vec<Call> = fake.take_calls().into_iter().filter(moved).collect();
        assert_eq!(
            calls,
            [Call::PlaceHeads(vec![("Virtual-b".into(), 0, 1080)])]
        );
        assert_eq!(places(), [(0, 0), (0, 1080)]);
        registry::arrange_all(false);
        assert!(!fake.take_calls().iter().any(moved));
    });
}

/// Two displays in a row on a fake sway, which places nothing back itself, and their leases.
fn sway_two_in_a_row() -> (FakeDisplay, [VirtualOutput; 2]) {
    let fake = FakeDisplay::new("wlroots");
    fake.serve_by_name();
    let up = |name: &'static str, x: i32| {
        fake.script(|s| {
            s.placing = crate::fake::HOLDING;
            s.output_name = Some(name);
            s.heads.push(head(name, x, 0));
        });
        acquire(&fake, MODE, false)
    };
    let leases = [up("HEADLESS-a", 0), up("HEADLESS-b", 1920)];
    assert_eq!(places(), [(0, 0), (1920, 0)]);
    fake.take_calls();
    (fake, leases)
}

/// The places a config reload left: the two displays swapped, a valid row of their own.
fn swapped_by_a_reload(fake: &FakeDisplay) {
    fake.script(|s| {
        for h in s.heads.iter_mut() {
            h.x = if h.connector == "HEADLESS-a" { 1920 } else { 0 };
        }
    });
}

/// After a config reload the reaper puts each display back where the last pass left it,
/// though the reload's places are valid.
#[test]
fn a_reload_puts_each_display_back_where_the_last_pass_left_it() {
    let name = "a_reload_puts_each_display_back_where_the_last_pass_left_it";
    in_child(name, &[], || {
        let (fake, _up) = sway_two_in_a_row();
        swapped_by_a_reload(&fake);
        registry::reloaded("wlroots");
        arrange::recheck();
        assert_eq!(places(), [(0, 0), (1920, 0)]);
        let moved = |c: &Call| matches!(c, Call::PlaceHeads(_));
        assert!(fake.take_calls().iter().any(moved));
    });
}

/// A pass that runs before the reaper has restored a reload restores too, rather than keep
/// the reload's places as places made by hand.
#[test]
fn a_pass_during_a_pending_reload_restores_too() {
    let name = "a_pass_during_a_pending_reload_restores_too";
    in_child(name, &[], || {
        let (fake, _up) = sway_two_in_a_row();
        swapped_by_a_reload(&fake);
        registry::reloaded("wlroots");
        registry::arrange_all(false);
        assert_eq!(places(), [(0, 0), (1920, 0)]);
        fake.take_calls();
        arrange::recheck();
        let moved = |c: &Call| matches!(c, Call::PlaceHeads(_));
        assert!(!fake.take_calls().iter().any(moved));
    });
}

/// A monitor that `topology: exclusive` switched off and a reload lit is switched off again,
/// once; a dark one is left alone.
#[test]
fn a_reload_switches_off_again_what_exclusive_switched_off() {
    let name = "a_reload_switches_off_again_what_exclusive_switched_off";
    in_child(name, &[], || {
        let fake = FakeDisplay::new("wlroots");
        fake.serve_by_name();
        fake.script(|s| {
            s.placing = crate::fake::HOLDING;
            s.output_name = Some("HEADLESS-a");
            s.heads.push(head("HEADLESS-a", 0, 0));
            let monitor = head("DP-1", 1920, 0);
            s.heads.push(crate::monitors::PhysicalMonitor {
                managed: false,
                ..monitor
            });
            s.undo = Some(Undo::EnableHeads {
                heads: vec![Head {
                    name: "DP-1".into(),
                    mode: None,
                    at: None,
                    asleep: false,
                }],
            });
        });
        let _up = acquire(&fake, MODE, false);
        fake.take_calls();
        registry::reloaded("wlroots");
        arrange::recheck();
        let off = |c: &Call| matches!(c, Call::DisableHead(_));
        let calls: Vec<Call> = fake.take_calls().into_iter().filter(off).collect();
        assert_eq!(calls, [Call::DisableHead("DP-1".into())]);
        registry::reloaded("wlroots");
        arrange::recheck();
        assert!(!fake.take_calls().iter().any(off));
    });
}

/// A head journaled as asleep is put back to sleep when a deliberate quit tears the display
/// down, not only when a linger window runs out.
#[test]
fn a_quit_puts_a_head_that_was_asleep_back_to_sleep() {
    let name = "a_quit_puts_a_head_that_was_asleep_back_to_sleep";
    in_child(name, &[], || {
        let fake = FakeDisplay::new("kwin");
        fake.serve_by_name();
        fake.script(|s| {
            let monitor = head("DP-1", 0, 0);
            s.heads.push(crate::monitors::PhysicalMonitor {
                managed: false,
                ..monitor
            });
            s.undo = Some(Undo::EnableHeads {
                heads: vec![Head {
                    name: "DP-1".into(),
                    mode: None,
                    at: None,
                    asleep: true,
                }],
            });
        });
        drop(acquire(&fake, MODE, true));
        let slept = Call::SleepHeads(vec!["DP-1".into()]);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !fake.calls().contains(&slept) {
            assert!(Instant::now() < deadline, "no sleep in {:?}", fake.calls());
            std::thread::sleep(Duration::from_millis(5));
        }
    });
}

/// A reload that put a display back at scale 1 gets the scale the last pass read; a scale
/// other than 1 is the config's and stays.
#[test]
fn a_reload_puts_back_the_scale_the_last_pass_read() {
    let name = "a_reload_puts_back_the_scale_the_last_pass_read";
    in_child(name, &[], || {
        let (fake, _up) = sway_two_in_a_row();
        let scale = |fake: &FakeDisplay, a: f64, b: f64| {
            fake.script(|s| {
                for h in s.heads.iter_mut() {
                    h.scale = if h.connector == "HEADLESS-a" { a } else { b };
                }
            })
        };
        scale(&fake, 2.0, 2.0);
        registry::arrange_all(false);
        scale(&fake, 1.0, 1.5);
        fake.take_calls();
        registry::reloaded("wlroots");
        arrange::recheck();
        let scaled = |c: &Call| matches!(c, Call::ScaleHeads(_));
        let calls: Vec<Call> = fake.take_calls().into_iter().filter(scaled).collect();
        assert_eq!(calls, [Call::ScaleHeads(vec!["HEADLESS-a".into()])]);
        let scales: Vec<f64> = (registry::snapshot().displays.iter())
            .map(|d| d.scale)
            .collect();
        assert_eq!(scales, [2.0, 1.5]);
    });
}

/// `/display/state` shows the scale the compositor gives a display, a scale set by hand too.
#[test]
fn a_pass_reads_the_scale_into_the_snapshot() {
    let name = "a_pass_reads_the_scale_into_the_snapshot";
    in_child(name, &[], || {
        let (fake, _up) = two_in_a_row();
        fake.script(|s| {
            let b = s.heads.iter_mut().find(|h| h.connector == "Virtual-b");
            if let Some(b) = b {
                b.scale = 1.5;
            }
        });
        registry::arrange_all(false);
        let scales: Vec<f64> = (registry::snapshot().displays.iter())
            .map(|d| d.scale)
            .collect();
        assert_eq!(scales, [1.0, 1.5]);
    });
}

/// A place made by hand stays through a pass, and arranging afresh puts the row back.
#[test]
fn arranging_afresh_drops_a_place_made_by_hand() {
    let name = "arranging_afresh_drops_a_place_made_by_hand";
    in_child(name, &[], || {
        let (fake, _up) = two_in_a_row();
        fake.script(|s| {
            let b = s.heads.iter_mut().find(|h| h.connector == "Virtual-b");
            if let Some(b) = b {
                (b.x, b.y) = (0, 1080);
            }
        });
        let moved = |c: &Call| matches!(c, Call::PlaceHeads(_));
        registry::arrange_all(false);
        assert!(!fake.take_calls().iter().any(moved));
        assert_eq!(places(), [(0, 0), (0, 1080)]);
        registry::arrange_all(true);
        let calls: Vec<Call> = fake.take_calls().into_iter().filter(moved).collect();
        assert_eq!(
            calls,
            [Call::PlaceHeads(vec![("Virtual-b".into(), 1920, 0)])]
        );
        assert_eq!(places(), [(0, 0), (1920, 0)]);
    });
}

/// A device's further screen that KWin stacked on screen 0 goes where the client's monitors
/// sit. A place made by hand afterwards stays when another device's screen arrives, and
/// through a reconnect that finds both kept.
#[test]
fn a_stacked_further_screen_goes_where_the_client_has_it() {
    let name = "a_stacked_further_screen_goes_where_the_client_has_it";
    in_child(name, KEPT, || {
        let screen_1 = [9; 32];
        crate::identity::remember_screen_of(screen_1, [1; 32], 1);
        let asks = [(0, 0), (1920, 0)].map(|(x, y)| crate::client_screens::ScreenAsk {
            index: if x == 0 { 0 } else { 1 },
            x,
            y,
            w: MODE.width,
            h: MODE.height,
            ..Default::default()
        });
        crate::client_screens::note([1; 32], &asks);
        let fake = owned_by(1);
        kwin_head(&fake, "Virtual-a", (0, 0));
        let first = acquire(&fake, MODE, false);
        let slot = crate::identity::resolve_slot(Some(screen_1), (MODE.width, MODE.height));
        fake.script(|s| {
            s.identity_slot = slot;
            s.client_fp = Some(screen_1);
        });
        kwin_head(&fake, "Virtual-b", (0, 0));
        let second = acquire(&fake, MODE, false);
        assert_eq!(places(), [(0, 0), (1920, 0)]);
        assert!(fake
            .take_calls()
            .contains(&Call::PlaceHeads(vec![("Virtual-b".into(), 1920, 0)])));

        // The player puts screen 1 under screen 0 by hand; another device's screen arrives.
        fake.script(|s| {
            let b = s.heads.iter_mut().find(|h| h.connector == "Virtual-b");
            if let Some(b) = b {
                (b.x, b.y) = (0, 1080);
            }
            s.identity_slot =
                crate::identity::resolve_slot(Some([2; 32]), (MODE.width, MODE.height));
            s.client_fp = Some([2; 32]);
        });
        kwin_head(&fake, "Virtual-c", (1920, 0));
        let _third = acquire(&fake, MODE, false);
        let moved = |c: &Call| matches!(c, Call::PlaceHeads(_));
        assert!(!fake.take_calls().iter().any(moved));
        assert_eq!(places(), [(0, 0), (0, 1080), (1920, 0)]);

        drop((first, second));
        fake.script(|s| {
            s.identity_slot =
                crate::identity::resolve_slot(Some([1; 32]), (MODE.width, MODE.height));
            s.client_fp = Some([1; 32]);
        });
        let _first = acquire(&fake, MODE, false);
        fake.script(|s| {
            s.identity_slot = slot;
            s.client_fp = Some(screen_1);
        });
        let _second = acquire(&fake, MODE, false);
        assert!(!fake.take_calls().iter().any(moved));
        assert_eq!(places(), [(0, 0), (0, 1080), (1920, 0)]);
    });
}

/// Two members that each disabled heads: both undos run, newest first, once the group is
/// empty, and before the last output goes.
#[test]
fn a_group_runs_every_undo_its_members_journaled() {
    let name = "a_group_runs_every_undo_its_members_journaled";
    in_child(name, &[], || {
        let heads = |name: &str| Undo::EnableHeads {
            heads: vec![Head {
                name: name.into(),
                mode: None,
                at: None,
                asleep: false,
            }],
        };
        let fake = FakeDisplay::new("kwin");
        fake.serve_by_name();
        fake.script(|s| s.undo = Some(heads("DP-1")));
        let first = acquire(&fake, MODE, false);
        // A head was lit again in between, so this create disables one too.
        fake.script(|s| s.undo = Some(heads("HDMI-A-1")));
        let second = acquire(&fake, MODE, false);
        fake.take_calls();

        drop(second);
        assert_eq!(fake.take_calls(), [Call::KeepaliveDropped(2)]);
        drop(first);
        assert_eq!(
            fake.take_calls(),
            [
                Call::Undo(heads("HDMI-A-1")),
                Call::Undo(heads("DP-1")),
                Call::KeepaliveDropped(1)
            ]
        );
    });
}

/// A failed create takes the cast hand-off back, takes no restore and files nothing:
/// the live member still carries the group's restore.
#[test]
fn a_create_that_fails_mid_group_leaves_the_group_as_it_was() {
    let name = "a_create_that_fails_mid_group_leaves_the_group_as_it_was";
    in_child(name, &[], || {
        let fake = restoring("kwin");
        log_events(&fake);
        let first = acquire(&fake, MODE, false);
        fake.take_calls();

        fake.script(|s| s.fail_create = Some("the compositor refused the output"));
        let quit = Arc::new(AtomicBool::new(false));
        let err = registry::acquire(
            &mut fake.boxed(),
            MODE,
            None,
            crate::Glass::default(),
            quit,
            None,
        )
        .err()
        .expect("the create fails");
        assert_eq!(err.to_string(), "the compositor refused the output");
        let mut want = created(false, MODE);
        want.pop();
        assert_eq!(fake.take_calls(), want);
        assert_eq!(pool(), [("kwin", lifecycle::State::Active { refs: 1 })]);

        drop(first);
        assert_eq!(
            fake.take_calls(),
            [
                Call::RestoreRan(1),
                Call::KeepaliveDropped(1),
                note("released 1")
            ]
        );
    });
}

/// A reconnect inside the linger window gets the kept node back under a new lease:
/// no create, and no `Created`.
#[test]
fn a_kept_display_is_reused_without_a_create() {
    in_child("a_kept_display_is_reused_without_a_create", KEPT, || {
        let fake = FakeDisplay::new("kwin");
        log_events(&fake);
        let first = acquire(&fake, MODE, false);
        let first_gen = first.pool_gen;
        drop(first);
        assert!(matches!(
            pool().as_slice(),
            [("kwin", lifecycle::State::Lingering { .. })]
        ));
        fake.take_calls();

        let again = acquire(&fake, MODE, false);
        assert_eq!(
            fake.take_calls(),
            [Call::KeptDisplayAlive(1), Call::RejoinKept(None)]
        );
        assert_eq!(again.node_id, 1);
        assert!(again.reused_gen.is_some() && again.reused_gen == again.pool_gen);
        assert_ne!(again.pool_gen, first_gen, "a reuse re-stamps the lease");
        assert_eq!(pool(), [("kwin", lifecycle::State::Active { refs: 1 })]);
    });
}

/// A client closes a failed connect with the quit code. That quit leaves a kept display the
/// session reused as kept, for the reconnect that follows, and ends one the session created.
/// A quit that is sure ends a reused display too.
#[test]
fn a_quit_that_is_not_sure_leaves_a_reused_display_kept() {
    let name = "a_quit_that_is_not_sure_leaves_a_reused_display_kept";
    in_child(name, KEPT, || {
        let fake = FakeDisplay::new("kwin");
        let quit_of = |sure| {
            let flag = |on| Arc::new(AtomicBool::new(on));
            let (quit, glass) = (
                QuitFlag::new(flag(true), flag(sure)),
                crate::Glass::default(),
            );
            registry::acquire(&mut fake.boxed(), MODE, None, glass, quit, None).expect("acquire")
        };
        let kept = || matches!(pool()[..], [("kwin", lifecycle::State::Lingering { .. })]);
        drop(acquire(&fake, MODE, false));
        assert!(kept());
        drop(quit_of(false));
        assert!(kept(), "a failed connect ended the display kept for it");
        drop(quit_of(true));
        assert!(pool().is_empty(), "a stop left the display it reused");
        drop(quit_of(false));
        assert!(
            pool().is_empty(),
            "a failed connect left the display it created"
        );
    });
}

/// Each backend call an acquire makes hands on the client's glass: the create, a kept
/// display's rejoin, and a kept display's move to a new mode.
#[test]
fn an_acquire_hands_the_backend_the_clients_glass() {
    in_child(
        "an_acquire_hands_the_backend_the_clients_glass",
        KEPT,
        || {
            let fake = FakeDisplay::new("kwin");
            fake.script(|s| {
                s.can_resize = true;
                s.resizes = true;
            });
            let on = |mm| crate::Glass {
                picture: Some(mm),
                monitor: Some((598, 336)),
            };
            let quit = || Arc::new(AtomicBool::new(false));
            let handed = |mode, glass| {
                let out = registry::acquire(&mut fake.boxed(), mode, None, glass, quit(), None);
                drop(out.expect("acquire"));
                let last = fake.take_calls().into_iter().find(|c| {
                    matches!(
                        c,
                        Call::Create(_) | Call::RejoinKept(_) | Call::ResizeKept(..)
                    )
                });
                (last, fake.glass())
            };
            let made = handed(MODE, on((286, 179)));
            assert_eq!(made, (Some(Call::Create(MODE)), Some(on((286, 179)))));
            let rejoined = handed(MODE, on((143, 90)));
            assert_eq!(
                rejoined,
                (Some(Call::RejoinKept(None)), Some(on((143, 90))))
            );
            let resized = handed(SMALL, on((344, 215)));
            let want = Some(Call::ResizeKept(None, SMALL));
            assert_eq!(resized, (want, Some(on((344, 215)))));
        },
    );
}

/// A kept display whose compositor is gone is torn down, restore first, and the
/// acquire creates.
#[test]
fn a_dead_kept_display_is_torn_down_before_the_create() {
    let name = "a_dead_kept_display_is_torn_down_before_the_create";
    in_child(name, KEPT, || {
        let fake = restoring("kwin");
        log_events(&fake);
        drop(acquire(&fake, MODE, false));
        fake.take_calls();

        fake.script(|s| s.alive = false);
        let out = acquire(&fake, MODE, false);
        let mut want = vec![
            Call::KeptDisplayAlive(1),
            Call::RestoreRan(1),
            Call::KeepaliveDropped(1),
            note("released 1"),
        ];
        want.extend(created(true, MODE));
        want.push(note("created"));
        assert_eq!(fake.take_calls(), want);
        assert_eq!((out.node_id, out.reused_gen), (2, None));
    });
}

/// The linger timer ends a kept display nobody came back for, restore first, and
/// never inside its window.
#[test]
fn a_linger_window_ends_in_a_teardown() {
    let window = &[("PUNKTFUNK_MONITOR_LINGER_MS", "20")];
    in_child("a_linger_window_ends_in_a_teardown", window, || {
        let fake = restoring("kwin");
        log_events(&fake);
        let out = acquire(&fake, MODE, false);
        fake.take_calls();
        let released = Instant::now();
        drop(out);
        wait_for(&fake, &note("released 1"));
        assert!(released.elapsed() >= Duration::from_millis(20));
        assert_eq!(
            fake.take_calls(),
            [
                Call::RestoreRan(1),
                Call::KeepaliveDropped(1),
                note("released 1")
            ]
        );
        assert!(pool().is_empty());
    });
}

/// A suspend past a kept display's window leaves it the grace, not a teardown at the wake.
#[test]
fn a_suspend_runs_a_kept_display_down_to_the_grace() {
    let name = "a_suspend_runs_a_kept_display_down_to_the_grace";
    in_child(name, KEPT, || {
        let fake = restoring("kwin");
        drop(acquire(&fake, MODE, false));
        fake.take_calls();
        reap(crate::session_epoch(), Duration::from_secs(3600));
        let until = match pool().as_slice() {
            [(_, lifecycle::State::Lingering { until })] => *until,
            other => panic!("the grace holds the display past the wake: {other:?}"),
        };
        assert!(until.saturating_duration_since(Instant::now()) <= Duration::from_secs(5));
        assert_eq!(fake.take_calls(), []);
    });
}

/// A kept display counts for its isolation id only while its compositor runs. One whose game quit
/// stays in the pool until the next acquire.
#[test]
fn a_dead_kept_display_does_not_keep_its_isolation() {
    in_child(
        "a_dead_kept_display_does_not_keep_its_isolation",
        &[],
        || {
            assert!(!registry::isolation_lives("cafe0123"), "nothing pooled");
            let mut child = std::process::Command::new("sleep")
                .arg("60")
                .spawn()
                .expect("spawn sleep");
            let fake = spawning("gamescope");
            let pid = child.id();
            fake.script(|s| {
                s.isolation = Some("cafe0123".into());
                s.pid = Some(pid);
            });
            assert!(registry::park(&mut fake.boxed(), MODE).expect("park"));
            assert!(registry::isolation_lives("cafe0123"));
            assert!(!registry::isolation_lives("cafe0124"), "another id");
            child.kill().expect("kill sleep");
            child.wait().expect("reap sleep");
            assert_eq!(pool(), [("gamescope", lifecycle::State::Pinned)]);
            assert!(!registry::isolation_lives("cafe0123"));
        },
    );
}

/// A session's output names the compositor the host spawned, on a new display and on a kept one.
/// The capture finds the compositor's log by it.
#[test]
fn an_output_names_its_compositor() {
    in_child("an_output_names_its_compositor", KEPT, || {
        let fake = spawning("gamescope");
        let pid = Some(std::process::id());
        fake.script(|s| s.pid = pid);
        let fresh = acquire(&fake, MODE, false);
        assert_eq!((fresh.reused_gen.is_some(), fresh.pid), (false, pid));
        drop(fresh);
        let kept = acquire(&fake, MODE, false);
        assert_eq!((kept.reused_gen.is_some(), kept.pid), (true, pid));
    });
}

/// A pre-warmed display outlives a keep_alive that is off. A second pre-warm adopts
/// it and leaves it parked. Once a session claims it the policy applies again.
#[test]
fn a_session_claims_its_parked_display() {
    in_child("a_session_claims_its_parked_display", &[], || {
        let fake = spawning("gamescope");
        fake.script(|s| s.isolation = Some("cafe0123".into()));
        log_events(&fake);
        assert!(registry::park(&mut fake.boxed(), MODE).expect("park"));
        let mut want = created(true, MODE);
        want.push(note("created"));
        assert_eq!(fake.take_calls(), want);
        assert_eq!(pool(), [("gamescope", lifecycle::State::Pinned)]);
        assert_eq!(registry::parked_isolations(), ["cafe0123"]);

        assert!(registry::park(&mut fake.boxed(), MODE).expect("park again"));
        assert_eq!(
            fake.take_calls(),
            [Call::KeptDisplayAlive(1), Call::RejoinKept(None)]
        );
        assert_eq!(registry::parked_isolations(), ["cafe0123"]);

        let out = acquire(&fake, MODE, false);
        assert_eq!(
            fake.take_calls(),
            [Call::KeptDisplayAlive(1), Call::RejoinKept(None)]
        );
        assert!(out.reused_gen.is_some());
        assert!(registry::parked_isolations().is_empty());
        drop(out);
        assert_eq!(
            fake.take_calls(),
            [Call::KeepaliveDropped(1), note("released 1")]
        );
    });
}

/// A kept display whose only mismatch is the mode moves to it. One that refuses is
/// retired before the create: a sole-instance backend never runs two.
#[test]
fn a_kept_display_takes_the_new_mode_or_is_retired_for_a_spawn() {
    let name = "a_kept_display_takes_the_new_mode_or_is_retired_for_a_spawn";
    in_child(name, &[], || {
        let fake = spawning("gamescope");
        fake.script(|s| {
            s.sole_instance = true;
            s.can_resize = true;
            s.resizes = true;
        });
        log_events(&fake);
        assert!(registry::park(&mut fake.boxed(), MODE).expect("park"));
        fake.take_calls();
        let out = acquire(&fake, SMALL, false);
        assert_eq!(
            fake.take_calls(),
            [Call::KeptDisplayAlive(1), Call::ResizeKept(None, SMALL)]
        );
        assert_eq!(
            (out.node_id, out.preferred_mode),
            (1, Some((1280, 720, 60)))
        );
        drop(out);

        assert!(registry::park(&mut fake.boxed(), MODE).expect("park again"));
        fake.take_calls();
        fake.script(|s| s.resizes = false);
        let out = acquire(&fake, SMALL, false);
        let mut want = vec![
            Call::KeptDisplayAlive(2),
            Call::ResizeKept(None, SMALL),
            Call::KeepaliveDropped(2),
            note("released 1"),
        ];
        want.extend(created(true, SMALL));
        want.push(note("created"));
        assert_eq!(fake.take_calls(), want);
        assert_eq!(out.node_id, 3);
    });
}

/// A reconnect that asks the other range. While a game runs in the kept gamescope, the acquire
/// asks for the range that one is lit in and gets it back with nothing ended. With no game it
/// asks for its own: the kept one is retired, and a new one made.
#[test]
fn a_reconnect_in_the_other_range_keeps_a_gamescope_a_game_runs_in() {
    let name = "a_reconnect_in_the_other_range_keeps_a_gamescope_a_game_runs_in";
    in_child(name, KEPT, || {
        for (lit, game) in [(false, true), (true, true), (false, false), (true, false)] {
            let case = format!("lit in HDR {lit}, game {game}");
            let fake = spawning("gamescope");
            fake.script(|s| (s.sole_instance, s.hdr) = (true, lit));
            drop(acquire(&fake, MODE, false));
            fake.take_calls();

            let asked = !lit;
            let kept = super::kept_compositor(&*fake.boxed(), &None, MODE);
            let range = kept.filter(|_| game).map_or(asked, |k| k.hdr);
            fake.script(|s| s.hdr = range);
            let out = acquire(&fake, MODE, false);
            let calls = fake.take_calls();
            assert_eq!(out.reused_gen.is_some(), game, "{case}");
            assert_eq!(calls.contains(&Call::KeepaliveDropped(1)), !game, "{case}");
            assert_eq!(calls.contains(&Call::Create(MODE)), !game, "{case}");
            drop(out);
            assert_eq!(registry::release(None), 1, "{case}");
        }
    });
}

/// A Steam launch retires a kept gamescope made for the other kind of Steam or for no Steam. Any
/// other app retires only one with `--steam`, which would hide it. Each gets a gamescope made for
/// it. A request that names no launch takes the kept one as it runs, and the pool says how that is.
#[test]
fn a_launch_retires_a_kept_gamescope_it_cannot_start_in() {
    use crate::AppKind::{Other, SteamMode, SteamWindow};
    let name = "a_launch_retires_a_kept_gamescope_it_cannot_start_in";
    in_child(name, KEPT, || {
        for (made, launches, reused) in [
            (SteamWindow, Some(SteamMode), false),
            (SteamMode, Some(SteamWindow), false),
            (SteamMode, Some(SteamMode), true),
            (SteamWindow, Some(SteamWindow), true),
            (Other, Some(SteamMode), false),
            (Other, Some(SteamWindow), false),
            // An app that Steam doesn't start: never beside a Steam that hides it.
            (SteamMode, Some(Other), false),
            (SteamWindow, Some(Other), true),
            (Other, Some(Other), true),
            // No launch, or a game that runs in the kept one.
            (SteamWindow, None, true),
            (SteamMode, None, true),
            (Other, None, true),
        ] {
            let case = format!("made for {made:?}, launches {launches:?}");
            let made_with = made == SteamMode;
            let fake = spawning("gamescope");
            fake.script(|s| (s.sole_instance, s.made_for) = (true, made));
            drop(acquire(&fake, MODE, false));
            fake.take_calls();

            let next = if made_with { Other } else { SteamMode };
            fake.script(|s| (s.launches, s.made_for) = (launches, next));
            let out = acquire(&fake, MODE, false);
            assert_eq!(out.reused_gen.is_some(), reused, "{case}");
            let calls = fake.take_calls();
            assert_eq!(
                calls.contains(&Call::KeepaliveDropped(1)),
                !reused,
                "{case}"
            );
            let at = |call| calls.iter().position(|c| *c == call);
            let ended_first = at(Call::KeepaliveDropped(1)) < at(Call::Create(MODE));
            assert_eq!(ended_first, !reused, "{case}: the old one ends first");
            let runs = registry::steam_mode_for(out.pool_gen.expect("a pooled display"));
            assert_eq!(runs, made_with == reused, "{case}");
            drop(out);
            assert_eq!(registry::release(None), 1, "{case}");
        }
        assert!(registry::steam_mode_for(u64::MAX), "not in the pool");
    });
}

/// Only a compositor that an acquire in its own range takes counts as kept: one that streams, is
/// dead, or differs in another reuse key does not, nor does a desktop's display.
#[test]
fn a_kept_compositor_is_one_the_acquire_would_take() {
    let name = "a_kept_compositor_is_one_the_acquire_would_take";
    in_child(name, KEPT, || {
        let fake = spawning("gamescope");
        let pid = Some(std::process::id());
        fake.script(|s| (s.sole_instance, s.hdr, s.ends_with_app, s.pid) = (true, true, true, pid));
        let kept = |isolation: Option<&str>, mode| {
            super::kept_compositor(&*fake.boxed(), &isolation.map(String::from), mode)
        };
        let live = acquire(&fake, MODE, false);
        assert_eq!(kept(None, MODE), None, "it streams");
        drop(live);
        fake.script(|s| (s.hdr, s.ends_with_app) = (false, false));
        let want = registry::KeptCompositor {
            hdr: true,
            pid,
            ends_with_app: true,
        };
        assert_eq!(kept(None, MODE), Some(want), "as it was made");
        assert_eq!(kept(Some("cafe0123"), MODE), None, "another identity");
        assert_eq!(kept(None, SMALL), None, "a new mode ends it");
        fake.script(|s| s.can_resize = true);
        assert_eq!(kept(None, SMALL), Some(want), "it takes the mode");
        fake.script(|s| s.sole_instance = false);
        assert_eq!(kept(None, MODE), None, "its apps outlive it");
        reg().entries.lock().unwrap()[0].pid = Some(u32::MAX);
        fake.script(|s| s.sole_instance = true);
        assert_eq!(kept(None, MODE), None, "its process is gone");
    });
}

/// Game Mode needs the Steam a kept game holds: that game's display ends. One that streams, or
/// that another compositor runs, stays.
#[test]
fn only_a_kept_compositor_is_retired_for_the_box() {
    let name = "only_a_kept_compositor_is_retired_for_the_box";
    in_child(name, &[], || {
        let fake = spawning("gamescope");
        fake.script(|s| s.pid = Some(4242));
        log_events(&fake);
        let out = acquire(&fake, MODE, false);
        fake.take_calls();
        registry::retire_kept_compositor("test", |pid| pid == 4242);
        assert_eq!(fake.take_calls(), [], "it still streams");
        drop(out);
        assert!(registry::park(&mut fake.boxed(), MODE).expect("park"));
        fake.take_calls();
        registry::retire_kept_compositor("test", |pid| pid == 1);
        assert_eq!(fake.take_calls(), [], "another compositor");
        registry::retire_kept_compositor("test", |pid| pid == 4242);
        assert_eq!(
            fake.take_calls(),
            [Call::KeepaliveDropped(2), note("released 1")]
        );
    });
}

/// One client cycling modes under keep-alive holds one display on a backend that cannot resize
/// a kept one: each create retires that client's kept display first. Another client's stays.
#[test]
fn a_client_cycling_modes_keeps_one_display() {
    in_child("a_client_cycling_modes_keeps_one_display", KEPT, || {
        let other = owned_by(2);
        drop(acquire(&other, SMALL, false));
        let fake = owned_by(1);
        for mode in [MODE, QHD, UHD] {
            drop(acquire(&fake, mode, false));
            assert_eq!(modes(), [SMALL, mode]);
        }
        assert_eq!(other.take_calls().last(), Some(&Call::TakeTopologyRestore));
        let calls = fake.take_calls();
        let dropped: Vec<&Call> = (calls.iter())
            .filter(|c| matches!(c, Call::KeepaliveDropped(_)))
            .collect();
        assert_eq!(
            dropped,
            [&Call::KeepaliveDropped(1), &Call::KeepaliveDropped(2)]
        );
    });
}

/// A device's own kept further screen holds no place against the device: it comes back.
#[test]
fn a_devices_further_screen_does_not_count_against_it() {
    in_child(
        "a_devices_further_screen_does_not_count_against_it",
        &[],
        || {
            std::fs::write(
                pf_paths::config_dir().join("display-settings.json"),
                br#"{"keep_alive":{"mode":"forever"},"max_displays":1}"#,
            )
            .unwrap();
            crate::identity::remember_screen_of([9; 32], [1; 32], 1);
            drop(acquire(&owned_by(1), MODE, false));
            drop(acquire(&owned_by(9), MODE, false));
            let (owner, _owner) = crate::admission::admit(Some([1; 32]), (2560, 1440, 60), stop());
            assert!(matches!(owner, crate::admission::Admission::Separate));
            let (other, _other) = crate::admission::admit(Some([2; 32]), (1920, 1080, 60), stop());
            assert!(matches!(other, crate::admission::Admission::Reject(_)));
        },
    );
}

/// A pinned display holds its place against the cap with nobody streaming: a client alone on
/// the host is refused rather than created past `max_displays`. The owner is admitted.
#[test]
fn the_cap_holds_with_one_client() {
    in_child("the_cap_holds_with_one_client", &[], || {
        std::fs::write(
            pf_paths::config_dir().join("display-settings.json"),
            br#"{"keep_alive":{"mode":"forever"},"max_displays":1}"#,
        )
        .unwrap();
        drop(acquire(&owned_by(1), MODE, false));
        assert_eq!(pool(), [("kwin", lifecycle::State::Pinned)]);
        let (alone, _alone) = crate::admission::admit(Some([2; 32]), (1920, 1080, 60), stop());
        assert!(matches!(alone, crate::admission::Admission::Reject(_)));
        let (owner, _owner) = crate::admission::admit(Some([1; 32]), (2560, 1440, 60), stop());
        assert!(matches!(owner, crate::admission::Admission::Separate));
    });
}

/// A dedicated gamescope stays for the game a release leaves running, whatever keep-alive says,
/// and goes after it. A reconnect finds it. With no game, or where the settings close the game,
/// keep-alive alone decides. A desktop's display never waits for a game.
#[test]
fn a_gamescope_stays_for_the_game_its_stream_leaves() {
    let name = "a_gamescope_stays_for_the_game_its_stream_leaves";
    in_child(name, &[], || {
        static GAME: AtomicBool = AtomicBool::new(true);
        static LEAVES: AtomicBool = AtomicBool::new(true);
        let set = crate::GAME_HOOKS.set(crate::GameHooks {
            leaves: |stopped| stopped && LEAVES.load(Ordering::SeqCst),
            runs_in: |_| GAME.load(Ordering::SeqCst),
            ends_in: |_| false,
        });
        assert!(set.is_ok(), "one per child");
        let pid = Some(std::process::id());
        let fake = spawning("gamescope");
        fake.script(|s| s.pid = pid);
        let lingers = || matches!(pool()[..], [(_, lifecycle::State::Lingering { .. })]);
        let pinned = || matches!(pool()[..], [(_, lifecycle::State::Pinned)]);
        let within = |what: &str, is: &dyn Fn() -> bool| {
            let end = Instant::now() + Duration::from_secs(8);
            while !is() {
                assert!(Instant::now() < end, "{what}: {:?}", pool());
                std::thread::sleep(Duration::from_millis(50));
            }
        };

        drop(acquire(&fake, MODE, true));
        assert!(pinned(), "keep-alive is off, and the game runs");
        assert!(registry::holds_game(), "Game Mode waits for it");
        let again = acquire(&fake, MODE, true);
        assert!(again.reused_gen.is_some());
        drop(again);
        fake.script(|s| {
            s.topology = Some(crate::policy::Topology::Exclusive);
            s.sole_instance = true;
        });
        let kept = super::kept_compositor(&*fake.boxed(), &None, MODE);
        assert!(kept.is_some(), "the connect takes its range");
        let again = acquire(&fake, MODE, true);
        assert!(again.reused_gen.is_some(), "another topology ends no game");
        drop(again);
        fake.script(|s| (s.topology, s.sole_instance) = (None, false));
        GAME.store(false, Ordering::SeqCst);
        within("the linger thread looks", &lingers);
        GAME.store(true, Ordering::SeqCst);
        within("the game is back", &pinned);
        reg().entries.lock().unwrap()[0].life = lifecycle::State::Lingering {
            until: Instant::now(),
        };
        reap(crate::session_epoch(), Duration::ZERO);
        assert!(pinned(), "it started after the last look");
        assert_eq!(registry::release(None), 1);
        assert!(!registry::holds_game());

        drop(acquire(&fake, MODE, false));
        assert_eq!(pool(), [], "the settings close it");
        LEAVES.store(false, Ordering::SeqCst);
        drop(acquire(&fake, MODE, true));
        assert_eq!(pool(), [], "the settings close it");
        LEAVES.store(true, Ordering::SeqCst);
        let desktop = FakeDisplay::new("kwin");
        desktop.script(|s| s.pid = pid);
        drop(acquire(&desktop, MODE, true));
        assert_eq!(pool(), [], "the desktop runs its game");

        GAME.store(false, Ordering::SeqCst);
        drop(acquire(&fake, MODE, true));
        assert_eq!(pool(), [], "no game");
    });
}

/// The monitors a game's screen darkened come back while nobody streams it: at once after a stop,
/// after the reconnect window on a drop. Whoever takes the screen back has its own answer.
#[test]
fn the_monitors_come_back_while_nobody_streams_the_game() {
    let name = "the_monitors_come_back_while_nobody_streams_the_game";
    in_child(name, &[], || {
        game_runs(|_| true);
        let fake = spawning("gamescope");
        let dark = Some(crate::policy::Topology::Exclusive);
        fake.script(|s| {
            (s.restore, s.topology) = (true, dark);
            s.pid = Some(std::process::id());
        });
        let monitors = || -> Vec<Call> {
            let mut calls = fake.take_calls();
            calls.retain(|c| matches!(c, Call::RestoreRan(_) | Call::Retopology(_)));
            calls
        };
        let relit = |node| {
            let end = Instant::now() + Duration::from_secs(5);
            while monitors() != [Call::RestoreRan(node)] {
                assert!(Instant::now() < end, "the monitors stay dark");
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        let kept = || assert!(matches!(pool()[..], [(_, lifecycle::State::Pinned)]));

        drop(acquire(&fake, MODE, true));
        relit(1);
        kept();
        drop(acquire(&fake, MODE, false));
        assert_eq!(monitors(), [Call::Retopology(false)], "dark for the stream");
        relight_kept(Instant::now() + Duration::from_secs(9));
        assert_eq!(monitors(), [], "it may only have dropped");
        drop(acquire(&fake, MODE, false));
        assert_eq!(monitors(), [Call::Retopology(true)], "back in time");
        relight_kept(Instant::now() + Duration::from_secs(11));
        assert_eq!(monitors(), [Call::RestoreRan(0)]);
        kept();

        let again = acquire(&fake, MODE, false);
        fake.take_calls();
        drop(again);
        fake.script(|s| s.topology = None);
        let lit = acquire(&fake, MODE, true);
        let want = [Call::Retopology(true), Call::RestoreRan(0)];
        assert_eq!(monitors(), want, "this one leaves the monitors on");
        drop(lit);
        relight_kept(Instant::now());
        assert_eq!(registry::release(None), 1);
        assert_eq!(monitors(), [], "nothing left to give back");
    });
}

/// A stop on a box whose Game Mode waits closes the game, so that Game Mode comes back. A dropped
/// connection keeps it there too.
#[test]
fn a_stop_gives_the_box_its_game_mode_back() {
    in_child("a_stop_gives_the_box_its_game_mode_back", &[], || {
        game_runs(|_| true);
        let fake = spawning("gamescope");
        fake.script(|s| s.pid = Some(std::process::id()));
        drop(acquire(&fake, MODE, true));
        assert_eq!(pool(), [("gamescope", lifecycle::State::Pinned)]);
        crate::gamescope::hold_box_session();
        drop(acquire(&fake, MODE, false));
        assert_eq!(pool(), [("gamescope", lifecycle::State::Pinned)]);
        drop(acquire(&fake, MODE, true));
        assert_eq!(pool(), []);
    });
}

/// A game does not outlive its device's access: it closes with the session that ends for it, and
/// while nobody streams.
#[test]
fn a_game_closes_with_its_devices_access() {
    in_child("a_game_closes_with_its_devices_access", &[], || {
        static MAY: AtomicBool = AtomicBool::new(true);
        game_runs(|_| true);
        let fake = spawning("gamescope");
        fake.script(|s| s.pid = Some(std::process::id()));
        let quit = |stopped| {
            let access = lifecycle::Access::new(|| MAY.load(Ordering::SeqCst));
            QuitFlag::from(Arc::new(AtomicBool::new(stopped))).with_access(access)
        };
        drop(acquire_with(&fake, MODE, quit(true)));
        assert_eq!(pool(), [("gamescope", lifecycle::State::Pinned)]);
        look_for_games();
        assert_eq!(pool().len(), 1, "it may still play");
        MAY.store(false, Ordering::SeqCst);
        look_for_games();
        assert_eq!(pool(), [], "unpaired while nobody streams");
        drop(acquire_with(&fake, MODE, quit(true)));
        assert_eq!(pool(), [], "ended for it");
    });
}

/// Every game stays after its stream, and `runs` says where one runs. Once per child.
fn game_runs(runs_in: fn(u32) -> bool) {
    let leaves = |_| true;
    let ends_in = |_| false;
    let set = crate::GAME_HOOKS.set(crate::GameHooks {
        leaves,
        runs_in,
        ends_in,
    });
    assert!(set.is_ok(), "one per child");
}

/// A session waits while the host ends the game a kept gamescope goes down with, then gets a
/// gamescope of its own.
#[test]
fn a_session_waits_for_a_gamescope_that_closes_with_its_game() {
    let name = "a_session_waits_for_a_gamescope_that_closes_with_its_game";
    in_child(name, KEPT, || {
        let set = crate::GAME_HOOKS.set(crate::GameHooks {
            leaves: |_| true,
            runs_in: |_| true,
            ends_in: |_| true,
        });
        assert!(set.is_ok(), "one per child");
        let mut game = std::process::Command::new("sleep")
            .arg("1")
            .spawn()
            .expect("the fake gamescope");
        let fake = spawning("gamescope");
        fake.script(|s| (s.pid, s.sole_instance) = (Some(game.id()), true));
        drop(acquire(&fake, MODE, true));
        fake.script(|s| s.pid = Some(std::process::id()));
        let next = acquire(&fake, MODE, true);
        assert!(!crate::proc::pid_alive(game.id()), "the game could save");
        assert!(next.reused_gen.is_none(), "not the one that closed");
        let _ = game.wait();
    });
}

fn stop() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(false))
}

/// A kept display goes back to the device that owns its slot, wherever it sits in the pool.
/// Another device at the same mode creates its own beside it.
#[test]
fn a_kept_display_goes_back_to_its_owner() {
    in_child("a_kept_display_goes_back_to_its_owner", KEPT, || {
        let (owner, other) = (owned_by(1), owned_by(2));
        drop(acquire(&other, MODE, false));
        drop(acquire(&owner, MODE, false));
        assert!(owner.take_calls().contains(&Call::Create(MODE)));
        let again = acquire(&owner, MODE, false);
        assert_eq!(
            owner.take_calls(),
            [Call::KeptDisplayAlive(1), Call::RejoinKept(None)]
        );
        assert!(again.reused_gen.is_some());
        assert!(matches!(
            pool().as_slice(),
            [
                ("kwin", lifecycle::State::Lingering { .. }),
                ("kwin", lifecycle::State::Active { refs: 1 }),
            ]
        ));
    });
}

/// A device's kept display goes back to it only under the topology it was made under. Under
/// another it is retired, its group's restore first, and the acquire creates.
#[test]
fn a_kept_display_is_reused_only_under_its_topology() {
    in_child(
        "a_kept_display_is_reused_only_under_its_topology",
        KEPT,
        || {
            use crate::policy::Topology;
            let fake = owned_by(1);
            fake.script(|s| {
                s.restore = true;
                s.topology = Some(Topology::Exclusive);
            });
            drop(acquire(&fake, MODE, false));
            let again = acquire(&fake, MODE, false);
            assert!(again.reused_gen.is_some(), "the same topology reuses it");
            drop(again);
            fake.take_calls();

            fake.script(|s| s.topology = Some(Topology::Extend));
            let out = acquire(&fake, MODE, false);
            let mut want = vec![Call::RestoreRan(1), Call::KeepaliveDropped(1)];
            want.extend(created(true, MODE));
            assert_eq!(fake.take_calls(), want);
            assert!(out.reused_gen.is_none());
            assert_eq!(pool(), [("kwin", lifecycle::State::Active { refs: 1 })]);
        },
    );
}

/// The monitors are off by every device on a group one of whose live or kept displays was made
/// `exclusive`; an extended desk keeps them on. Another device's acquire under another
/// topology leaves that display alone.
#[test]
fn the_monitors_are_off_by_a_group_with_an_exclusive_display() {
    let name = "the_monitors_are_off_by_a_group_with_an_exclusive_display";
    in_child(name, KEPT, || {
        use crate::policy::Topology;
        let (only, second) = (owned_by(1), owned_by(2));
        only.script(|s| s.topology = Some(Topology::Exclusive));
        second.script(|s| s.topology = Some(Topology::Extend));
        let first = acquire(&second, MODE, false);
        assert!(crate::monitors_off_by().is_empty(), "an extended desk");
        drop(first);
        drop(acquire(&only, MODE, false));
        second.take_calls();
        let _live = acquire(&second, MODE, false);
        assert_eq!(
            second.take_calls(),
            [Call::KeptDisplayAlive(1), Call::RejoinKept(None)]
        );
        let hex = |n: u8| crate::policy::fp_hex(Some([n; 32]));
        assert_eq!(crate::monitors_off_by(), [hex(2), hex(1)]);
        assert!(matches!(
            pool().as_slice(),
            [
                ("kwin", lifecycle::State::Active { refs: 1 }),
                ("kwin", lifecycle::State::Lingering { .. }),
            ]
        ));
    });
}

/// A device's kept further screen holds a screen as that device, so the device's next session
/// keeps the topology it wants; another device's screen still holds as its own.
#[test]
fn a_further_screen_holds_as_its_device() {
    let name = "a_further_screen_holds_as_its_device";
    in_child(name, KEPT, || {
        use crate::policy::{first_session_rule, Topology};
        let (first, further, other) = (owned_by(1), owned_by(9), owned_by(2));
        crate::identity::remember_screen_of([9; 32], [1; 32], 1);
        drop(acquire(&first, MODE, false));
        drop(acquire(&further, MODE, false));
        let hex = |n: u8| crate::policy::fp_hex(Some([n; 32]));
        let holders = crate::screen_holders();
        assert_eq!(holders, [hex(1), hex(1)]);
        let me = hex(1);
        let rule = first_session_rule(Topology::Exclusive, me.as_deref(), &holders, true);
        assert_eq!(rule, None, "its own screens decide nothing");
        drop(acquire(&other, MODE, false));
        let holders = crate::screen_holders();
        let rule = first_session_rule(Topology::Exclusive, me.as_deref(), &holders, true);
        assert_eq!(rule, Some((Topology::Primary, hex(2))));
    });
}

/// A kept display with no owner goes to the first device that asks, and is that device's from
/// then on: `/display/state` shows its slot, and a shared device no longer takes it.
#[test]
fn a_kept_display_with_no_owner_is_first_come() {
    in_child("a_kept_display_with_no_owner_is_first_come", KEPT, || {
        let shared = FakeDisplay::new("kwin");
        shared.script(|s| s.client_fp = Some([3; 32]));
        drop(acquire(&shared, MODE, false));
        let claimant = owned_by(2);
        let held = acquire(&claimant, MODE, false);
        assert_eq!(
            claimant.take_calls(),
            [Call::KeptDisplayAlive(1), Call::RejoinKept(None)]
        );
        let slots: Vec<Option<u32>> = (registry::snapshot().displays.iter())
            .map(|d| d.identity_slot)
            .collect();
        assert_eq!(slots, [claimant.last_identity_slot()]);
        drop(held);
        shared.take_calls();
        drop(acquire(&shared, MODE, false));
        assert!(shared.take_calls().contains(&Call::Create(MODE)));
    });
}

/// Every pooled desktop backend gives a kept display only to the device that owns its slot. One
/// with no slot goes to anyone.
#[test]
fn every_pooled_backend_reuses_by_owner() {
    in_child("every_pooled_backend_reuses_by_owner", &[], || {
        let slot = |n: u8| {
            let mode = (MODE.width, MODE.height);
            crate::identity::resolve_slot(Some([n; 32]), mode)
        };
        let (own, theirs) = (slot(1), slot(2));
        let backends: [Box<dyn VirtualDisplay>; 5] = [
            Box::new(crate::kwin::KwinDisplay::new().unwrap()),
            Box::new(crate::mutter::MutterDisplay::new().unwrap()),
            Box::new(crate::wlroots::WlrootsDisplay::new().unwrap()),
            Box::new(crate::niri::NiriDisplay::new().unwrap()),
            Box::new(crate::hyprland::HyprlandDisplay::new().unwrap()),
        ];
        for mut vd in backends {
            vd.set_client_identity(Some([1; 32]));
            let answers = [own, theirs, None].map(|kept| vd.accepts_kept(kept, Some("PF-1-1")));
            assert_eq!(answers, [true, false, true], "{}", vd.name());
        }
    });
}

/// KWin and Mutter report a session's slot before its first create resolves it: a reuse
/// stamps it and the same-client retire keys on it. A host with nothing saved has one per device.
#[test]
fn kwin_and_mutter_report_the_slot_before_the_create() {
    in_child(
        "kwin_and_mutter_report_the_slot_before_the_create",
        &[],
        || {
            let mode = (MODE.width, MODE.height);
            let own = crate::identity::resolve_slot(Some([1; 32]), mode);
            assert!(own.is_some());
            let pending = |fp: Option<[u8; 32]>| {
                let backends: [Box<dyn VirtualDisplay>; 2] = [
                    Box::new(crate::kwin::KwinDisplay::new().unwrap()),
                    Box::new(crate::mutter::MutterDisplay::new().unwrap()),
                ];
                backends.map(|mut vd| {
                    vd.set_client_identity(fp);
                    vd.last_identity_slot()
                })
            };
            assert_eq!(pending(Some([1; 32])), [own, own]);
            assert_eq!(
                pending(Some([2; 32])),
                [None, None],
                "no slot until a create takes one"
            );
            assert_eq!(pending(None), [None, None]);
            let shared = |p: &mut crate::policy::DisplayPolicy| {
                p.identity = crate::policy::Identity::Shared;
                true
            };
            crate::policy::prefs().update(shared).unwrap();
            assert_eq!(pending(Some([1; 32])), [None, None]);
        },
    );
}

/// A display the registry does not own goes straight to the session: no pool entry, no
/// display event, its restore left with the backend, and a kept spawn of the same name not
/// offered.
#[test]
fn a_display_the_registry_does_not_own_passes_through() {
    let name = "a_display_the_registry_does_not_own_passes_through";
    in_child(name, &[], || {
        let spawn = spawning("gamescope");
        assert!(registry::park(&mut spawn.boxed(), MODE).expect("park"));

        let managed = FakeDisplay::new("gamescope");
        log_events(&managed);
        managed.script(|s| {
            s.ownership = DisplayOwnership::SessionManaged;
            s.restore = true;
        });
        let out = acquire(&managed, MODE, false);
        let mut want = created(true, MODE);
        want.pop();
        assert_eq!(managed.take_calls(), want);
        assert!(out.pool_gen.is_none() && !out.ownership.pooled());
        assert_eq!(pool(), [("gamescope", lifecycle::State::Pinned)]);
        drop(out);
        assert_eq!(managed.take_calls(), [Call::KeepaliveDropped(1)]);
    });
}

/// Hyprland and sway hand the session its cast unstarted: nothing casts until the capture
/// runs it, and that cast closes on its own.
#[test]
fn a_deferred_cast_starts_only_when_the_capture_asks() {
    in_child(
        "a_deferred_cast_starts_only_when_the_capture_asks",
        &[],
        || {
            let fake = FakeDisplay::new("hyprland");
            fake.script(|s| {
                s.output_name = Some("PF-1");
                s.defers_cast = true;
            });
            let mut out = acquire(&fake, MODE, false);
            let mut want = created(true, MODE);
            want.push(Call::SessionCastFor("PF-1".into()));
            assert_eq!(fake.take_calls(), want);
            assert!(out.remote_fd.is_none());

            let start = out.deferred_cast.take().expect("a deferred cast");
            let (node, _, cast) = start().expect("the cast starts");
            assert_eq!(node, 1001);
            drop(cast);
            assert_eq!(fake.take_calls(), [Call::CastClosed(1001)]);
            drop(out);
            assert_eq!(fake.take_calls(), [Call::KeepaliveDropped(1)]);
        },
    );
}

/// niri keeps the named head in the pool and gives each session a live cast of it, which
/// closes before the lease lets the head go.
#[test]
fn a_session_cast_closes_before_its_lease() {
    in_child("a_session_cast_closes_before_its_lease", &[], || {
        let fake = FakeDisplay::new("hyprland");
        fake.script(|s| s.output_name = Some("PF-1"));
        let out = acquire(&fake, MODE, false);
        let mut want = created(true, MODE);
        want.push(Call::SessionCastFor("PF-1".into()));
        assert_eq!(fake.take_calls(), want);
        assert_eq!(
            (out.node_id, out.output_name.as_deref()),
            (1001, Some("PF-1"))
        );
        drop(out);
        assert_eq!(
            fake.take_calls(),
            [Call::CastClosed(1001), Call::KeepaliveDropped(1)]
        );
    });
}

/// A mode switch creates before it drops. The successor does not count the display
/// it replaces: it is first in the group and sits at the origin, and it inherits
/// the group's restore when the old one is retired.
#[test]
fn a_mode_switch_successor_takes_the_group_from_the_display_it_replaces() {
    let name = "a_mode_switch_successor_takes_the_group_from_the_display_it_replaces";
    in_child(name, KEPT, || {
        let fake = restoring("kwin");
        let old = acquire(&fake, MODE, false);
        let old_gen = old.pool_gen.expect("pooled");
        fake.take_calls();

        fake.script(|s| s.restore = false);
        let quit = Arc::new(AtomicBool::new(false));
        let new = registry::acquire(
            &mut fake.boxed(),
            SMALL,
            None,
            crate::Glass::default(),
            quit,
            Some(old_gen),
        )
        .expect("create");
        assert_eq!(fake.take_calls(), created(true, SMALL));
        // The old lease drop looks like a disconnect, so the display lingers.
        drop(old);
        registry::retire(old_gen);
        assert_eq!(fake.take_calls(), [Call::KeepaliveDropped(1)]);
        drop(new);
        registry::release(None);
        assert_eq!(
            fake.take_calls(),
            [Call::RestoreRan(1), Call::KeepaliveDropped(2)]
        );
    });
}

/// A joiner takes a hold on its owner's display, under the owner's generation. Once the owner
/// leaves, the joiner's mode switch acquires as an owner and retires what it joined: one
/// display, at the new mode, held once.
#[test]
fn a_lone_joiners_mode_switch_leaves_one_display_of_its_own() {
    in_child(
        "a_lone_joiners_mode_switch_leaves_one_display_of_its_own",
        KEPT,
        || {
            let owner = FakeDisplay::new("kwin");
            owner.script(|s| s.output_name = Some("Virtual-1"));
            let owned = acquire(&owner, MODE, false);
            let generation = owned.pool_gen.expect("pooled");
            let joiner = FakeDisplay::new("kwin");
            joiner.script(|s| s.join_live = true);
            let joined = acquire(&joiner, MODE, false);
            assert_eq!(joined.pool_gen, Some(generation));
            assert!(registry::shared(generation), "owner and joiner");
            drop(owned);
            assert!(!registry::shared(generation), "the joiner alone");

            joiner.script(|s| s.join_live = false);
            let quit = Arc::new(AtomicBool::new(false));
            let own = registry::acquire(
                &mut joiner.boxed(),
                QHD,
                None,
                crate::Glass::default(),
                quit,
                Some(generation),
            )
            .expect("its own display");
            drop(joined);
            registry::retire(generation);
            assert_eq!(modes(), [QHD]);
            assert_eq!(pool(), [("kwin", lifecycle::State::Active { refs: 1 })]);
            drop(own);
        },
    );
}

/// `Entry::drop`: gamescope is the one virtual output that offers HDR, so only its
/// teardown re-arms an offer that failed.
#[test]
fn only_a_gamescope_teardown_rearms_the_hdr_offer() {
    let name = "only_a_gamescope_teardown_rearms_the_hdr_offer";
    in_child(name, &[], || {
        use pf_frame::hdr::{hdr_capture_failed, note_hdr_capture_failed, HdrSource};
        for (backend, rearmed) in [("kwin", false), ("gamescope", true)] {
            note_hdr_capture_failed(HdrSource::VirtualOutput);
            let fake = if rearmed {
                spawning(backend)
            } else {
                FakeDisplay::new(backend)
            };
            drop(acquire(&fake, MODE, false));
            assert_eq!(fake.calls().last(), Some(&Call::KeepaliveDropped(1)));
            let offered = !hdr_capture_failed(HdrSource::VirtualOutput);
            assert_eq!(offered, rearmed, "{backend}");
        }
    });
}

/// `group_key`: each gamescope is a desktop of its own. A second one is first in
/// its group, is not placed beside the first, and neither inherits the other's
/// restore. `a_group_hands_its_restore_to_the_member_that_outlives_it` is the
/// desktop arm.
#[test]
fn each_gamescope_display_is_a_group_of_its_own() {
    in_child("each_gamescope_display_is_a_group_of_its_own", &[], || {
        let fake = restoring("gamescope");
        fake.script(|s| s.ownership = DisplayOwnership::Spawned);
        let first = acquire(&fake, MODE, false);
        fake.take_calls();
        let second = acquire(&fake, MODE, false);
        assert_eq!(fake.take_calls(), created(true, MODE));

        drop(first);
        assert_eq!(
            fake.take_calls(),
            [Call::RestoreRan(1), Call::KeepaliveDropped(1)]
        );
        drop(second);
        assert_eq!(
            fake.take_calls(),
            [Call::RestoreRan(2), Call::KeepaliveDropped(2)]
        );
    });
}

/// `epoch_matches`: a new desktop compositor ends every kept desktop display, whose
/// node died with the old one. A gamescope display lives with its own child, so it
/// is kept and reused.
#[test]
fn a_new_session_epoch_ends_a_kept_desktop_display_but_not_gamescope() {
    let name = "a_new_session_epoch_ends_a_kept_desktop_display_but_not_gamescope";
    in_child(name, KEPT, || {
        let desk = FakeDisplay::new("kwin");
        let game = spawning("gamescope");
        drop(acquire(&desk, MODE, false));
        drop(acquire(&game, MODE, false));
        game.take_calls();

        crate::session::bump_session_epoch();
        reap(crate::session_epoch(), Duration::ZERO);
        wait_for(&desk, &Call::KeepaliveDropped(1));
        assert!(matches!(
            pool().as_slice(),
            [("gamescope", lifecycle::State::Lingering { .. })]
        ));
        let out = acquire(&game, MODE, false);
        assert_eq!(
            game.take_calls(),
            [Call::KeptDisplayAlive(1), Call::RejoinKept(None)]
        );
        assert!(out.reused_gen.is_some());
    });
}

/// `is_seat_game_mode` and `release_seat_game_mode`: a seat in Game Mode keeps its
/// own gamescope through a disconnect, until it switches to its desktop. A light
/// seat's isolated gamescope and a desktop display follow keep_alive instead, and a
/// deliberate quit ends even the seat's own.
#[test]
fn a_seat_in_game_mode_keeps_only_its_own_gamescope() {
    let name = "a_seat_in_game_mode_keeps_only_its_own_gamescope";
    in_child(name, KEPT, || {
        registry::set_seat_game_mode(true);
        let own = spawning("gamescope");
        let light = spawning("gamescope");
        light.script(|s| s.isolation = Some("ab12cd34".into()));
        let desk = FakeDisplay::new("kwin");
        for fake in [&own, &light, &desk] {
            drop(acquire(fake, MODE, false));
        }
        assert!(matches!(
            pool().as_slice(),
            [
                ("gamescope", lifecycle::State::Pinned),
                ("gamescope", lifecycle::State::Lingering { .. }),
                ("kwin", lifecycle::State::Lingering { .. }),
            ]
        ));

        own.take_calls();
        assert_eq!(registry::release_seat_game_mode(), 1);
        assert_eq!(own.take_calls(), [Call::KeepaliveDropped(1)]);
        assert_eq!(pool().len(), 2, "the switch ends only the seat's own");

        drop(acquire(&own, MODE, true));
        assert_eq!(own.take_calls().last(), Some(&Call::KeepaliveDropped(2)));

        registry::set_seat_game_mode(false);
        drop(acquire(&own, MODE, false));
        assert!(matches!(
            pool().last(),
            Some(("gamescope", lifecycle::State::Lingering { .. }))
        ));
    });
}

/// Asks for device 1's screens 0 and 1, screen 1 at `(x, y)` in screen 0's pixels.
fn note_two(x: i32, y: i32) {
    let asks = [(0, 0, 0), (1, x, y)].map(|(index, x, y)| crate::client_screens::ScreenAsk {
        index,
        x,
        y,
        w: MODE.width,
        h: MODE.height,
        ..Default::default()
    });
    crate::client_screens::note([1; 32], &asks);
}

/// Make the fake's next create or reuse device 1's screen `k`, under no identity slot when
/// `shared`.
fn serve_screen(fake: &FakeDisplay, k: u8, shared: bool) {
    let fp = if k == 0 { [1; 32] } else { [9; 32] };
    if k != 0 {
        crate::identity::remember_screen_of(fp, [1; 32], k);
    }
    let slot = (!shared)
        .then(|| crate::identity::resolve_slot(Some(fp), (MODE.width, MODE.height)))
        .flatten();
    fake.script(|s| {
        s.identity_slot = slot;
        s.client_fp = Some(fp);
    });
}

/// The line a compositor that does not place logs for a layout it can't apply.
const NOT_APPLIED: &str = "display layout not applied";

/// A compositor whose row does not place keeps its own layout. Its display opens as it would
/// without the console's pin, and the log says once that the pin did not apply.
#[test]
fn a_saved_layout_a_compositor_will_not_place_is_said_once() {
    let name = "a_saved_layout_a_compositor_will_not_place_is_said_once";
    in_child(name, &[], || {
        std::fs::write(
            pf_paths::config_dir().join("display-settings.json"),
            br#"{"layout":{"mode":"manual","positions":{"1":{"x":1920,"y":0}}}}"#,
        )
        .unwrap();
        let fake = FakeDisplay::new("mango");
        fake.script(|s| s.identity_slot = Some(1));
        let (first, said) = crate::fake::logged(|| acquire(&fake, MODE, false));
        assert_eq!(said.matches(NOT_APPLIED).count(), 1, "{said}");
        assert!(said.contains("INFO"), "{said}");
        assert!(said.contains(r#"backend="mango""#), "{said}");
        assert!(said.contains(r#"asked="a saved layout""#), "{said}");
        assert!(said.contains("places its own outputs"), "{said}");
        assert_eq!(fake.take_calls(), created(true, MODE));
        assert_eq!(modes(), [MODE]);

        fake.script(|s| s.identity_slot = Some(2));
        let (_second, said) = crate::fake::logged(|| acquire(&fake, MODE, false));
        assert!(said.is_empty(), "once per backend: {said}");
        assert_eq!(
            modes(),
            [MODE, MODE],
            "the second display was made, not reused"
        );
        drop(first);
    });
}

/// With no pin and one screen, a compositor that does not place has nothing to say. A client's
/// second screen is the arrangement it would have been asked for.
#[test]
fn a_client_arrangement_a_compositor_will_not_place_is_said_once() {
    let name = "a_client_arrangement_a_compositor_will_not_place_is_said_once";
    in_child(name, &[], || {
        note_two(0, 1080);
        let fake = FakeDisplay::new("mango");
        serve_screen(&fake, 0, true);
        let (_first, said) = crate::fake::logged(|| acquire(&fake, MODE, false));
        assert!(
            !said.contains(NOT_APPLIED),
            "one display, nothing to arrange: {said}"
        );

        serve_screen(&fake, 1, true);
        let (_second, said) = crate::fake::logged(|| acquire(&fake, MODE, false));
        assert_eq!(said.matches(NOT_APPLIED).count(), 1, "{said}");
        assert!(
            said.contains(r#"asked="a client's screen arrangement""#),
            "{said}"
        );
        assert!(!fake
            .calls()
            .iter()
            .any(|c| matches!(c, Call::PlaceHeads(_))));
        assert_eq!(modes(), [MODE, MODE]);

        let (_third, said) = crate::fake::logged(|| acquire(&fake, MODE, false));
        assert!(!said.contains(NOT_APPLIED), "once per backend: {said}");
    });
}

/// An `exclusive` create on a compositor that lights its darkened heads again on a config
/// reload, with nothing watching for one, is said once per backend. A compositor the host
/// watches, or any other topology, says nothing, and no display differs.
#[test]
fn a_reload_that_relights_a_darkened_desk_is_said_once() {
    let name = "a_reload_that_relights_a_darkened_desk_is_said_once";
    in_child(name, &[], || {
        let serving = |backend: &'static str, topology| {
            let fake = FakeDisplay::new(backend);
            fake.script(|s| s.topology = Some(topology));
            fake
        };
        use crate::policy::Topology::{Exclusive, Extend};
        let extend = serving("mango", Extend);
        let (_lit, said) = crate::fake::logged(|| acquire(&extend, MODE, false));
        assert!(said.is_empty(), "extend darkens nothing: {said}");

        let mango = serving("mango", Exclusive);
        mango.script(|s| s.identity_slot = Some(1));
        let (_first, said) = crate::fake::logged(|| acquire(&mango, QHD, false));
        assert_eq!(
            said.matches("not kept across a config reload").count(),
            1,
            "{said}"
        );
        assert!(said.contains("INFO"), "{said}");
        assert!(said.contains(r#"backend="mango""#), "{said}");
        assert!(said.contains("nothing watches for one"), "{said}");
        assert_eq!(mango.take_calls(), created(false, QHD));

        mango.script(|s| s.identity_slot = Some(2));
        let (_second, said) = crate::fake::logged(|| acquire(&mango, UHD, false));
        assert!(!said.contains(NOT_APPLIED), "once per backend: {said}");
        assert_eq!(modes(), [MODE, QHD, UHD]);

        let umbriel = serving("umbriel", Exclusive);
        let (_third, said) = crate::fake::logged(|| acquire(&umbriel, MODE, false));
        assert_eq!(
            said.matches("not kept across a config reload").count(),
            1,
            "{said}"
        );
        assert!(said.contains(r#"backend="umbriel""#), "{said}");

        for backend in ["hyprland", "kwin"] {
            let watched = serving(backend, Exclusive);
            let (_held, said) = crate::fake::logged(|| acquire(&watched, MODE, false));
            assert!(
                said.is_empty(),
                "{backend} is watched or has no reload: {said}"
            );
        }
    });
}

/// Under a shared identity no display has a slot: the client's screens are still told apart
/// and arranged.
#[test]
fn a_shared_identitys_screens_are_arranged() {
    in_child("a_shared_identitys_screens_are_arranged", &[], || {
        note_two(0, 1080);
        let fake = FakeDisplay::new("kwin");
        serve_screen(&fake, 0, true);
        kwin_head(&fake, "Virtual-punktfunk", (0, 0));
        let _first = acquire(&fake, MODE, false);
        serve_screen(&fake, 1, true);
        kwin_head(&fake, "Virtual-punktfunk-s1", (1920, 0));
        let _second = acquire(&fake, MODE, false);
        assert!(fake.take_calls().contains(&Call::PlaceHeads(vec![(
            "Virtual-punktfunk-s1".into(),
            0,
            1080
        )])));
        assert_eq!(places(), [(0, 0), (0, 1080)]);
    });
}

/// The client moved a screen between two sessions: screen 0's pass finds screen 1 kept and
/// unused, so the record waits, and screen 1 takes its new place when its session uses it.
#[test]
fn a_moved_screen_is_placed_when_its_session_uses_it() {
    in_child(
        "a_moved_screen_is_placed_when_its_session_uses_it",
        KEPT,
        || {
            note_two(1920, 0);
            let fake = FakeDisplay::new("kwin");
            serve_screen(&fake, 0, false);
            kwin_head(&fake, "Virtual-a", (0, 0));
            let first = acquire(&fake, MODE, false);
            serve_screen(&fake, 1, false);
            kwin_head(&fake, "Virtual-b", (1920, 0));
            let second = acquire(&fake, MODE, false);
            assert_eq!(places(), [(0, 0), (1920, 0)]);
            drop((first, second));

            note_two(0, 1080);
            serve_screen(&fake, 0, false);
            let _first = acquire(&fake, MODE, false);
            serve_screen(&fake, 1, false);
            fake.take_calls();
            let _second = acquire(&fake, MODE, false);
            assert!(fake.take_calls().contains(&Call::PlaceHeads(vec![(
                "Virtual-b".into(),
                0,
                1080
            )])));
            assert_eq!(places(), [(0, 0), (0, 1080)]);
        },
    );
}

/// An output that looks like ours but is no display of the pool, as the `HEADLESS-1` a
/// headless sway starts with, is a screen on the desktop: a new display starts right of it.
#[test]
fn a_foreign_headless_output_is_a_screen_on_the_desktop() {
    in_child(
        "a_foreign_headless_output_is_a_screen_on_the_desktop",
        &[],
        || {
            let fake = FakeDisplay::new("wlroots");
            fake.script(|s| {
                s.placing = crate::fake::HOLDING;
                s.heads.push(head("HEADLESS-1", 0, 0));
                s.output_name = Some("HEADLESS-2");
                s.heads.push(head("HEADLESS-2", 1920, 0));
            });
            let _first = acquire(&fake, MODE, false);
            let moved = |c: &Call| matches!(c, Call::PlaceHeads(_));
            assert!(!fake.take_calls().iter().any(moved));
            assert_eq!(places(), [(1920, 0)]);
        },
    );
}

/// Hyprland, sway and niri put an output with no place of its own right of every placed one.
/// A pass that moves one screen first holds every other output on the desktop where it is.
#[test]
fn a_move_holds_every_other_output_where_it_is() {
    in_child("a_move_holds_every_other_output_where_it_is", &[], || {
        note_two(0, 1080);
        let fake = FakeDisplay::new("wlroots");
        let made = |name: &'static str, x| {
            fake.script(|s| {
                s.output_name = Some(name);
                s.heads.push(head(name, x, 0));
            })
        };
        fake.script(|s| {
            s.placing = crate::fake::HOLDING;
            s.auto_place = true;
            let desk = crate::monitors::PhysicalMonitor {
                managed: false,
                ..head("DP-1", 0, 0)
            };
            s.heads.push(desk);
        });
        serve_screen(&fake, 0, false);
        made("HEADLESS-1", 1920);
        let _first = acquire(&fake, MODE, false);
        serve_screen(&fake, 1, false);
        made("HEADLESS-2", 3840);
        let _second = acquire(&fake, MODE, false);
        let mut heads = Vec::new();
        fake.script(|s| heads = s.heads.iter().map(|h| (h.x, h.y)).collect());
        assert_eq!(heads, [(0, 0), (1920, 0), (1920, 1080)]);
    });
}

/// A device's arrangement is recorded once the pass reads each of its screens, so a screen
/// the pass could not read is placed when it shows. The queued pass keeps it as just made
/// across a later pass.
#[test]
fn the_record_waits_for_every_screen_to_show() {
    in_child("the_record_waits_for_every_screen_to_show", &[], || {
        note_two(0, 1080);
        let fake = FakeDisplay::new("wlroots");
        fake.script(|s| s.placing = crate::fake::HOLDING);
        serve_screen(&fake, 0, false);
        fake.script(|s| {
            s.output_name = Some("HEADLESS-1");
            s.heads.push(head("HEADLESS-1", 0, 0));
        });
        let _first = acquire(&fake, MODE, false);
        serve_screen(&fake, 1, false);
        fake.script(|s| s.output_name = Some("HEADLESS-2"));
        let _second = acquire(&fake, MODE, false);
        let (made, group) = {
            let es = reg().entries.lock().unwrap();
            (es[1].generation, es[1].group())
        };
        let device = crate::policy::fp_hex(Some([1; 32])).unwrap();
        let recorded = || {
            let record = crate::identity::arranged().lock().unwrap();
            record.get("HEADLESS-1,HEADLESS-2", &device).is_some()
        };
        assert!(!recorded());
        let mut vd = fake.boxed();
        arrange_again(&mut *vd, made);
        assert_eq!(arrange::carried(&group), Some(made));

        fake.script(|s| s.heads.push(head("HEADLESS-2", 1920, 0)));
        arrange_again(&mut *vd, made);
        assert!(recorded());
        let mut heads = Vec::new();
        fake.script(|s| heads = s.heads.iter().map(|h| (h.x, h.y)).collect());
        assert_eq!(heads, [(0, 0), (0, 1080)]);
    });
}

/// A desktop compositor restart drains a display a joiner shares. When the joiner's session
/// rebuilds first, it finds nothing to join and makes a display of its own, and the owner's
/// session then makes another: two displays where there was one. An accident: the join the
/// operator chose holds only while the owner's display stands.
#[test]
fn a_compositor_restart_under_a_joined_display() {
    in_child("a_compositor_restart_under_a_joined_display", &[], || {
        let owner = FakeDisplay::new("kwin");
        owner.script(|s| s.output_name = Some("Virtual-1"));
        let owned = acquire(&owner, MODE, false);
        let joiner = FakeDisplay::new("kwin");
        joiner.script(|s| s.join_live = true);
        let joined = acquire(&joiner, MODE, false);
        assert_eq!(joined.pool_gen, owned.pool_gen);

        crate::session::bump_session_epoch();
        registry::invalidate_backend("kwin");
        assert!(pool().is_empty());
        drop((owned, joined));
        joiner.take_calls();
        let _joiner = acquire(&joiner, MODE, false);
        assert!(joiner.take_calls().contains(&Call::Create(MODE)));
        let _owner = acquire(&owner, MODE, false);
        let active = ("kwin", lifecycle::State::Active { refs: 1 });
        assert_eq!(pool(), [active, active]);
    });
}

/// A mode switch between a config reload and the reaper's tick. The new display's own pass
/// restores, since the reload is pending: the display that stays goes back to its recorded place,
/// and the new one takes the place the reload left the replaced one at, read live. Both land on
/// the origin. An accident: a restore means the replaced display's recorded place.
#[test]
fn a_mode_switch_during_a_pending_reload() {
    in_child("a_mode_switch_during_a_pending_reload", KEPT, || {
        let (fake, [_stays, leaves]) = sway_two_in_a_row();
        let leaving = leaves.pool_gen.expect("pooled");
        swapped_by_a_reload(&fake);
        registry::reloaded("wlroots");
        fake.script(|s| {
            s.output_name = Some("HEADLESS-c");
            let c = head("HEADLESS-c", 3840, 0);
            s.heads.push(crate::monitors::PhysicalMonitor {
                width: SMALL.width,
                height: SMALL.height,
                ..c
            });
        });
        let quit = Arc::new(AtomicBool::new(false));
        let _new = registry::acquire(
            &mut fake.boxed(),
            SMALL,
            None,
            crate::Glass::default(),
            quit,
            Some(leaving),
        )
        .expect("create");
        drop(leaves);
        registry::retire(leaving);
        assert_eq!(places(), [(0, 0), (0, 0)]);
    });
}

/// A config reload lights a monitor `topology: exclusive` switched off, while the group holds
/// only kept displays. The reaper's pass switches it off again, with nobody streaming. Wanted: a
/// group with an exclusive member keeps the monitors off until it empties, kept members included.
#[test]
fn a_reload_with_only_kept_displays() {
    in_child("a_reload_with_only_kept_displays", KEPT, || {
        let fake = FakeDisplay::new("wlroots");
        fake.serve_by_name();
        fake.script(|s| {
            s.placing = crate::fake::HOLDING;
            s.output_name = Some("HEADLESS-a");
            s.heads.push(head("HEADLESS-a", 0, 0));
            let monitor = head("DP-1", 1920, 0);
            s.heads.push(crate::monitors::PhysicalMonitor {
                managed: false,
                ..monitor
            });
            s.undo = Some(Undo::EnableHeads {
                heads: vec![Head {
                    name: "DP-1".into(),
                    mode: None,
                    at: None,
                    asleep: false,
                }],
            });
        });
        drop(acquire(&fake, MODE, false));
        assert!(matches!(
            pool().as_slice(),
            [("wlroots", lifecycle::State::Lingering { .. })]
        ));
        fake.take_calls();
        registry::reloaded("wlroots");
        arrange::recheck();
        let off = |c: &Call| matches!(c, Call::DisableHead(_));
        let calls: Vec<Call> = fake.take_calls().into_iter().filter(off).collect();
        assert_eq!(calls, [Call::DisableHead("DP-1".into())]);
    });
}

/// A switch to Game Mode drains the desktop's displays. Only a live display keeps its device's
/// identity slot out of the least-recently-used pick, so with every slot taken, a device that
/// connects meanwhile takes the slot of the device in Game Mode, and that device comes back on
/// another slot: the desktop's saved setup for its display no longer applies. An accident, met
/// only with all fifteen slots taken.
#[test]
fn a_device_back_from_game_mode_and_its_slot() {
    in_child("a_device_back_from_game_mode_and_its_slot", &[], || {
        let first = owned_by(1);
        assert_eq!(first.last_identity_slot(), Some(1));
        let shown = acquire(&first, MODE, false);
        for n in 2..=15 {
            owned_by(n);
        }
        crate::session::bump_session_epoch();
        registry::invalidate_backend("kwin");
        drop(shown);

        let other = owned_by(16);
        assert_eq!(other.last_identity_slot(), Some(1));
        let _other = acquire(&other, MODE, false);
        let back = owned_by(1);
        assert_eq!(back.last_identity_slot(), Some(2));
    });
}

/// A kept display a resize moved to another mode is reported at the rate the session asked for.
/// The rate its create reported is dropped and `resize_kept` answers no rate, so a gamescope
/// that runs whole hertz, asked for 59.94, is reported at 59.94. An accident: the capture is
/// told a rate the compositor does not run.
#[test]
fn a_resized_kept_display_and_its_rate() {
    in_child("a_resized_kept_display_and_its_rate", KEPT, || {
        let fake = spawning("gamescope");
        fake.script(|s| {
            s.can_resize = true;
            s.resizes = true;
            s.refresh_mhz = Some(60_000);
        });
        let fractional = Mode {
            refresh_mhz: 59_940,
            ..SMALL
        };
        assert!(registry::park(&mut fake.boxed(), MODE).expect("park"));
        let out = acquire(&fake, MODE, false);
        assert_eq!(
            out.refresh_mhz,
            Some(60_000),
            "the rate its create reported"
        );
        drop(out);
        let out = acquire(&fake, fractional, false);
        assert!(fake.calls().contains(&Call::ResizeKept(None, fractional)));
        assert_eq!(out.refresh_mhz, Some(59_940));
    });
}

/// A display moves to another mode with its session on it, and the pool knows it at that mode.
/// One that refuses stays at its mode, and so does one that another session is on.
#[test]
fn a_streamed_display_moves_in_place() {
    in_child("a_streamed_display_moves_in_place", KEPT, || {
        let fake = spawning("gamescope");
        fake.script(|s| {
            s.resizes = true;
            s.output_name = Some("Virtual-1");
        });
        let out = acquire(&fake, MODE, false);
        let mut vd = fake.boxed();
        fake.take_calls();
        let mut resize =
            |mode| registry::resize_live(&mut *vd, out.pool_gen, mode, None, Default::default());
        assert_eq!(resize(SMALL), Some(SMALL.millihz()));
        assert_eq!(fake.take_calls(), [Call::ResizeKept(None, SMALL)]);
        assert_eq!(modes(), [SMALL]);

        fake.script(|s| s.resizes = false);
        assert_eq!(resize(MODE), None);
        assert_eq!(modes(), [SMALL], "refused");

        fake.script(|s| s.resizes = true);
        let other = out.pool_gen.and_then(registry::hold);
        assert!(other.is_some());
        assert_eq!(resize(MODE), None);
        assert_eq!(modes(), [SMALL], "another session is on it");
    });
}

/// A hold beside the owner's creates nothing and keeps the display up while it lasts, then ends
/// it at once whatever the linger. A display that no session uses, or that is gone, is not held.
#[test]
fn a_hold_beside_the_owners_creates_nothing_and_keeps_nothing() {
    let name = "a_hold_beside_the_owners_creates_nothing_and_keeps_nothing";
    in_child(name, KEPT, || {
        let fake = FakeDisplay::new("kwin");
        fake.script(|s| s.output_name = Some("Virtual-1"));
        let owner = acquire(&fake, QHD, false);
        let generation = owner.pool_gen.expect("pooled");
        fake.take_calls();

        let (held, output) = registry::hold(generation).expect("in use");
        assert_eq!(output, "Virtual-1");
        assert_eq!(held.preferred_mode, Some((2560, 1440, 60)));
        assert_eq!(fake.take_calls(), [], "a hold asks the backend nothing");
        drop(held);
        assert!(matches!(pool()[..], [(_, lifecycle::State::Active { .. })]));

        let (held, _) = registry::hold(generation).expect("in use");
        drop(owner);
        assert!(matches!(pool()[..], [(_, lifecycle::State::Active { .. })]));
        drop(held);
        assert!(pool().is_empty(), "it ended with its last hold");
        assert!(registry::hold(generation).is_none(), "gone");

        let idle = acquire(&fake, QHD, false);
        let generation = idle.pool_gen.expect("pooled");
        drop(idle);
        assert_eq!(pool().len(), 1, "kept for its device");
        assert!(registry::hold(generation).is_none(), "in no use");
    });
}

/// At the display limit an output that is no display of the host's own takes no room: another
/// device's kept display stays, and the output comes. One the host creates takes its place.
#[test]
fn an_external_output_evicts_no_kept_display() {
    let name = "an_external_output_evicts_no_kept_display";
    in_child(name, &[], || {
        std::fs::write(
            pf_paths::config_dir().join("display-settings.json"),
            br#"{"keep_alive":{"mode":"duration","seconds":60},"max_displays":1}"#,
        )
        .unwrap();
        let kept = acquire(&FakeDisplay::new("kwin"), QHD, false).pool_gen;
        assert!(
            kept.is_some_and(|g| registry::hold(g).is_none()),
            "kept, in no use"
        );
        let external = FakeDisplay::new("gamescope");
        external.script(|s| s.ownership = crate::DisplayOwnership::External);
        let out = acquire(&external, UHD, false);
        assert_eq!(out.pool_gen, None);
        assert_eq!(modes(), [QHD], "the kept display stays");
        drop(out);
        assert_eq!(modes(), [QHD]);
        let _own = acquire(&FakeDisplay::new("gamescope"), UHD, false);
        assert_eq!(modes(), [UHD], "one of the host's own evicts it");
    });
}
