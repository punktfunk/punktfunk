//! A person's row while its person has a login at the desk ([`desk`]), through the service. A
//! test that opens the login writes under `/run` and hands the fake host's port to the person,
//! so it needs root.

use super::*;

/// The device's ask to take a desktop over.
const TAKE_OVER: bool = true;

const UNIT: &str = include_str!("../../../../../../scripts/punktfunk-seat-desk@.service");

/// Held by each test that starts a host at the desk: every rig's row has the same port.
static DESK: Mutex<()> = Mutex::new(());

/// A rig whose person has a login at the desk.
fn at_the_desk(locked: bool) -> Rig {
    let rig = rig();
    rig.machine.at_desk.store(true, Ordering::SeqCst);
    rig.login(locked, false);
    rig
}

impl Rig {
    fn login(&self, locked: bool, behind: bool) {
        self.machine.locked.store(locked, Ordering::SeqCst);
        self.machine.behind.store(behind, Ordering::SeqCst);
    }

    /// How `device` fares: whether it started the row, or the code that refused it.
    fn dial(&self, n: u8, proof: Proof, take_over: bool) -> Result<bool, String> {
        let command = Command::Unlock {
            id: self.seat.id.clone(),
            device: device(n),
            proof,
            take_over,
        };
        match self.ask(command) {
            Ok(CommandResult::Unlocked { started, .. }) => Ok(started),
            Ok(other) => panic!("{other:?}"),
            Err(error) => Err(code(&error).to_owned()),
        }
    }

    /// How often the row's host at the desk was asked to start or to stop.
    fn asked_desk(&self, verb: &str) -> usize {
        let line = format!(
            "systemctl --user {verb} punktfunk-seat-desk@{}.service",
            self.seat.id
        );
        fake::calls().iter().filter(|c| c.ends_with(&line)).count()
    }

    /// What the host at the desk writes once it lifted the lock screen of `session`.
    fn mark(&self, session: &str) {
        let dir = self.runtime();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(pf_paths::seat::DESK_LIFTED), session).unwrap();
    }

    fn runtime(&self) -> PathBuf {
        format!("/run/user/1500/punktfunk-seat-desk-{}", self.seat.id).into()
    }

    fn row(&self) -> RuntimeState {
        let list = self.ask(Command::List).unwrap();
        let CommandResult::List { seats } = list else {
            panic!("{list:?}");
        };
        let row = seats.into_iter().find(|s| s.id == self.seat.id).unwrap();
        row.runtime.state
    }
}

fn refused(code: &str) -> Result<bool, String> {
    Err(code.to_owned())
}

/// Nothing opens the login without a proof, and a proof opens neither an unlocked desktop unasked
/// nor one behind another user. A plain start, which no device asked for, never opens it.
#[test]
fn a_login_at_the_desk_stays_closed() {
    let rig = at_the_desk(true);
    assert_eq!(
        rig.dial(1, Proof::None, TAKE_OVER),
        refused("unlock_required")
    );
    let id = rig.seat.id.clone();
    assert_eq!(
        code(&rig.ask(Command::Start { id }).unwrap_err()),
        "unlock_required"
    );
    let started = rig.service.backend().linux.start(&rig.seat);
    assert_eq!(started.unwrap_err().code, "account_at_desk");

    for (locked, behind, take_over) in [
        (false, false, false),
        (false, true, TAKE_OVER),
        (true, true, TAKE_OVER),
    ] {
        rig.login(locked, behind);
        let answer = rig.dial(1, password(true, None), take_over);
        assert_eq!(answer, refused("account_at_desk"), "{locked} {behind}");
    }
    assert!(rig.devices().is_empty());
    assert_eq!(rig.asked_desk("start"), 0);
    let row = rig.service.ledger().seat(&rig.seat.id).cloned().unwrap();
    assert_eq!(row.runtime, RuntimeStatus::stopped(), "nothing failed");
}

/// A login left locked opens on a proof, an unlocked one also needs the ask. The seat's own
/// session never starts. The host's environment is the person's alone to read, holds the row's
/// token, and goes with the host, which `stop` ends. The login stays.
#[test]
#[ignore = "needs root: writes the host's environment under /run/punktfunk"]
fn a_proof_opens_a_login_at_the_desk() {
    let _alone = DESK.lock().unwrap_or_else(|e| e.into_inner());
    for (locked, take_over) in [(true, false), (false, TAKE_OVER)] {
        let rig = at_the_desk(locked);
        assert_eq!(rig.dial(1, password(false, None), take_over), Ok(true));
        assert_eq!(
            (rig.asked_desk("start"), rig.row()),
            (1, RuntimeState::Running)
        );
        assert_eq!(rig.on_seat(), [1]);
        let served = rig.service.backend().linux.running_account(1500);
        assert_eq!(
            served.as_deref(),
            Some("jdoe"),
            "the pad broker serves them"
        );

        let env = desk::env_path(&rig.seat.id);
        let meta = std::fs::metadata(&env).unwrap();
        assert_eq!((meta.uid(), meta.mode() & 0o7777), (1500, 0o400));
        let folder = std::fs::metadata(env.parent().unwrap()).unwrap();
        assert_eq!(
            (folder.uid(), folder.mode() & 0o022),
            (0, 0),
            "root's alone"
        );
        let text = std::fs::read_to_string(&env).unwrap();
        assert!(text.contains("PUNKTFUNK_SEAT_OWN_ACCOUNT=\"1\""), "{text}");
        assert!(text.contains("PUNKTFUNK_MGMT_TOKEN="), "{text}");
        assert!(!session::env_path("jdoe").exists(), "the seat's own file");

        rig.stop();
        assert_eq!(
            (rig.asked_desk("stop"), rig.row()),
            (1, RuntimeState::Stopped)
        );
        assert!(!env.exists());
        assert!(rig.on_seat().is_empty(), "every device proves itself again");
        let calls = fake::calls();
        let ours = |c: &&String| c.starts_with("systemctl start") || c.contains("terminate");
        assert_eq!(calls.iter().find(ours), None);
    }
}

/// While the host at the desk runs, its person's controllers are theirs, in the same udev lines as
/// in their own session. They are nobody's before and after. The file counts only for the person
/// whose row names it, and only as that person's own regular file.
#[test]
#[ignore = "needs root: writes the host's environment under /run/punktfunk"]
fn a_person_at_the_desk_gets_their_controllers() {
    let _alone = DESK.lock().unwrap_or_else(|e| e.into_inner());
    let rig = at_the_desk(true);
    let ledger = rig.temp.path().join("ledger");
    let lines = |account: &str, uid: u32| {
        let user = format!("{account}:x:{uid}:{uid}:Jane:/home/{account}:/bin/bash");
        let user = accounts::parse_passwd(&user).unwrap();
        node_owner::lines_of(account, &user, &ledger)
    };
    assert_eq!(lines("jdoe", 1500), None, "no host yet");
    assert_eq!(rig.dial(1, password(false, None), false), Ok(true));
    let theirs = Some(node_owner::lines("jdoe", 1500));
    assert_eq!(lines("jdoe", 1500), theirs);
    assert_eq!(lines("jdoe", 1600), None, "the name is another user's now");
    assert_eq!(lines("bob", 1500), None, "another account of that user");
    assert_eq!(lines("bob", 1600), None, "another person");

    let env = desk::env_path(&rig.seat.id);
    let give =
        |file: &std::path::Path, uid| std::os::unix::fs::chown(file, Some(uid), None).unwrap();
    for uid in [0, 1600] {
        give(&env, uid);
        assert_eq!(lines("jdoe", 1500), None, "the file is user {uid}'s");
        assert_eq!(lines("bob", 1600), None, "no row of theirs names it");
    }
    give(&env, 1500);
    assert_eq!(lines("jdoe", 1500), theirs);

    // A made seat's row names no person, whoever owns a file by its id.
    let made = desk::env_path(&rig.made.id);
    std::fs::write(&made, "").unwrap();
    give(&made, 1700);
    let account = rig.made.account.as_str();
    assert_eq!(lines(account, 1700), None, "a made seat's file");

    // A link to a file that is the person's own isn't the file.
    std::fs::rename(&env, &made).unwrap();
    std::os::unix::fs::symlink(&made, &env).unwrap();
    assert_eq!(lines("jdoe", 1500), None, "a link");
    std::fs::rename(&made, &env).unwrap();
    assert_eq!(lines("jdoe", 1500), theirs);

    rig.stop();
    assert_eq!(lines("jdoe", 1500), None, "the host is gone");
}

/// udev runs its rules on a lent controller as its record appears, and gives it only to a person
/// whose host's environment is there. So the environment comes first.
#[test]
#[ignore = "needs root: writes the host's environment under /run/punktfunk"]
fn a_lent_controller_follows_the_host_s_environment() {
    let _alone = DESK.lock().unwrap_or_else(|e| e.into_inner());
    // The token's owner is looked up before the environment is written. The wait there tells the
    // times of what is written before it and after it apart.
    let slow: Getent = |args| match args {
        ["passwd", "jdoe"] => (0, "jdoe:x:1500:1500:Jane:/home/jdoe:/bin/bash\n".into()),
        ["passwd", "punktfunk"] => {
            std::thread::sleep(std::time::Duration::from_millis(50));
            (2, String::new())
        }
        _ => (2, String::new()),
    };
    let rig = rig_for("jdoe", 1500, Some(slow));
    rig.machine.at_desk.store(true, Ordering::SeqCst);
    rig.login(true, false);
    let mut seat = rig.seat.clone();
    let key = "usb-054c-0ce6-s-A1B2";
    let pad = serde_json::json!({ "key": key, "name": "DualSense" });
    seat.lent = vec![serde_json::from_value(pad).unwrap()];
    let ask = Opening {
        proved: true,
        password: None,
        take_over: false,
    };
    let linux = &rig.service.backend().linux;
    linux.open(&seat, ask).unwrap();
    let written = |file: &std::path::Path| std::fs::metadata(file).unwrap().modified().unwrap();
    let record = rig.state().join("run/punktfunk/pads/lent").join(key);
    assert_eq!(std::fs::read_to_string(&record).unwrap(), "jdoe\n");
    assert!(written(&desk::env_path(&seat.id)) <= written(&record));
    linux.stop(&seat).unwrap();
}

/// While the host at the desk runs, each device meets the login as it is now. An unlocked one
/// lets nobody back without the ask, a fresh proof included. A device that isn't on the seat's
/// list proves itself first.
#[test]
#[ignore = "needs root: writes the host's environment under /run/punktfunk"]
fn a_device_that_comes_back_meets_the_login_as_it_is_now() {
    let _alone = DESK.lock().unwrap_or_else(|e| e.into_inner());
    let rig = at_the_desk(true);
    rig.dial(1, password(false, None), false).unwrap();

    rig.login(false, false);
    assert_eq!(rig.dial(1, Proof::None, false), refused("account_at_desk"));
    assert_eq!(rig.dial(1, Proof::None, TAKE_OVER), Ok(false));
    assert_eq!(
        rig.dial(2, Proof::None, TAKE_OVER),
        refused("unlock_required")
    );
    let proof = || password(false, None);
    assert_eq!(rig.dial(2, proof(), false), refused("account_at_desk"));
    assert_eq!(rig.on_seat(), [1], "a refused device is not let on");
    assert_eq!(rig.dial(2, proof(), TAKE_OVER), Ok(false));

    rig.login(true, false);
    assert_eq!(rig.dial(1, Proof::None, false), Ok(false));
    rig.login(true, true);
    assert_eq!(
        rig.dial(1, Proof::None, TAKE_OVER),
        refused("account_at_desk")
    );
    assert_eq!(rig.asked_desk("start"), 1);
    rig.stop();
}

/// A lock screen that the host itself lifted counts as up until the host puts it back: only its
/// own mark, for the login that is there, and only while the host runs.
#[test]
#[ignore = "needs root: writes the host's environment under /run/punktfunk"]
fn a_lock_the_host_lifted_counts_as_locked_while_it_streams() {
    let _alone = DESK.lock().unwrap_or_else(|e| e.into_inner());
    let rig = at_the_desk(true);
    rig.dial(1, password(true, None), false).unwrap();
    rig.login(false, false);
    let back = || rig.dial(1, Proof::None, false);
    assert_eq!(back(), refused("account_at_desk"), "found unlocked");
    rig.mark("7");
    assert_eq!(back(), Ok(false), "the host lifted it");
    rig.login(false, true);
    assert_eq!(back(), refused("account_at_desk"), "another user's turn");
    rig.login(false, false);
    rig.mark("8");
    assert_eq!(back(), refused("account_at_desk"), "another login's mark");
    std::fs::remove_file(rig.runtime().join(pf_paths::seat::DESK_LIFTED)).unwrap();
    assert_eq!(back(), refused("account_at_desk"), "the lock went back up");

    // A mark that is left behind opens nothing once the host is gone.
    rig.mark("7");
    rig.stop();
    let cold = rig.dial(1, password(true, None), false);
    std::fs::remove_dir_all(rig.runtime()).unwrap();
    assert_eq!(cold, refused("account_at_desk"));
}

/// The host at the desk ends with the login, and its environment goes with it, also when the host
/// ended by itself or ended while the supervisor was down. Each time the devices prove themselves
/// again, one that stays signed in too.
#[test]
#[ignore = "needs root: writes the host's environment under /run/punktfunk"]
fn a_host_at_the_desk_ends_with_the_login() {
    let _alone = DESK.lock().unwrap_or_else(|e| e.into_inner());
    let rig = at_the_desk(true);
    let env = desk::env_path(&rig.seat.id);
    let open = || {
        assert_eq!(rig.dial(1, password(true, None), false), Ok(true));
        assert!(env.exists());
    };
    let over = |what: &str| {
        assert!(!env.exists(), "{what}");
        assert!(rig.machine.desk_host.lock().unwrap().is_none(), "{what}");
        assert_eq!(
            rig.dial(1, Proof::None, TAKE_OVER),
            refused("unlock_required"),
            "{what}"
        );
    };
    let tick = || yield_to_the_desk(rig.inner(), &rig.seat);

    open();
    tick();
    assert!(env.exists(), "a login that is there keeps its host");
    rig.machine.at_desk.store(false, Ordering::SeqCst);
    tick();
    rig.machine.at_desk.store(true, Ordering::SeqCst);
    over("the login ended");

    open();
    *rig.machine.desk_host.lock().unwrap() = None;
    tick();
    over("the sync thread saw the host end");

    open();
    *rig.machine.desk_host.lock().unwrap() = None;
    assert_eq!(rig.row(), RuntimeState::Stopped);
    over("a list saw the host end");

    open();
    *rig.machine.desk_host.lock().unwrap() = None;
    let linux = &rig.service.backend().linux;
    linux.clear_ended_desks(&rig.service.ledger());
    over("the supervisor started after the host ended");
}

/// A start for a proof ends a host at the desk that answers nothing. The unit locks the login
/// before systemd starts the next host, and the wait outlasts that. The row keeps its token, so
/// the unit is not started again. A start without a proof ends nothing.
#[test]
#[ignore = "needs root: writes the host's environment under /run/punktfunk"]
fn a_silent_host_at_the_desk_is_restarted_behind_the_lock() {
    let _alone = DESK.lock().unwrap_or_else(|e| e.into_inner());
    let rig = at_the_desk(true);
    rig.dial(1, password(true, None), false).unwrap();
    let env = std::fs::read(desk::env_path(&rig.seat.id)).unwrap();
    let linux = &rig.service.backend().linux;
    linux.startup_over();
    rig.login(false, false);
    rig.mark("7");

    assert!(linux.start(&rig.seat).is_err());
    let kills = || rig.asked_desk("kill --kill-who=main --signal=KILL");
    assert_eq!(kills(), 0);

    let ask = Opening {
        proved: true,
        ..Opening::default()
    };
    let started = linux.open(&rig.seat, ask);
    std::fs::remove_dir_all(rig.runtime()).unwrap();
    assert_eq!(started.unwrap(), RuntimeStatus::running());
    assert_eq!((kills(), rig.asked_desk("start")), (1, 1));
    assert!(rig.machine.locked.load(Ordering::SeqCst));
    assert_eq!(
        std::fs::read(desk::env_path(&rig.seat.id)).unwrap(),
        env,
        "the next host reads the same environment"
    );
    rig.stop();
}

/// A device let onto a host at the desk that answers nothing has it restarted, with a proof or
/// without one. What the desk allows is read again once the next host runs: another user may be
/// in front by then. A device that the desk refuses ends nothing.
#[test]
#[ignore = "needs root: writes the host's environment under /run/punktfunk"]
fn a_device_let_on_at_the_desk_restarts_a_silent_host() {
    let _alone = DESK.lock().unwrap_or_else(|e| e.into_inner());
    let rig = at_the_desk(true);
    rig.dial(1, password(true, None), false).unwrap();
    rig.service.backend().linux.startup_over();
    let kills = || rig.asked_desk("kill --kill-who=main --signal=KILL");

    rig.login(false, false);
    assert_eq!(rig.dial(1, Proof::None, false), refused("account_at_desk"));
    let proof = || password(false, None);
    assert_eq!(rig.dial(2, proof(), false), refused("account_at_desk"));
    assert_eq!(
        rig.dial(2, Proof::None, TAKE_OVER),
        refused("unlock_required")
    );
    assert_eq!(kills(), 0);

    rig.mark("7");
    assert_eq!(rig.dial(1, Proof::None, false), Ok(false));
    assert_eq!(kills(), 1);
    assert_eq!(rig.dial(2, proof(), false), Ok(false));
    assert_eq!(kills(), 2);

    rig.login(false, false);
    let machine = Arc::clone(&rig.machine);
    let turn = std::thread::spawn(move || {
        // The unit locks the login as it restarts the host.
        while !machine.locked.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
        machine.behind.store(true, Ordering::SeqCst);
    });
    let behind = rig.dial(1, Proof::None, false);
    turn.join().unwrap();
    std::fs::remove_dir_all(rig.runtime()).unwrap();
    assert_eq!((behind, kills()), (refused("account_at_desk"), 3));
    assert_eq!(rig.asked_desk("start"), 1);
    rig.stop();
}

/// A list read while the login has no host records the row as starting. A device that waits for
/// the next host still gets a running row, whether it was admitted before or just proved itself.
#[test]
#[ignore = "needs root: writes the host's environment under /run/punktfunk"]
fn a_device_that_waited_for_the_next_host_gets_a_running_row() {
    let _alone = DESK.lock().unwrap_or_else(|e| e.into_inner());
    let rig = at_the_desk(true);
    rig.dial(1, password(true, None), false).unwrap();
    rig.service.backend().linux.startup_over();
    for (restarts, proof) in [(1, Proof::None), (2, password(false, None))] {
        *rig.machine.desk_host.lock().unwrap() = None;
        rig.machine.desk_restarts.store(true, Ordering::SeqCst);
        assert_eq!(rig.row(), RuntimeState::Starting);
        let (seat, started) = rig.unlock(&device(1), proof).unwrap();
        assert_eq!(
            (seat.runtime.state, started),
            (RuntimeState::Running, false)
        );
        let kills = rig.asked_desk("kill --kill-who=main --signal=KILL");
        assert_eq!(kills, restarts);
    }
    rig.stop();
}

/// The desktop turns the monitors on as soon as its host is killed. So the login that the host's
/// mark names is seen locked first, and only that one. A desktop that hangs keeps no host.
#[test]
#[ignore = "needs root: writes the host's mark under /run/user"]
fn a_silent_host_is_killed_behind_the_lock_screen() {
    let _alone = DESK.lock().unwrap_or_else(|e| e.into_inner());
    let rig = at_the_desk(true);
    let end = |mark: &str, hangs| {
        rig.login(false, false);
        rig.machine.hangs.store(hangs, Ordering::SeqCst);
        rig.mark(mark);
        let from = fake::calls().len();
        silent_host::end_desk_host(&rig.seat, &desk::unit(&rig.seat.id)).unwrap();
        let calls = fake::calls().split_off(from);
        let kill = calls.iter().position(|c| c.contains("--signal=KILL"));
        assert_eq!(kill, Some(calls.len() - 1), "{calls:?}");
        // What was asked of logind to lock, and how often the login was looked at from then on.
        let asked = calls.iter().position(|c| c.contains("lock-session"))?;
        let looks = calls[asked..].iter().filter(|c| c.contains("show-session"));
        let locked = rig.machine.locked.load(Ordering::SeqCst);
        Some((calls[asked].clone(), looks.count(), locked))
    };
    let seven = "loginctl lock-session 7".to_owned();
    assert_eq!(end("7\n", false), Some((seven.clone(), 1, true)));
    let (asked, looks, locked) = end("7\n", true).unwrap();
    assert!(asked == seven && looks > 1 && !locked, "{looks} looks");
    for other in ["8", "--host=elsewhere", ""] {
        assert_eq!(end(other, false), None, "{other:?}");
    }
    std::fs::remove_dir_all(rig.runtime()).unwrap();
}

/// A silent host of the person's own session is restarted for a device that is admitted or just
/// proved itself, once for each. Any other device ends nothing.
#[test]
#[ignore = "needs root: hands the host's port to the person"]
fn only_a_device_let_on_restarts_a_silent_host_of_the_own_session() {
    let _alone = DESK.lock().unwrap_or_else(|e| e.into_inner());
    let rig = rig();
    rig.dial(1, password(true, None), false).unwrap();
    let host = std::net::TcpListener::bind(("127.0.0.1", rig.seat.mgmt_port)).unwrap();
    std::os::unix::fs::fchown(&host, Some(1500), None).unwrap();
    *rig.machine.desk_host.lock().unwrap() = Some(host);
    rig.service.backend().linux.startup_over();
    let quits = || {
        let quit = "systemctl kill --kill-who=main --signal=QUIT punktfunk-seat@jdoe.service";
        fake::calls().iter().filter(|call| *call == quit).count()
    };

    assert_eq!(rig.dial(2, Proof::None, false), refused("unlock_required"));
    rig.machine.verdict("credential_wrong");
    let wrong = rig.dial(3, password(false, None), false);
    assert_eq!(wrong, refused("credential_wrong"));
    let start = Command::Start {
        id: rig.seat.id.clone(),
    };
    assert_eq!(code(&rig.ask(start).unwrap_err()), "unlock_required");
    assert_eq!(quits(), 0);

    rig.machine.verdict("ok");
    assert_eq!(rig.dial(1, Proof::None, false), Ok(false));
    assert_eq!(quits(), 1);
    assert_eq!(rig.dial(2, password(false, None), false), Ok(false));
    assert_eq!(quits(), 2);
    assert_eq!(rig.on_seat(), [1, 2]);
    assert_eq!(rig.machine.starts.load(Ordering::SeqCst), 1);
    let stop = "systemctl stop punktfunk-seat@jdoe.service".to_owned();
    assert!(!fake::calls().contains(&stop), "the session goes on");
}

/// The seat's own session never runs beside the login: it ends, and the device gets the login.
#[test]
#[ignore = "needs root: writes the host's environment under /run/punktfunk"]
fn a_login_at_the_desk_replaces_the_seat_s_own_session() {
    let _alone = DESK.lock().unwrap_or_else(|e| e.into_inner());
    let rig = at_the_desk(true);
    rig.machine.at_desk.store(false, Ordering::SeqCst);
    rig.dial(1, password(true, None), false).unwrap();
    assert!(
        rig.machine.active.load(Ordering::SeqCst),
        "their own session"
    );
    rig.machine.at_desk.store(true, Ordering::SeqCst);
    yield_to_the_desk(rig.inner(), &rig.seat);
    let stop = "systemctl stop punktfunk-seat@jdoe.service".to_owned();
    assert!(fake::calls().contains(&stop));
    rig.machine.active.store(false, Ordering::SeqCst);
    assert_eq!(rig.dial(1, Proof::None, false), refused("unlock_required"));
    assert_eq!(rig.dial(1, password(true, None), false), Ok(true));
    assert_eq!(rig.asked_desk("start"), 1);
    rig.stop();
}

/// The packaged unit runs the host with the environment that the supervisor writes and keeps the
/// mark where the supervisor reads it. Nothing enables it.
#[test]
fn the_unit_reads_what_the_supervisor_writes() {
    let id = SeatId::random();
    assert_eq!(desk::unit(&id), format!("punktfunk-seat-desk@{id}.service"));
    let env = desk::env_path(&id).display().to_string();
    for line in [
        format!("EnvironmentFile={env}"),
        format!("RuntimeDirectory=punktfunk-seat-desk-{id}"),
        "RuntimeDirectoryMode=0700".into(),
        "Environment=PUNKTFUNK_SEAT_DESK=1".into(),
        "ExecStart=/usr/bin/punktfunk-host serve".into(),
        "Restart=on-failure".into(),
    ] {
        let line = line.replace(id.as_str(), "%i");
        assert!(UNIT.lines().any(|l| l == line), "{line}");
    }
    assert!(!UNIT.contains("[Install]"));
    assert!(
        !UNIT.contains("RuntimeDirectoryPreserve"),
        "a mark goes with its host"
    );
}

/// Behind a killed host the unit locks the login that its mark names, and no other. A host that
/// put the lock screen back left no mark, so then the unit asks for nothing.
#[test]
fn the_unit_locks_behind_a_killed_host() {
    let temp = tempfile::tempdir().unwrap();
    let asked = temp.path().join("asked");
    let program = temp.path().join("loginctl");
    let script = format!("#!/bin/sh\necho \"$@\" >> {}\n", asked.display());
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let command = UNIT
        .lines()
        .find_map(|l| {
            l.strip_prefix("ExecStopPost=-/bin/sh -c '")?
                .strip_suffix('\'')
        })
        .filter(|command| command.contains(pf_paths::seat::DESK_LIFTED))
        .unwrap()
        .replace("$$", "$");
    let path = format!("{}:/usr/bin:/bin", temp.path().display());
    let stopped = || {
        std::process::Command::new("/bin/sh")
            .args(["-c", &command])
            .env("PATH", &path)
            .env("RUNTIME_DIRECTORY", temp.path())
            .status()
            .unwrap();
        std::fs::read_to_string(&asked).unwrap_or_default()
    };
    assert_eq!(stopped(), "");
    std::fs::write(temp.path().join(pf_paths::seat::DESK_LIFTED), "7\n").unwrap();
    assert_eq!(stopped(), "lock-session 7\n");
}
