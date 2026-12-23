use super::files::Limits;
use super::*;
use punktfunk_core::abr::record::{read, Record};
use punktfunk_core::quic::v2::report::{Arrival, FrameTime};
use std::path::{Path, PathBuf};

const ROOMY: Limits = Limits {
    file: 1 << 20,
    device: 1 << 24,
    all: 1 << 26,
};

fn store(root: &Path, limits: Limits) -> Store {
    Store {
        root: root.join("abr"),
        limits,
    }
}

/// The files of `device`, oldest first.
fn files(store: &Store, device: &str) -> Vec<PathBuf> {
    let folder = std::fs::read_dir(store.root.join(device)).unwrap();
    let mut files: Vec<_> = folder.map(|f| f.unwrap().path()).collect();
    files.sort();
    files
}

fn records(store: &Store, device: &str) -> Vec<Record> {
    let files = files(store, device);
    files
        .iter()
        .map(|f| read(&std::fs::read(f).unwrap()).unwrap())
        .collect()
}

/// A session of `device` on a queue of its own, and that queue's other end.
fn begin(device: &str, queue: usize) -> (Recorder, Receiver<Fact>) {
    let (tx, facts) = sync_channel(queue);
    let config = Config {
        width: 1920,
        height: 1080,
        refresh_mhz: 60_000,
        ..Config::default()
    };
    let recorder = Recorder::on(tx, device, config, (20_000, AskedBy::Host)).unwrap();
    (recorder, facts)
}

fn send(recorder: &Recorder, index: u32) {
    let mut hand_off = HandOff {
        started: Some(Instant::now()),
        packets: 50,
        ..HandOff::default()
    };
    hand_off.runs.add(false, (0, 40), 65_000, 0);
    recorder.sent(
        &hand_off,
        Sent {
            index,
            ..Sent::default()
        },
    );
}

fn arrival(index: u32) -> report::Entry {
    report::Entry::Frame(Arrival {
        index,
        packets: Some(50),
        ..Arrival::default()
    })
}

fn time(index: u32) -> FrameTime {
    FrameTime {
        index,
        at_us: Some(1),
    }
}

#[test]
fn a_session_leaves_its_facts_in_order() {
    let tmp = tempfile::tempdir().unwrap();
    let store = store(tmp.path(), ROOMY);
    let (recorder, facts) = begin("abc", 64);
    let mode = punktfunk_core::Mode::exact(2560, 1440, 59_940);
    recorder.streams(mode, "hevc", "nvenc");
    // Told again after a rebuild that changed neither.
    recorder.streams(mode, "hevc", "nvenc");
    send(&recorder, 7);
    recorder.report(vec![arrival(7), report::Entry::HandedToDecoder(time(7))]);
    recorder.report(vec![arrival(7), report::Entry::PictureOut(time(7))]);
    recorder.rate(20_000, AskedBy::Client);
    recorder.rate(15_000, AskedBy::Client);
    drop(recorder);
    let mut host = Host::new(store);
    for fact in &facts {
        host.take(fact);
    }
    assert!(host.sessions.is_empty());

    let got = records(&host.store, "abc");
    assert_eq!(got.len(), 1);
    assert_eq!((got[0].skipped, got[0].cut_at, got[0].part), (0, None, 0));
    let mut entries = got[0].entries.iter().map(|(_, e)| e);
    let mut next = || entries.next().unwrap();
    assert!(matches!(next(), Entry::Config(c) if c.width == 1920 && c.encoder.is_empty()));
    let rate = |kbps, by| Entry::Rate { kbps, by };
    assert_eq!(*next(), rate(20_000, AskedBy::Host));
    assert!(matches!(next(), Entry::Config(c) if c.refresh_mhz == 59_940 && c.encoder == "nvenc"));
    assert!(matches!(next(), Entry::Sent(s) if s.index == 7 && s.bytes() == 65_000));
    assert!(matches!(next(), Entry::Arrival(a) if a.packets == Some(50)));
    assert_eq!(*next(), Entry::HandedToDecoder(time(7)));
    assert_eq!(*next(), Entry::PictureOut(time(7)));
    assert_eq!(*next(), rate(15_000, AskedBy::Client));
    assert_eq!(*next(), Entry::End);
    assert_eq!(entries.next(), None);
}

/// One session's facts never land in the other's file.
#[test]
fn two_sessions_share_the_queue() {
    let tmp = tempfile::tempdir().unwrap();
    let (queue, facts) = sync_channel(64);
    let begin = |device| {
        let config = Config::default();
        Recorder::on(queue.clone(), device, config, (1, AskedBy::Fixed)).unwrap()
    };
    let (a, b) = (begin("a"), begin("b"));
    send(&a, 1);
    send(&b, 2);
    a.report(vec![arrival(2)]);
    drop((a, b, begin));
    drop(queue);
    let host = Host::new(store(tmp.path(), ROOMY));
    let root = store(tmp.path(), ROOMY);
    host.run(&facts);
    for (device, index) in [("a", 1), ("b", 2)] {
        let got = records(&root, device).remove(0).entries;
        assert_eq!(got.len(), 4, "{got:?}");
        assert!(matches!(got[2].1, Entry::Sent(s) if s.index == index));
    }
}

#[test]
fn a_report_is_taken_once_and_only_for_a_frame_that_was_sent() {
    let mut frames = SentFrames::default();
    let takes = |frames: &mut SentFrames, e| frames.first_report(e).is_some();
    let handed = |i| report::Entry::HandedToDecoder(time(i));
    let picture = |i| report::Entry::PictureOut(time(i));
    frames.sent(5);
    assert!(takes(&mut frames, arrival(5)));
    assert!(!takes(&mut frames, arrival(5)), "a repeat");
    assert!(takes(&mut frames, picture(5)) && takes(&mut frames, handed(5)));
    assert!(!takes(&mut frames, handed(5)) && !takes(&mut frames, picture(5)));
    assert!(!takes(&mut frames, arrival(6)), "never sent");
    assert!(!takes(&mut frames, arrival(5 + SENT_KEPT as u32)));
    let train = report::Entry::Train(Arrival::default());
    frames.sent(0);
    assert!(!takes(&mut frames, train));

    // The table keeps the newest 4096 across the wrap of the index.
    let mut frames = SentFrames::default();
    let first = u32::MAX - 9;
    for i in 0..=SENT_KEPT as u32 {
        frames.sent(first.wrapping_add(i));
    }
    assert!(!takes(&mut frames, arrival(first)), "too old");
    for i in 1..=SENT_KEPT as u32 {
        assert!(takes(&mut frames, arrival(first.wrapping_add(i))));
    }
}

#[test]
fn a_full_queue_drops_facts_and_the_file_counts_them() {
    let tmp = tempfile::tempdir().unwrap();
    // The begin and the opening rate leave room for two.
    let (recorder, facts) = begin("abc", 4);
    for i in 0..10 {
        send(&recorder, i);
    }
    let mut host = Host::new(store(tmp.path(), ROOMY));
    while let Ok(fact) = facts.try_recv() {
        host.take(fact);
    }
    send(&recorder, 10);
    drop(recorder);
    host.run(&facts);
    let got = records(&store(tmp.path(), ROOMY), "abc").remove(0).entries;
    let missing: u32 = got
        .iter()
        .filter_map(|(_, e)| match e {
            Entry::Missing(n) => Some(*n),
            _ => None,
        })
        .sum();
    let sent = got.iter().filter(|(_, e)| matches!(e, Entry::Sent(_)));
    assert_eq!((missing, sent.count()), (8, 3));
}

fn last(store: &Store, device: &str) -> Entry {
    records(store, device).remove(0).entries.pop().unwrap().1
}

/// The drop returns although nothing takes from the full queue. The sweep ends the session, but
/// only once the facts it left in the queue are in its file.
#[test]
fn a_session_dropped_on_a_full_queue_ends_at_the_next_sweep() {
    let tmp = tempfile::tempdir().unwrap();
    let (recorder, facts) = begin("abc", 4);
    for i in 0..5 {
        send(&recorder, i);
    }
    drop(recorder);
    let mut host = Host::new(store(tmp.path(), ROOMY));
    host.take(facts.recv().unwrap());
    host.sweep();
    assert_eq!(host.sessions.len(), 1, "its facts are still queued");
    for fact in &facts {
        host.take(fact);
    }
    assert_eq!(host.sessions.len(), 1, "its end was lost");
    // A session that begins sweeps too.
    let (_next, begins) = begin("next", 4);
    host.take(begins.recv().unwrap());
    assert_eq!(host.sessions.len(), 1, "only the new one");
    let entries = records(&host.store, "abc").remove(0).entries;
    let sent = entries.iter().filter(|(_, e)| matches!(e, Entry::Sent(_)));
    assert_eq!(sent.count(), 2);
    let missing = entries.iter().filter(|(_, e)| *e == Entry::Missing(3));
    assert_eq!(missing.count(), 1);
    assert_eq!(last(&host.store, "abc"), Entry::End);
}

/// The sweep comes with another session's facts never a second apart, and puts that session's
/// file on disk too.
#[test]
fn a_busy_session_does_not_hold_up_the_sweep() {
    let tmp = tempfile::tempdir().unwrap();
    let (queue, facts) = sync_channel(4);
    let begin = |device| {
        let config = Config::default();
        Recorder::on(queue.clone(), device, config, (1, AskedBy::Fixed)).unwrap()
    };
    let (busy, gone) = (begin("busy"), begin("gone"));
    // Four facts fill the queue, so this end is lost.
    drop(gone);
    let host = Host::new(store(tmp.path(), ROOMY));
    let thread = std::thread::spawn(move || host.run(&facts));
    let start = Instant::now();
    let store = store(tmp.path(), ROOMY);
    // Empty until the first sweep, as nothing fills the write buffer before.
    let ended = || {
        std::fs::read_dir(store.root.join("gone")).is_ok_and(|mut f| f.next().is_some())
            && files(&store, "gone")[0].metadata().unwrap().len() > 0
    };
    for i in 0.. {
        assert!(start.elapsed() < Duration::from_secs(20), "never swept");
        busy.rate(i, AskedBy::Host);
        if ended() && last(&store, "gone") == Entry::End {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    // The other file follows in the same sweep.
    std::thread::sleep(Duration::from_millis(200));
    assert!(matches!(last(&store, "busy"), Entry::Rate { .. }));
    drop((busy, begin));
    drop(queue);
    thread.join().unwrap();
    assert_eq!(last(&store, "busy"), Entry::End);
}

#[test]
fn a_full_file_gives_way_to_the_next_part() {
    let tmp = tempfile::tempdir().unwrap();
    let small = Limits {
        file: 2_000,
        ..ROOMY
    };
    let (recorder, facts) = begin("abc", 256);
    for i in 0..100 {
        send(&recorder, i);
    }
    drop(recorder);
    Host::new(store(tmp.path(), small)).run(&facts);
    let store = store(tmp.path(), small);
    let sizes = files(&store, "abc")
        .iter()
        .map(|f| f.metadata().unwrap().len())
        .collect::<Vec<_>>();
    assert!(sizes.len() >= 3, "{sizes:?}");
    // One entry may take a file past the limit, and none is written to it after.
    assert!(sizes.iter().all(|&s| s < 2_000 + 100), "{sizes:?}");
    let got = records(&store, "abc");
    let mut sent = Vec::new();
    for (part, record) in got.iter().enumerate() {
        assert_eq!(usize::from(record.part), part);
        assert_eq!(record.started_unix_ms, got[0].started_unix_ms);
        assert!(matches!(record.entries[0].1, Entry::Config(_)));
        sent.extend(record.entries.iter().filter_map(|(_, e)| match e {
            Entry::Sent(s) => Some(s.index),
            _ => None,
        }));
    }
    assert!(sent.into_iter().eq(0..100));
    assert_eq!(got.last().unwrap().entries.last().unwrap().1, Entry::End);
}

#[test]
fn the_oldest_records_go_and_no_other_file() {
    let tmp = tempfile::tempdir().unwrap();
    let store = store(
        tmp.path(),
        Limits {
            file: 1 << 20,
            device: 300,
            all: 500,
        },
    );
    let put = |path: &str| {
        let path = store.root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, [0; 100]).unwrap();
    };
    // Four of the device's, two older ones of another's, and files that are not records.
    for name in [
        "a/0000000000003-0",
        "a/0000000000004-0",
        "a/0000000000005-0",
    ] {
        put(&format!("{name}.pfar"));
    }
    put("a/0000000000006-0.pfar");
    put("b/0000000000001-0.pfar");
    put("b/0000000000007-0.pfar");
    let others = [
        "a/notes.txt",
        "host.log",
        "0000000000000-0.pfar",
        "a/x/1.pfar",
    ];
    others.iter().for_each(|f| put(f));
    let outside = tmp.path().join("0000000000000-0.pfar");
    std::fs::write(&outside, [0; 100]).unwrap();

    // The device goes under 300 first, then all go under 500: nothing more has to.
    drop(store.open("a", 0, 0).unwrap());
    let left = |f: &str| store.root.join(f).exists();
    assert!(!left("a/0000000000003-0.pfar") && !left("a/0000000000004-0.pfar"));
    assert!(left("a/0000000000005-0.pfar") && left("a/0000000000006-0.pfar"));
    assert!(left("b/0000000000001-0.pfar") && left("b/0000000000007-0.pfar"));

    // A new device's session finds 520 bytes of records: the oldest goes.
    put("c/0000000000008-0.pfar");
    drop(store.open("d", 0, 0).unwrap());
    assert!(!left("b/0000000000001-0.pfar") && left("a/0000000000005-0.pfar"));
    assert!(others.iter().all(|f| left(f)) && outside.exists());
}

/// What an hour takes: each frame as one run, its report over three datagrams.
#[test]
fn a_frame_a_second_sixty_times() {
    let tmp = tempfile::tempdir().unwrap();
    let (recorder, facts) = begin("abc", 1024);
    for i in 0..60u32 {
        send(&recorder, i);
        for newest in i.saturating_sub(2)..=i {
            recorder.report(vec![
                arrival(newest),
                report::Entry::HandedToDecoder(time(newest)),
                report::Entry::PictureOut(time(newest)),
            ]);
        }
    }
    drop(recorder);
    Host::new(store(tmp.path(), ROOMY)).run(&facts);
    let path = files(&store(tmp.path(), ROOMY), "abc").remove(0);
    let len = path.metadata().unwrap().len();
    println!("60 frames: {len} bytes, {} a frame", len / 60);
    assert!(len < 60 * 115, "{len}");
}

#[test]
fn a_stage_nobody_measured_has_no_time() {
    let split = |pool| {
        Some(DriverSample::Split {
            pool,
            encode: 4,
            ipc: 1,
        })
    };
    assert_eq!(encode_times((3, 2, false), None), (Some(3), Some(2)));
    assert_eq!(encode_times((3, 0, true), None), (Some(3), None));
    assert_eq!(encode_times((4, 0, false), split(None)), (Some(4), None));
    assert_eq!(encode_times((4, 9, false), split(Some(9))).1, Some(9));
    let lump = Some(DriverSample::Lump(Some(9)));
    assert_eq!(encode_times((9, 0, false), lump), (None, None));
}
