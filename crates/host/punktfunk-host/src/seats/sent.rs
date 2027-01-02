//! Redirect records: each seat the door sent a device to, and when. A device holds at most one
//! record per seat, so one device plays on two seats of a box at once. Only a record's own seat
//! keeps that record's hold (`native.rs`, `hold_while_on_seat`), and the device's own management
//! calls go to its recorded seats alone (`mgmt/owner.rs`, `device_seat`). A record ends with its
//! hold. [`FILE`] in the door's config dir keeps the records across a restart.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Instant;

/// The door's own file. `pf-seats` copies only the files its lists name into a seat, and no
/// list names this one.
const FILE: &str = "seat-redirects.json";

/// One redirect: the seat's ledger id, and the unix second the device's hold began.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Sent {
    pub seat: String,
    pub since_unix: i64,
    /// A newer redirect of the same device came after this one. A call that names no profile
    /// reaches only a record that is not superseded (`mgmt/owner.rs`, `device_seat`).
    #[serde(default)]
    pub superseded: bool,
}

/// Device fingerprint, lowercase hex → where the door sent that device, oldest first.
type Records = BTreeMap<String, Vec<Sent>>;

/// One device's entry in [`FILE`]. A door before several seats per device wrote one record.
#[derive(Deserialize)]
#[serde(untagged)]
enum Entry {
    Several(Vec<Sent>),
    One(Sent),
}

static RECORDS: Mutex<Records> = Mutex::new(BTreeMap::new());

fn records() -> MutexGuard<'static, Records> {
    RECORDS.lock().unwrap_or_else(|e| e.into_inner())
}

fn path() -> PathBuf {
    pf_paths::config_dir().join(FILE)
}

/// `path`'s records; `None` when there is no file. A file that can't be read holds none.
fn read(path: &Path) -> Option<Records> {
    match std::fs::read(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        read => Some(
            read.ok()
                .and_then(|bytes| serde_json::from_slice::<BTreeMap<String, Entry>>(&bytes).ok())
                .unwrap_or_default()
                .into_iter()
                .map(|(fp, entry)| match entry {
                    Entry::Several(sent) => (fp, sent),
                    Entry::One(sent) => (fp, vec![sent]),
                })
                .collect(),
        ),
    }
}

fn write(path: &Path, records: &Records) -> std::io::Result<()> {
    pf_paths::replace_file(path, &serde_json::to_vec(records)?)
}

/// Writes `records` to [`FILE`] on a host with seats to ask. Any other host keeps them in
/// memory alone.
fn save_records(records: &Records) {
    if !super::in_play() {
        return;
    }
    if let Err(error) = write(&path(), records) {
        tracing::warn!(%error, "seat redirect records not written");
    }
}

/// Writes the records as they stand: the startup sweep's changes, and a first file.
pub(crate) fn save() {
    save_records(&records());
}

/// Records that the door sent `fp` to the seat `seat` now, in place of an older record for that
/// seat. The device's records for other seats stay.
pub(crate) fn record(fp: &str, seat: &str) -> Sent {
    let sent = Sent {
        seat: seat.to_owned(),
        since_unix: crate::clock::unix_secs(),
        superseded: false,
    };
    let mut records = records();
    add(&mut records, fp, sent.clone());
    save_records(&records);
    sent
}

/// Adds `sent` as `fp`'s newest record and marks every older one superseded.
fn add(records: &mut Records, fp: &str, sent: Sent) {
    let device = records.entry(fp.to_ascii_lowercase()).or_default();
    device.retain(|s| s.seat != sent.seat);
    for older in device.iter_mut() {
        older.superseded = true;
    }
    device.push(sent);
}

/// The door's records of `fp`, oldest first, while each one's hold lasts.
pub(crate) fn sent_to(fp: &str) -> Vec<Sent> {
    let records = records();
    records
        .get(&fp.to_ascii_lowercase())
        .cloned()
        .unwrap_or_default()
}

/// Ends `fp`'s record `sent` while it stands, superseded or not. A newer redirect to the same
/// seat owns a newer one, and the device's records for other seats stay ([`renew`]).
pub(crate) fn forget(fp: &str, sent: &Sent) {
    let mut records = records();
    if drop_one(&mut records, fp, sent) {
        save_records(&records);
    }
}

fn drop_one(records: &mut Records, fp: &str, sent: &Sent) -> bool {
    let key = fp.to_ascii_lowercase();
    let Some(device) = records.get_mut(&key) else {
        return false;
    };
    let before = device.len();
    device.retain(|s| (&s.seat, s.since_unix) != (&sent.seat, sent.since_unix));
    let dropped = device.len() != before;
    renew(device);
    if device.is_empty() {
        records.remove(&key);
    }
    dropped
}

/// A device whose records are all superseded has its newest one current again, so a call that
/// names no profile still reaches a seat.
fn renew(device: &mut [Sent]) {
    if device.iter().all(|s| s.superseded) {
        if let Some(newest) = device.iter_mut().max_by_key(|s| s.since_unix) {
            newest.superseded = false;
        }
    }
}

/// Every record with its device, for the holds a starting door resumes.
pub(crate) fn all() -> Vec<(String, Sent)> {
    let records = records();
    let each = records
        .iter()
        .flat_map(|(fp, sent)| sent.iter().map(|s| (fp.clone(), s.clone())));
    each.collect()
}

/// The startup sweep's question for each "this session" device: [`at_start`] on the records
/// [`FILE`] holds, each seat asked by `deadline`. A host with no seats to ask reads no file,
/// and none of its devices plays on a seat.
pub(crate) fn on_seat_at_start(deadline: Instant) -> impl Fn(&str) -> Option<bool> {
    let play = super::in_play();
    let mut fallback = false;
    if play {
        let read = read(&path());
        fallback = read.is_none();
        *records() = read.unwrap_or_default();
    }
    move |fp| {
        if !play {
            return Some(false);
        }
        let every = fp.to_owned();
        let plays_on = |seat: &str| {
            let (seat, one) = (seat.to_owned(), fp.to_owned());
            super::by(deadline, move || super::plays_on(&seat, &one))
        };
        let listing = || super::by(deadline, move || super::listing_seat(&every));
        at_start(&mut records(), fallback, fp, plays_on, listing)
    }
}

/// The startup sweep's answer for `fp` from `records`. With `fallback`, the first start after an
/// update when the door had no record file at all, every seat is asked (`listing`) and the seat
/// that lists the device becomes its record. Otherwise each recorded seat is asked (`plays_on`)
/// and no other, a record whose seat says the device is off it ends ([`renew`]), and the answer
/// is `true` when one seat has the device, `None` when one can't say, else `false`.
fn at_start(
    records: &mut Records,
    fallback: bool,
    fp: &str,
    plays_on: impl Fn(&str) -> Option<bool>,
    listing: impl FnOnce() -> Option<String>,
) -> Option<bool> {
    if fallback {
        let Some(seat) = listing() else {
            return Some(false);
        };
        let since_unix = crate::clock::unix_secs();
        let superseded = false;
        add(
            records,
            fp,
            Sent {
                seat,
                since_unix,
                superseded,
            },
        );
        return Some(true);
    }
    let key = fp.to_ascii_lowercase();
    let Some(device) = records.get_mut(&key) else {
        return Some(false);
    };
    let mut answer = Some(false);
    device.retain(|sent| {
        let here = plays_on(&sent.seat);
        answer = match (answer, here) {
            (Some(true), _) | (_, Some(true)) => Some(true),
            (None, _) | (_, None) => None,
            _ => Some(false),
        };
        here != Some(false)
    });
    renew(device);
    if device.is_empty() {
        records.remove(&key);
    }
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    const FP: &str = "aa11bb22cc33dd44ee55ff6600112233445566778899aabbccddeeff00112233";
    const SEAT: &str = "fedcba9876543210fedcba9876543210";

    /// The hold on a redirected device asks who streams or is a controller there, so a device
    /// that is only a controller is still on its seat.
    #[test]
    fn a_controller_alone_still_holds_its_redirect() {
        let seat: pf_seats::Seat = serde_json::from_value(serde_json::json!({
            "id": "c8c8c8c8c8c8c8c8c8c8c8c8c8c8c8c8", "name": "Jane", "account": "jdoe",
            "display_slot": 12, "native_port": 9780, "mgmt_port": 47995,
            "runtime": { "state": "running" },
        }))
        .unwrap();
        let client = FP[..12].to_owned();
        let _host = crate::seats::placement::plane_fake::arm_host(seat.id.as_str(), move |_| {
            Some(serde_json::json!({"sessions": [], "controllers": [{"client": client}]}))
        });
        let seats = std::slice::from_ref(&seat);
        let here = crate::seats::on_seat(seats, seat.id.as_str(), FP, crate::seats::devices_on);
        assert_eq!(here, Some(true));
    }

    /// The records read back as they were written; a missing file reads as no file at all.
    #[test]
    fn the_records_read_back_as_written() {
        let path = crate::test_support::scratch().join(FILE);
        assert_eq!(read(&path), None);
        let sent = Sent {
            seat: SEAT.into(),
            since_unix: 1_700_000_000,
            superseded: false,
        };
        let records = Records::from([(FP.to_string(), vec![sent])]);
        write(&path, &records).unwrap();
        assert_eq!(read(&path), Some(records));
    }

    /// A door that kept one record per device wrote each as a bare object. That file still reads,
    /// each record as the device's only one.
    #[test]
    fn a_file_with_one_seat_per_device_still_reads() {
        let path = crate::test_support::scratch().join(FILE);
        let old = serde_json::json!({ FP: { "seat": SEAT, "since_unix": 1_700_000_000 } });
        std::fs::write(&path, old.to_string()).unwrap();
        let sent = Sent {
            seat: SEAT.into(),
            since_unix: 1_700_000_000,
            superseded: false,
        };
        assert_eq!(read(&path), Some(Records::from([(FP.into(), vec![sent])])));
    }

    /// A device sent to two seats holds a record on each, and every record but the newest is
    /// superseded. A second redirect to one seat replaces that seat's record alone, and the end of
    /// one record's hold, superseded or not, leaves the other.
    #[test]
    fn each_seat_s_record_ends_by_itself() {
        const OTHER: &str = "0123456789abcdef0123456789abcdef";
        let sent = |seat: &str, since_unix| Sent {
            seat: seat.into(),
            since_unix,
            superseded: false,
        };
        let old = |seat: &str, since_unix| Sent {
            superseded: true,
            ..sent(seat, since_unix)
        };
        let mut records = Records::new();
        add(&mut records, FP, sent(SEAT, 1));
        add(&mut records, &FP.to_ascii_uppercase(), sent(OTHER, 2));
        assert_eq!(records[FP], [old(SEAT, 1), sent(OTHER, 2)]);

        add(&mut records, FP, sent(SEAT, 3));
        assert_eq!(records[FP], [old(OTHER, 2), sent(SEAT, 3)], "newest last");
        assert!(
            !drop_one(&mut records, FP, &sent(SEAT, 1)),
            "a replaced record"
        );
        assert_eq!(records[FP].len(), 2);

        assert!(drop_one(&mut records, FP, &sent(OTHER, 2)));
        assert_eq!(
            records[FP],
            [sent(SEAT, 3)],
            "the other seat's record stays"
        );
        assert!(drop_one(&mut records, FP, &sent(SEAT, 3)));
        assert!(records.is_empty());
    }

    /// The newest record ends first, as when the side that played there closes: the record left
    /// is the device's newest again, so a call that names no profile reaches its seat.
    #[test]
    fn the_record_left_is_the_newest_again() {
        const OTHER: &str = "0123456789abcdef0123456789abcdef";
        let sent = |seat: &str, since_unix| Sent {
            seat: seat.into(),
            since_unix,
            superseded: false,
        };
        let mut records = Records::new();
        add(&mut records, FP, sent(SEAT, 1));
        add(&mut records, FP, sent(OTHER, 2));
        assert!(drop_one(&mut records, FP, &sent(OTHER, 2)));
        assert_eq!(records[FP], [sent(SEAT, 1)]);
    }

    /// With no file, the first start after an update, every seat is asked and the seat that lists
    /// the device becomes its record. With a file, even an empty one, a device with no record is
    /// on no seat, and only its recorded seat is ever asked.
    #[test]
    fn only_a_start_with_no_file_asks_every_seat() {
        let path = crate::test_support::scratch().join(FILE);
        let unasked = |_: &str| -> Option<bool> { panic!("a device with no record has no seat") };

        let file = read(&path);
        let mut records = file.clone().unwrap_or_default();
        let every = || Some(SEAT.to_string());
        let answer = at_start(&mut records, file.is_none(), FP, unasked, every);
        assert_eq!(answer, Some(true), "no file: a seat lists it");
        assert_eq!(records[FP][0].seat, SEAT, "and that seat is its record");

        write(&path, &Records::new()).unwrap();
        let file = read(&path);
        let mut records = file.clone().unwrap_or_default();
        let every = || -> Option<String> { panic!("a file exists: no seat is asked for all") };
        let answer = at_start(&mut records, file.is_none(), FP, unasked, every);
        assert_eq!(answer, Some(false), "an empty file: on no seat");

        let sent = |seat: &str| Sent {
            seat: seat.into(),
            since_unix: 1,
            superseded: false,
        };
        let mut records = Records::from([(FP.to_string(), vec![sent(SEAT)])]);
        let left = |seat: &str| (seat == SEAT).then_some(false);
        let none = || -> Option<String> { panic!("only the recorded seat is asked") };
        assert_eq!(at_start(&mut records, false, FP, left, none), Some(false));
        assert!(records.is_empty(), "a device off its seat loses its record");
    }

    /// Each recorded seat of a device is asked. The one that lost it ends its record alone; the
    /// one that has it, or can't say, keeps its record.
    #[test]
    fn the_start_asks_each_recorded_seat() {
        const ON: &str = "0123456789abcdef0123456789abcdef";
        const SILENT: &str = "00112233445566778899aabbccddeeff";
        let sent = |seat: &str| Sent {
            seat: seat.into(),
            since_unix: 1,
            superseded: false,
        };
        let none = || -> Option<String> { panic!("only the recorded seats are asked") };
        let answers = |seat: &str| match seat {
            ON => Some(true),
            SEAT => Some(false),
            SILENT => None,
            _ => panic!("a seat with no record was asked"),
        };

        let mut records = Records::from([(FP.into(), vec![sent(SEAT), sent(ON), sent(SILENT)])]);
        assert_eq!(at_start(&mut records, false, FP, answers, none), Some(true));
        assert_eq!(records[FP], [sent(ON), sent(SILENT)]);

        let mut records = Records::from([(FP.into(), vec![sent(SEAT), sent(SILENT)])]);
        assert_eq!(at_start(&mut records, false, FP, answers, none), None);
        assert_eq!(
            records[FP],
            [sent(SILENT)],
            "a silent seat keeps its record"
        );
    }

    /// The start ends the newest record when its seat lost the device: the record left is
    /// current again.
    #[test]
    fn the_start_leaves_the_newest_record_current() {
        const ON: &str = "0123456789abcdef0123456789abcdef";
        let sent = |seat: &str, since_unix, superseded| Sent {
            seat: seat.into(),
            since_unix,
            superseded,
        };
        let none = || -> Option<String> { panic!("only the recorded seats are asked") };
        let answers = |seat: &str| Some(seat == ON);
        let mut records =
            Records::from([(FP.into(), vec![sent(ON, 1, true), sent(SEAT, 2, false)])]);
        assert_eq!(at_start(&mut records, false, FP, answers, none), Some(true));
        assert_eq!(records[FP], [sent(ON, 1, false)]);
    }
}
