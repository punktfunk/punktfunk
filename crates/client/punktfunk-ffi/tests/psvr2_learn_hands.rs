//! The hands' placing through the C calls, with a calibration file and without one: which start
//! makes a learner, what a headset's camera calibration does before and after it, and what is left
//! after each end. The library's learner is told by its thread's name. Every number is made up.
#![cfg(all(feature = "hands", target_os = "macos"))]

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use punktfunk_core::PunktfunkStatus::{self, InvalidArg, NoFrame, Ok as Done};
use punktfunk_ffi::*;

const MS: i64 = 1_000_000;
const FOCAL: f32 = 380.0;
/// The learner threads and the log are the whole process's.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());

unsafe extern "C" {
    /// `libproc.h`, in the system library.
    fn proc_pidinfo(pid: c_int, flavor: c_int, arg: u64, buffer: *mut c_void, size: c_int)
        -> c_int;
}

/// The learner threads of this process.
fn count() -> usize {
    const LIST_THREADS: c_int = 6;
    const THREAD_INFO: c_int = 5;
    /// `struct proc_threadinfo`: two times, eight 32-bit numbers, then the name.
    const INFO: usize = 112;
    const NAME: usize = 48;
    let pid = std::process::id() as c_int;
    let mut threads = [0u64; 512];
    let size = std::mem::size_of_val(&threads) as c_int;
    // SAFETY: the buffer is writable for the size given.
    let got = unsafe { proc_pidinfo(pid, LIST_THREADS, 0, threads.as_mut_ptr().cast(), size) };
    assert!(got > 0, "list the threads");
    let named = threads[..got as usize / 8].iter().filter(|thread| {
        let mut info = [0u8; INFO];
        let buffer = info.as_mut_ptr().cast();
        // SAFETY: as above.
        unsafe { proc_pidinfo(pid, THREAD_INFO, **thread, buffer, INFO as c_int) };
        info[NAME..].starts_with(b"vr-rig-learner\0")
    });
    named.count()
}

/// Waits until this process has `n` learner threads. One just made gets its name when it first runs,
/// and one that ended is on the system's list for a moment more.
#[track_caller]
fn learners(n: usize) {
    let from = Instant::now();
    loop {
        // So that one too many has its name before the count.
        std::thread::sleep(Duration::from_millis(30));
        let there = count();
        if there == n {
            return;
        }
        let waited = from.elapsed();
        assert!(
            waited < Duration::from_secs(60),
            "{there} learners, not {n}"
        );
    }
}

unsafe extern "C" fn keep(_: u8, _: *const c_char, message: *const c_char, _: *mut c_void) {
    // SAFETY: NUL-terminated for this call (the callback's contract).
    let line = unsafe { CStr::from_ptr(message) }.to_string_lossy();
    if let Ok(mut log) = LOG.lock() {
        log.push(line.into_owned());
    }
}

fn logged(text: &str) -> usize {
    let log = LOG.lock().unwrap();
    log.iter().filter(|line| line.contains(text)).count()
}

/// A headset with its controllers, freed at the end, and a directory of its own.
struct Rig {
    h: *mut PunktfunkPsvr2Headset,
    c: *mut PunktfunkPsvr2Controllers,
    ns: i64,
    dir: PathBuf,
    _alone: MutexGuard<'static, ()>,
}

impl Rig {
    fn new() -> Rig {
        let alone = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        learners(0);
        // SAFETY: `keep` takes any thread and never logs; the headset is live.
        let (h, c) = unsafe {
            punktfunk_set_log_callback(5, Some(keep), null_mut());
            let h = punktfunk_psvr2_headset_new();
            (h, punktfunk_psvr2_controllers_new(h))
        };
        let dir = std::env::temp_dir().join(format!("pf-learn-hands-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        Rig {
            h,
            c,
            ns: 1_000_000 * MS,
            dir,
            _alone: alone,
        }
    }

    fn file(&self) -> PathBuf {
        let path = self.dir.join("hands-calibration.json");
        std::fs::write(&path, calibration_file()).unwrap();
        path
    }

    fn store(&self) -> PathBuf {
        self.dir.join("hands")
    }

    fn start(&self, file: &Path) -> PunktfunkStatus {
        let path = CString::new(file.to_str().unwrap()).unwrap();
        // SAFETY: `c` is live and the string is NUL-terminated.
        unsafe { punktfunk_psvr2_controllers_hands(self.c, path.as_ptr()) }
    }

    fn learn(&self, store: Option<&[u8]>) -> PunktfunkStatus {
        let path = store.map(|bytes| CString::new(bytes).unwrap());
        let path = path.as_ref().map_or(null(), |p| p.as_ptr());
        // SAFETY: `c` is live; the string is null or NUL-terminated.
        unsafe { punktfunk_psvr2_controllers_learn_hands(self.c, path) }
    }

    fn end(&self) {
        // SAFETY: `c` is live.
        let ended = unsafe { punktfunk_psvr2_controllers_hands(self.c, null()) };
        assert_eq!(ended, Done);
    }

    /// `Ok(headset)` while a placing runs.
    fn status(&self) -> Result<u8, PunktfunkStatus> {
        let mut out = PunktfunkPsvr2Hands::default();
        // SAFETY: `c` is live and `out` a local.
        match unsafe { punktfunk_psvr2_controllers_hands_status(self.c, self.ns, &mut out) } {
            Done => {
                // The lights here are no controller's.
                assert_eq!((out.left.placed, out.right.placed), (0, 0));
                Ok(out.headset)
            }
            other => Err(other),
        }
    }

    fn feed(&self, source: u8, bytes: &[u8]) {
        let (p, n) = (bytes.as_ptr(), bytes.len());
        // SAFETY: `c` is live and the bytes are readable for their length.
        let fed =
            unsafe { punktfunk_psvr2_controllers_feed(self.c, source, p, n, self.ns, null_mut()) };
        assert_eq!(fed, Done);
    }

    fn cameras(&self, transfer: &[u8]) {
        self.feed(PUNKTFUNK_PSVR2_SOURCE_CAMERA_CALIBRATION, transfer);
    }

    /// `n` light reports, each of another scene, 100 ms apart on their own clock.
    fn lights(&mut self, n: u16) {
        for k in 0..n {
            self.ns += 100 * MS;
            self.feed(PUNKTFUNK_PSVR2_SOURCE_LIGHTS, &light_report(self.ns, k));
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// The same, with a report of the left controller before each: only then the learner works.
    fn play(&mut self, n: u16) {
        for _ in 0..n {
            self.feed(PUNKTFUNK_PSVR2_SOURCE_LEFT, &sense_report(self.ns));
            self.lights(1);
        }
    }

    /// When the left hand's next output report is to be asked for, after now.
    fn ask(&self) -> i64 {
        // SAFETY: plain numbers and bytes, for which zero is a value.
        let mut out: PunktfunkPsvr2Report = unsafe { std::mem::zeroed() };
        // SAFETY: `c` is live and `out` a local.
        let s = unsafe { punktfunk_psvr2_controllers_next_output(self.c, 0, self.ns, &mut out) };
        // A report is due only for a controller that was heard.
        assert!(matches!(s, NoFrame | Done), "{s:?}");
        out.due_ns.saturating_sub(self.ns)
    }

    /// Asks for reports until the placing has ended.
    fn until_ended(&mut self) {
        let from = Instant::now();
        while self.status() != Err(NoFrame) {
            assert!(from.elapsed() < Duration::from_secs(60), "it goes on");
            self.ns += 10 * MS;
            self.ask();
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        // SAFETY: both are live and not used after this.
        unsafe {
            punktfunk_psvr2_controllers_free(self.c);
            punktfunk_psvr2_headset_free(self.h);
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Lights in all four cameras, moved by `k`.
/// The left controller's report over Bluetooth, lying still.
fn sense_report(ns: i64) -> [u8; 78] {
    let mut b = [0u8; 78];
    b[0] = 0x31;
    b[2..4].copy_from_slice(&[128, 128]);
    let ticks = (ns / 1000 * 3) as u32;
    b[29..33].copy_from_slice(&ticks.to_le_bytes());
    b[49..53].copy_from_slice(&ticks.to_le_bytes());
    let crc = pf_psvr2::sense::crc32(&[0xA1], &b[..74]);
    b[74..].copy_from_slice(&crc.to_le_bytes());
    b
}

fn light_report(ns: i64, k: u16) -> Vec<u8> {
    let mut b = vec![0u8; pf_psvr2::LIGHT_REPORT_SIZE];
    b[..2].copy_from_slice(b"LD");
    b[8..12].copy_from_slice(&((ns / 1000) as u32).to_le_bytes());
    for camera in 0..4 {
        let at = 64 + camera * 9220;
        b[at] = 8;
        for n in 0..8u16 {
            let light = at + 3 + usize::from(n) * 36;
            let (x, y) = (
                100 + 37 * n + 11 * (k % 20),
                120 + 29 * ((n * 3) % 8) + 7 * (k % 13),
            );
            b[light + 5..light + 7].copy_from_slice(&x.to_le_bytes());
            b[light + 9..light + 11].copy_from_slice(&y.to_le_bytes());
            b[light + 13..light + 17].copy_from_slice(&65_536u32.to_le_bytes());
        }
    }
    b
}

/// The transfer with a headset's camera calibration: four cameras 10 cm apart that look straight
/// ahead, joined by `links`.
fn transfer(focal: f32, links: u8) -> Vec<u8> {
    let mut block = vec![0u8; 24 + 4 * 228 + usize::from(links) * 52];
    let size = block.len();
    block[..4].copy_from_slice(b"SIE\x01");
    block[4..6].copy_from_slice(&(size as u16).to_le_bytes());
    (block[15], block[16]) = (4, links);
    let mut put = |at: usize, v: f32| block[at..at + 4].copy_from_slice(&v.to_le_bytes());
    for c in 0..4 {
        let lens = 24 + c * 228 + 8;
        for (k, v) in [(0, focal), (2, 508.0), (4, FOCAL), (5, 507.0), (8, 1.0)] {
            put(lens + k * 4, v);
        }
    }
    for l in 0..usize::from(links) {
        let link = 24 + 4 * 228 + l * 52;
        for k in [0, 4, 8] {
            put(link + 4 + k * 4, 1.0);
        }
        put(link + 40 + l * 4, 0.1);
    }
    for c in 0..4 {
        let lens = 24 + c * 228;
        block[lens] = c as u8;
        for side in [4, 6] {
            block[lens + side..lens + side + 2].copy_from_slice(&1016u16.to_le_bytes());
        }
    }
    for l in 0..links {
        block[24 + 4 * 228 + usize::from(l) * 52] = l + 1;
    }
    let mut out = vec![0u8; 32 + 12];
    out[..4].copy_from_slice(b"VD\x00\x02");
    out[4..8].copy_from_slice(&((44 + size) as u32).to_le_bytes());
    out[8] = 1;
    out[32..34].copy_from_slice(&pf_psvr2::CAMERA_CALIBRATION.to_le_bytes());
    out[36..40].copy_from_slice(&(size as u32).to_le_bytes());
    out[40..44].copy_from_slice(&44u32.to_le_bytes());
    out.extend(block);
    out
}

/// A calibration file for the headset of `transfer(FOCAL, 3)`.
fn calibration_file() -> String {
    let mut factory = [0.0; 29];
    (factory[0], factory[2]) = (f64::from(FOCAL), 508.0);
    (factory[4], factory[5], factory[8]) = (f64::from(FOCAL), 507.0, 1.0);
    let lens = "[190.0, 190.0, 254.0, 253.0, 0.026, -0.011, 0.004, -0.001]";
    let camera = format!(
        r#"{{"factory_lens": {factory:?}, "moved_onto": {lens}, "lens": {lens}, "size": [508, 508],
            "in_head": {{"position": [0.0, 0.0, -0.07], "orientation": [0.0, 0.0, 0.0, 1.0]}}}}"#
    );
    let controller = r#"{"accel_end": [78.5, 78.5, 78.5], "gyro_end": 69.8,
        "light_half_angle": 1.57, "grip_place": [0.02, -0.006, -0.008],
        "lever": [-0.01, 0.08, -0.07], "motion_late_ns": 7.5e6}"#;
    let (cameras, controllers) = ([&camera[..]; 4].join(","), [controller; 2].join(","));
    format!(
        r#"{{"format": "punktfunk-psvr2-hands", "version": 1, "head_late_ns": -5e5,
            "cameras": [{cameras}], "controllers": [{controllers}]}}"#
    )
}

/// The path is the directory the learner's files are in: one that is a file cannot be read.
#[test]
fn the_learner_reads_in_the_store() {
    let rig = Rig::new();
    let file = rig.file();
    let refused = "stored vr camera rig not used";
    let before = logged(refused);
    rig.cameras(&transfer(FOCAL, 3));
    assert_eq!(rig.learn(Some(file.to_str().unwrap().as_bytes())), Done);
    let from = Instant::now();
    while logged(refused) == before {
        assert!(from.elapsed() < Duration::from_secs(60), "it was not read");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The learner comes with the headset's camera calibration. Ended during its work it is gone once
/// the status says so, and the next start has one of its own at once.
#[test]
fn a_start_without_a_file_learns_from_the_camera_calibration_on() {
    let mut rig = Rig::new();
    let file = rig.file();
    assert_eq!(rig.status(), Err(NoFrame));
    assert_eq!(rig.learn(None), Done);
    assert_eq!(
        (rig.learn(None), rig.start(&file)),
        (InvalidArg, InvalidArg)
    );
    rig.lights(3);
    assert_eq!(rig.ask(), 100 * MS);
    assert_eq!(rig.status(), Ok(PUNKTFUNK_PSVR2_HEADSET_UNKNOWN));
    learners(0);
    let same = transfer(FOCAL, 3);
    rig.cameras(&same);
    rig.cameras(&same);
    assert_eq!(rig.status(), Ok(PUNKTFUNK_PSVR2_HEADSET_SAME));
    learners(1);
    // Another headset on the cable is learned too, by the same thread.
    rig.cameras(&transfer(FOCAL + 1.0, 3));
    assert_eq!(rig.status(), Ok(PUNKTFUNK_PSVR2_HEADSET_SAME));
    assert_eq!(
        (rig.learn(None), rig.start(&file)),
        (InvalidArg, InvalidArg)
    );
    rig.play(60);
    learners(1);
    rig.end();
    rig.until_ended();
    learners(0);
    assert_eq!(rig.learn(None), Done);
    assert_eq!(rig.status(), Ok(PUNKTFUNK_PSVR2_HEADSET_SAME));
    learners(1);
    // Freed without an end: the thread is gone as well.
    drop(rig);
    learners(0);
}

/// With a file nothing is learned, another headset is a foreign one, and nothing of a start without
/// a file before it stays, nor the other way round.
#[test]
fn a_start_with_a_file_has_no_learner() {
    let mut rig = Rig::new();
    let (file, store) = (rig.file(), rig.store());
    let store = store.to_str().unwrap().as_bytes();
    let same = transfer(FOCAL, 3);
    for with_file in [true, false, true, false] {
        let started = match with_file {
            true => rig.start(&file),
            false => rig.learn(Some(store)),
        };
        assert_eq!(started, Done);
        assert_eq!(
            (rig.start(&file), rig.learn(None)),
            (InvalidArg, InvalidArg)
        );
        rig.cameras(&same);
        rig.lights(30);
        assert_eq!(rig.status(), Ok(PUNKTFUNK_PSVR2_HEADSET_SAME));
        learners(usize::from(!with_file));
        rig.cameras(&transfer(FOCAL + 1.0, 3));
        let other = match with_file {
            true => PUNKTFUNK_PSVR2_HEADSET_FOREIGN,
            false => PUNKTFUNK_PSVR2_HEADSET_SAME,
        };
        assert_eq!(rig.status(), Ok(other));
        rig.end();
        rig.until_ended();
        learners(0);
        rig.cameras(&same);
        assert_eq!(rig.status(), Err(NoFrame));
    }
    assert!(!rig.store().exists(), "made with the first file only");
}

/// Nothing is lit yet, so the end needs no report. A calibration that comes after it starts nothing.
#[test]
fn an_end_before_the_camera_calibration_is_at_once() {
    let rig = Rig::new();
    assert_eq!(rig.learn(None), Done);
    rig.end();
    assert_eq!(rig.status(), Err(NoFrame));
    rig.cameras(&transfer(FOCAL, 3));
    assert_eq!(rig.status(), Err(NoFrame));
    learners(0);
    // It is kept: the next start has its learner at once.
    assert_eq!(rig.learn(None), Done);
    learners(1);
    rig.end();
}

/// Cameras that are not joined to each other are no headset's.
#[test]
fn a_camera_calibration_no_headset_can_have_places_nothing() {
    let mut rig = Rig::new();
    assert_eq!(rig.learn(None), Done);
    rig.cameras(&transfer(FOCAL, 0));
    rig.lights(3);
    rig.cameras(&transfer(FOCAL, 3));
    assert_eq!(rig.status(), Ok(PUNKTFUNK_PSVR2_HEADSET_FOREIGN));
    learners(0);
    rig.end();
    assert_eq!(rig.status(), Err(NoFrame));
}

/// Null and empty say "no store". Bytes that are not UTF-8 are refused, and nothing starts.
#[test]
fn a_store_is_a_path_or_none() {
    let mut rig = Rig::new();
    rig.cameras(&transfer(FOCAL, 3));
    assert_eq!(rig.learn(Some(b"/tmp/\xff")), InvalidArg);
    assert_eq!(rig.status(), Err(NoFrame));
    learners(0);
    let store = rig.store();
    let store = store.to_str().unwrap().as_bytes();
    for (store, kept) in [(None, false), (Some(&b""[..]), false), (Some(store), true)] {
        let only = "learned for this session only";
        let before = logged(only);
        assert_eq!(rig.learn(store), Done);
        assert_eq!(logged(only) - before, usize::from(!kept), "{store:?}");
        learners(1);
        rig.end();
        rig.until_ended();
        learners(0);
    }
}
