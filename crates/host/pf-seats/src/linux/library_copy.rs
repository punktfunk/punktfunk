//! The box library, and each seat's copy of it.
//!
//! The owner's host writes the library in the owner's home. [`refresh_box_library`] copies it
//! into `library/`, with every profile's layer, the plugins' grants and the firmware the
//! plugins staged. The door serves that copy to every client. [`refresh_seat_stats`] puts every
//! seat's play stats beside it, which the door adds to the owner's.
//!
//! [`refresh_seat_library`] copies it on into a seat's trust copy, with only the layer of the
//! profile that seat plays. The owner's row has no such copy: its host writes the library it
//! reads.
//!
//! The folder walk under both ([`sync_dir`], [`sync_each`], [`sync_files`]) opens each folder
//! through the one above it. It copies a plain file with a safe name and a size within its
//! limit; a link or an oversized entry is skipped. A walk of a folder tree another account fills
//! also stops at its [`Budget`].

use super::adoptions;
use super::layout::{box_library_dir, io_err, ledger_root, trust_dir};
use super::safe_open;
use super::trust_copy::{open_copy, sync_file, unlink, Reader, MAX_TRUST_BYTES};
use crate::backend::BackendError;
use crate::model::SeatId;
use pf_paths::seat::{FIRST_SEEN, PLAY_STATS, SEAT_STATS};
use rustix::fs::{AtFlags, Mode};
use std::cell::Cell;
use std::collections::HashSet;
use std::io::ErrorKind;
use std::os::fd::OwnedFd;
use std::path::Path;

/// The library files a host reads from its library dir. Play stats and first-seen times are not
/// among them: the door alone gets those ([`refresh_box_library`], [`refresh_seat_stats`]).
const LIBRARY_FILES: [&str; 8] = [
    "library.json",
    crate::account_choice::FILE,
    "library-hidden.json",
    "library-metadata.json",
    "library-overrides.json",
    "library-picks.json",
    "library-scanners.json",
    crate::steam::shortcuts::PLUGIN_ENTRIES_FILE,
];

/// One table per metadata source, a flat folder beside the library files.
const LIBRARY_METADATA: &str = "library-metadata";

/// A profile's own layer of the library: one folder per profile, named by its id.
const LIBRARY_PROFILES: &str = "library-profiles";
/// What a profile's folder holds. Nothing in them runs: `own-titles.json` names the titles its
/// seat keeps, `own-metadata.json` what the box's sources have for them, and how each starts stays
/// on the seat.
const PROFILE_FILES: [&str; 9] = [
    crate::account_choice::FILE,
    "library-age-limit.json",
    "library-hidden.json",
    "library-overrides.json",
    "library-picks.json",
    "library-scanners.json",
    "own-metadata.json",
    "own-titles.json",
    "session-settings.json",
];

/// The owner's host's files that a seat reads beside the library, and the door the first: the
/// display policy and the graphics card pick. Their one writer is the owner's host. Copied with
/// the library, into the same dir.
pub(super) const OWNER_SETTINGS: [&str; 2] = ["display-settings.json", "gpu-settings.json"];

/// Twice what one plugin may send the box's host in a sync: the host writes the catalog
/// indented, and every plugin's titles share the file. Past this it is not ours.
const MAX_LIBRARY_BYTES: u64 = 128 * 1024 * 1024;

/// The folder of the plugins' runner files. Only [`PLUGIN_GRANTS`] is read: its tokens stay.
pub(super) const PLUGIN_RUN: &str = "plugin-run";
/// The roots the owner granted each plugin: paths, never a secret.
pub(super) const PLUGIN_GRANTS: &str = "plugin-grants.json";

/// The plugins' own state. Only `<provider>/firmware/<platform>/<file>` is read: the rest holds
/// sign-ins.
const PLUGIN_STATE: &str = "plugin-state";
const FIRMWARE: &str = "firmware";
/// A PS3 update or a Switch firmware archive runs to hundreds of megabytes.
const MAX_FIRMWARE_BYTES: u64 = 1024 * 1024 * 1024;

/// Names one walk lists, folders and refused entries included. A full firmware set is a few
/// hundred files.
const MAX_TREE_NAMES: usize = 4096;
/// Bytes the copies of one walk hold.
const MAX_TREE_BYTES: u64 = 8 * 1024 * 1024 * 1024;
/// Bytes one pass rewrites. A changed file found after that keeps its last copy until a later
/// pass; the file that crosses it is copied whole.
const MAX_PASS_REWRITE_BYTES: u64 = 512 * 1024 * 1024;

/// What one walk may still take: names it lists and bytes its copies hold, and the bytes its pass
/// may still rewrite, which every walk of the pass shares.
struct Budget<'a> {
    names: Cell<usize>,
    bytes: Cell<u64>,
    rewrite: &'a Cell<u64>,
}

impl<'a> Budget<'a> {
    fn tree(rewrite: &'a Cell<u64>) -> Self {
        Self {
            names: Cell::new(MAX_TREE_NAMES),
            bytes: Cell::new(MAX_TREE_BYTES),
            rewrite,
        }
    }
}

/// Brings the box's library level with the owner's own in `home`, for `reader`, the door's
/// group. Returns whether anything changed. A config folder that isn't there, as in a home not
/// mounted yet, leaves the copy as it is: the door keeps serving the last library it had. The
/// owner's settings, play stats and first-seen times follow even when a library file can't; the
/// first failure is the answer.
pub(super) fn refresh_box_library(
    home: &Path,
    state: &Path,
    reader: Reader,
) -> Result<bool, BackendError> {
    let io = |what: &str, e| io_err("box_library", what, e);
    let config = safe_open::dir(home).and_then(|at| safe_open::walk(at, &[".config", "punktfunk"]));
    let src = match config {
        Ok(Some(src)) => src,
        Ok(None) => return Ok(false),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(io("open the owner's config folder", e)),
    };
    let (dst, reader) =
        open_copy(&box_library_dir(state), reader).map_err(|e| io("open the library copy", e))?;
    let library = sync_library(Some(&src), &dst, reader, &|_| true)
        .map_err(|e| io("copy the owner's library", e));
    let settings = OWNER_SETTINGS.map(|name| {
        sync_file(Some(&src), &dst, name, reader, MAX_TRUST_BYTES)
            .map_err(|e| io(&format!("copy the owner's {name}"), e))
    });
    let stats = sync_file(Some(&src), &dst, PLAY_STATS, reader, MAX_TRUST_BYTES)
        .map_err(|e| io("copy the owner's play stats", e));
    let seen = sync_file(Some(&src), &dst, FIRST_SEEN, reader, MAX_TRUST_BYTES)
        .map_err(|e| io("copy the owner's first-seen times", e));
    let [policy, gpu] = settings;
    Ok(library? | policy? | gpu? | stats? | seen?)
}

/// Brings [`SEAT_STATS`] in the box's library level with the play stats that each seat's host
/// keeps in its config folder, whether the seat runs or not. `reader` is the door's group. Without
/// a box library there is no door to read them, and nothing is copied.
///
/// A seat's account writes its own file. One that is a link, has a second name or is over
/// [`MAX_TRUST_BYTES`] is not copied: the last good copy stays, the other seats' follow, and the
/// first failure is the answer. A seat that is gone loses its copy.
pub(super) fn refresh_seat_stats(state: &Path, reader: Reader) -> Result<bool, BackendError> {
    let io = |what: &str, e| io_err("seat_stats", what, e);
    let dst = open_source(&box_library_dir(state)).map_err(|e| io("open the library copy", e))?;
    let Some(dst) = dst else {
        return Ok(false);
    };
    let src = open_source(&ledger_root(state)).map_err(|e| io("open the seats' folder", e))?;
    // A person's row has its host's config folder beside its home, a made seat in its home.
    let config = |seat: OwnedFd| match safe_open::dir_at(&seat, "config")? {
        Some(config) => Ok(Some(config)),
        None => safe_open::walk(seat, &["home", ".config", "punktfunk"]),
    };
    let stats = |src: Option<&OwnedFd>, copy: &OwnedFd| {
        sync_file(src, copy, PLAY_STATS, reader, MAX_TRUST_BYTES)
    };
    let seats = |src: Option<&OwnedFd>, copy: &OwnedFd| {
        let mut found = folders(src, &Cell::new(MAX_TREE_NAMES), config)?;
        found.retain(|(name, _)| SeatId::parse(name).is_ok());
        sync_each(found, copy, reader, &stats)
    };
    sync_dir(src.as_ref(), &dst, SEAT_STATS, reader, &seats)
        .map_err(|e| io("copy the seats' play stats", e))
}

/// Brings the box's library in a seat's trust copy level with [`box_library_dir`]: the seat's
/// `PUNKTFUNK_LIBRARY_DIR`. Of [`LIBRARY_PROFILES`] it holds only the folder of the profile the
/// door's `profiles.json` in `box_dir` puts on this seat ([`seat_profile`]). Only a `made` seat
/// gets the owner's adopted emulators ([`adoptions::LIST`]): a person runs their own. Never the
/// owner's row, whose host writes the library it reads.
pub(super) fn refresh_seat_library(
    box_dir: &Path,
    state: &Path,
    id: &SeatId,
    reader: Reader,
    made: bool,
) -> Result<bool, BackendError> {
    let io = |what: &str, e| io_err("trust_copy", what, e);
    let (dst, reader) =
        open_copy(&trust_dir(state, id), reader).map_err(|e| io("open the trust copy", e))?;
    let src = open_source(&box_library_dir(state)).map_err(|e| io("open the box library", e))?;
    let own = seat_profile(box_dir, id);
    let library = sync_library(src.as_ref(), &dst, reader, &|p| own.as_deref() == Some(p))
        .map_err(|e| io("copy the box library", e));
    let list = src.as_ref().filter(|_| made);
    let adopted = sync_file(list, &dst, adoptions::LIST, reader, MAX_TRUST_BYTES)
        .map_err(|e| io("copy the adoptions list", e));
    Ok(library? | adopted?)
}

/// The profile seat `id` plays: the first in `box_dir`'s `profiles.json` whose `os_account` is
/// `{"kind": "seat", "seat": id}`, as its host picks its own. Read from the door's file, never
/// the trust copy: a person owns theirs. A file [`safe_open`] refuses, one over
/// [`MAX_TRUST_BYTES`] or not `{"profiles": [...]}`, and an id that is not 12 lowercase hex,
/// name none.
fn seat_profile(box_dir: &Path, id: &SeatId) -> Option<String> {
    lock_holder(box_dir, id, false).flatten()
}

/// The profile whose lock seat `id` follows. It comes from the door's `profiles.json`, read as
/// [`seat_profile`] reads it.
///
/// - Without `owner`: the seat's own profile.
/// - With `owner`: the owner's profile, which is the first profile on the box's own session.
///   Every profile that shares that desktop opens with that profile's lock.
///
/// Returns `None` when the file can't be read, and `Some(None)` when no profile with a valid id
/// plays there.
pub(super) fn lock_holder(box_dir: &Path, id: &SeatId, owner: bool) -> Option<Option<String>> {
    #[derive(serde::Deserialize)]
    struct File {
        profiles: Vec<serde_json::Value>,
    }
    let (bytes, _) = safe_open::read(&box_dir.join("profiles.json"), MAX_TRUST_BYTES).ok()??;
    let file: File = serde_json::from_slice(&bytes).ok()?;
    let plays = |p: &&serde_json::Value| {
        let account = &p["os_account"];
        match owner {
            true => account["kind"] == "operator",
            false => account["kind"] == "seat" && account["seat"] == id.as_str(),
        }
    };
    let first = file.profiles.iter().find(plays);
    let id = first
        .and_then(|p| p["id"].as_str())
        .filter(|p| profile_id(p));
    Some(id.map(str::to_owned))
}

/// A profile id as the host mints it: 12 lowercase hex.
fn profile_id(name: &str) -> bool {
    name.len() == 12 && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Removes the box's library: the owner's row is gone, and so is the door it was for.
pub(super) fn remove_box_library(state: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(box_library_dir(state)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// The library files, the metadata folder, the folders of the profiles `profile` admits, the
/// plugins' grants and the firmware they staged, from `src` into `dst`, for `reader`. An item
/// that can't be copied keeps its last good copy and the rest still follow; the first failure is
/// the answer.
fn sync_library(
    src: Option<&OwnedFd>,
    dst: &OwnedFd,
    reader: Reader,
    profile: &dyn Fn(&str) -> bool,
) -> std::io::Result<bool> {
    let mut tally = Tally::default();
    for name in LIBRARY_FILES {
        tally.note(sync_file(src, dst, name, reader, MAX_LIBRARY_BYTES));
    }
    let metadata = sync_flat_dir(src, dst, LIBRARY_METADATA, reader, MAX_LIBRARY_BYTES);
    tally.note(metadata);
    tally.note(sync_profiles(src, dst, reader, profile));
    tally.note(sub(src, PLUGIN_RUN).and_then(|run| {
        sync_dir(run.as_ref(), dst, PLUGIN_RUN, reader, &|run, copy| {
            sync_file(run, copy, PLUGIN_GRANTS, reader, MAX_TRUST_BYTES)
        })
    }));
    tally.note(sync_firmware(src, dst, reader));
    tally.answer()
}

/// Whether any step changed its copy, and the first step that failed.
#[derive(Default)]
struct Tally {
    changed: bool,
    first: Option<std::io::Error>,
}

impl Tally {
    fn note(&mut self, step: std::io::Result<bool>) {
        match step {
            Ok(did) => self.changed |= did,
            Err(e) => {
                self.first.get_or_insert(e);
            }
        }
    }

    fn answer(self) -> std::io::Result<bool> {
        self.first.map_or(Ok(self.changed), Err)
    }
}

/// [`LIBRARY_PROFILES`] from `src` into `dst`: the folder of each profile id `keep` admits,
/// holding [`PROFILE_FILES`] alone, and every other folder in `dst` emptied and removed. A name
/// that is no profile id, or a link or file where a folder belongs, counts as absent, and so
/// does a name past the first [`MAX_TREE_NAMES`]. A folder on its way out loses the temp a
/// cut-short copy left too.
fn sync_profiles(
    src: Option<&OwnedFd>,
    dst: &OwnedFd,
    reader: Reader,
    keep: &dyn Fn(&str) -> bool,
) -> std::io::Result<bool> {
    let files = |src: Option<&OwnedFd>, copy: &OwnedFd| {
        let mut tally = Tally::default();
        for name in PROFILE_FILES {
            tally.note(sync_file(src, copy, name, reader, MAX_LIBRARY_BYTES));
            if src.is_none() {
                tally.note(unlink(copy, &format!("{name}.tmp")));
            }
        }
        tally.answer()
    };
    let profiles = |src: Option<&OwnedFd>, copy: &OwnedFd| {
        let mut found = folders(src, &Cell::new(MAX_TREE_NAMES), |dir| Ok(Some(dir)))?;
        found.retain(|(name, _)| profile_id(name) && keep(name));
        sync_each(found, copy, reader, &files)
    };
    let src = sub(src, LIBRARY_PROFILES)?;
    sync_dir(src.as_ref(), dst, LIBRARY_PROFILES, reader, &profiles)
}

/// `plugin-state/<provider>/firmware/<platform>/<file>` from `src` into `dst`: what a plugin
/// staged for an emulator. Each folder is opened through the one above it and only those are;
/// a provider's other entries, and anything deeper than a platform's files, are never read.
///
/// The plugin fills its own state folder, so each provider's walk has its own [`Budget`], and
/// every provider's rewrites share the pass's [`MAX_PASS_REWRITE_BYTES`]. The providers walked
/// are the first [`MAX_TREE_NAMES`] names of `plugin-state`.
fn sync_firmware(src: Option<&OwnedFd>, dst: &OwnedFd, reader: Reader) -> std::io::Result<bool> {
    let rewrite = Cell::new(MAX_PASS_REWRITE_BYTES);
    let firmware = |src: Option<&OwnedFd>, copy: &OwnedFd| {
        let budget = Budget::tree(&rewrite);
        let platform = |src: Option<&OwnedFd>, copy: &OwnedFd| {
            sync_files(src, copy, reader, MAX_FIRMWARE_BYTES, &budget)
        };
        let found = folders(src, &budget.names, |dir| Ok(Some(dir)))?;
        sync_each(found, copy, reader, &platform)
    };
    let provider =
        |src: Option<&OwnedFd>, copy: &OwnedFd| sync_dir(src, copy, FIRMWARE, reader, &firmware);
    let state = |src: Option<&OwnedFd>, copy: &OwnedFd| {
        let providers = Cell::new(MAX_TREE_NAMES);
        let found = folders(src, &providers, |dir| safe_open::dir_at(&dir, FIRMWARE))?;
        sync_each(found, copy, reader, &provider)
    };
    let src = sub(src, PLUGIN_STATE)?;
    sync_dir(src.as_ref(), dst, PLUGIN_STATE, reader, &state)
}

/// What a copied folder is filled with: its source's handle, `None` once the source is gone,
/// and the copy's.
type Fill<'a> = &'a dyn Fn(Option<&OwnedFd>, &OwnedFd) -> std::io::Result<bool>;

/// `name` in `src`, a folder and not a link. `None` when either is absent.
fn sub(src: Option<&OwnedFd>, name: &str) -> std::io::Result<Option<OwnedFd>> {
    match src {
        Some(src) => safe_open::dir_at(src, name),
        None => Ok(None),
    }
}

/// The folders in `src` with a safe name, each as `open` takes it on from its handle. An entry
/// that is no folder, or that `open` refuses or finds nothing in, is left out. Each name `src`
/// lists takes one of `left` ([`names_within`]).
fn folders(
    src: Option<&OwnedFd>,
    left: &Cell<usize>,
    open: impl Fn(OwnedFd) -> std::io::Result<Option<OwnedFd>>,
) -> std::io::Result<Vec<(String, OwnedFd)>> {
    let Some(src) = src else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for name in (names_within(src, left)?.into_iter()).filter(|n| safe_name(n)) {
        if let Ok(Some(dir)) = safe_open::dir_at(src, &name)
            && let Ok(Some(next)) = open(dir)
        {
            out.push((name, next));
        }
    }
    Ok(out)
}

/// Every folder in `dst` not in `found` emptied and removed, then each of `found` copied into
/// `dst` through `fill`. A folder that fails keeps what it has and stops none after it; the
/// first failure is the answer.
fn sync_each(
    found: Vec<(String, OwnedFd)>,
    dst: &OwnedFd,
    reader: Reader,
    fill: Fill<'_>,
) -> std::io::Result<bool> {
    let mut tally = Tally::default();
    for name in names(dst)? {
        if found.iter().all(|(kept, _)| *kept != name) {
            tally.note(sync_dir(None, dst, &name, reader, fill));
        }
    }
    for (name, src) in &found {
        tally.note(sync_dir(Some(src), dst, name, reader, fill));
    }
    tally.answer()
}

/// The folder `name` in `dst` level with `src`, its source already opened: made for `reader`
/// and filled through `fill`, or, with no source, emptied through `fill` and removed. A folder
/// that `reader` refuses ([`Reader::claim`]) is an error, and stays as it is.
fn sync_dir(
    src: Option<&OwnedFd>,
    dst: &OwnedFd,
    name: &str,
    reader: Reader,
    fill: Fill<'_>,
) -> std::io::Result<bool> {
    if src.is_some() {
        let mode = Mode::from_raw_mode(reader.dir_mode() as _);
        match rustix::fs::mkdirat(dst, name, mode) {
            Ok(()) => {}
            Err(e) if e == rustix::io::Errno::EXIST => {}
            Err(e) => return Err(e.into()),
        }
    }
    let Some(copies) = safe_open::dir_at(dst, name)? else {
        return Ok(false);
    };
    reader.claim(&copies, name)?;
    if src.is_some() {
        reader.hand(&copies, true)?;
    }
    let changed = fill(src, &copies)?;
    if src.is_none() {
        let _ = rustix::fs::unlinkat(dst, name, AtFlags::REMOVEDIR);
    }
    Ok(changed)
}

/// A directory a copy is taken from, `None` when it doesn't exist.
pub(super) fn open_source(dir: &Path) -> std::io::Result<Option<OwnedFd>> {
    match safe_open::dir(dir) {
        Ok(src) => Ok(Some(src)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// The names in `dir`, without `.` and `..`; a name that is not UTF-8 is left out.
pub(super) fn names(dir: &OwnedFd) -> std::io::Result<Vec<String>> {
    names_within(dir, &Cell::new(usize::MAX))
}

/// The names in `dir` as [`names`] lists them. Every entry but `.` and `..` takes one of `left`,
/// a name that is not UTF-8 too, and the listing stops when `left` runs out.
fn names_within(dir: &OwnedFd, left: &Cell<usize>) -> std::io::Result<Vec<String>> {
    let mut out = Vec::new();
    for entry in rustix::fs::Dir::read_from(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_bytes();
        if matches!(name, b"." | b"..") {
            continue;
        }
        let Some(rest) = left.get().checked_sub(1) else {
            break;
        };
        left.set(rest);
        if let Ok(name) = std::str::from_utf8(name) {
            out.push(name.to_owned());
        }
    }
    Ok(out)
}

/// Mirrors the flat directory `dir` of `src` into `dst` ([`sync_files`]), within one
/// [`Budget`] and the rewrites of one pass. A link where the directory should be is refused.
pub(super) fn sync_flat_dir(
    src: Option<&OwnedFd>,
    dst: &OwnedFd,
    dir: &str,
    reader: Reader,
    max: u64,
) -> std::io::Result<bool> {
    let src = sub(src, dir)?;
    let rewrite = Cell::new(MAX_PASS_REWRITE_BYTES);
    let budget = Budget::tree(&rewrite);
    sync_dir(src.as_ref(), dst, dir, reader, &|src, copies| {
        sync_files(src, copies, reader, max, &budget)
    })
}

/// Copies each file of `src` with a safe name into `copies`, and drops every copy whose source
/// is gone or isn't such a file. A file takes at most `max` bytes and what `budget` has left of
/// its bytes; each name `src` lists takes one of its names ([`names_within`]). Once the pass's
/// rewrites are spent, a changed file within those limits keeps its last copy. A copy refused
/// for growing past `max` while it was written spends `max` of the pass's rewrite bytes.
fn sync_files(
    src: Option<&OwnedFd>,
    copies: &OwnedFd,
    reader: Reader,
    max: u64,
    budget: &Budget<'_>,
) -> std::io::Result<bool> {
    let mut wanted = HashSet::new();
    let mut changed = false;
    if let Some(src) = src {
        let listed = names_within(src, &budget.names)?;
        for name in listed.into_iter().filter(|n| safe_name(n)) {
            let max = max.min(budget.bytes.get());
            // A link, a second link or an entry over `max` is skipped, not copied and not fatal.
            let kept = if budget.rewrite.get() > 0 {
                let copied = sync_file(Some(src), copies, &name, reader, max);
                if copied
                    .as_ref()
                    .is_err_and(|e| e.kind() == ErrorKind::InvalidData)
                {
                    budget.rewrite.set(budget.rewrite.get().saturating_sub(max));
                }
                copied.ok()
            } else {
                matches!(safe_open::file_at(src, &name, max), Ok(Some(_))).then_some(false)
            };
            let Some(did) = kept else { continue };
            let size = rustix::fs::statat(copies, name.as_str(), AtFlags::SYMLINK_NOFOLLOW)
                .map_or(0, |st| st.st_size as u64);
            let spend = |left: &Cell<u64>| left.set(left.get().saturating_sub(size));
            if did {
                spend(budget.rewrite);
            }
            spend(&budget.bytes);
            changed |= did;
            wanted.insert(name);
        }
    }
    for name in names(copies)? {
        if !wanted.contains(&name) {
            changed |= unlink(copies, &name)?;
        }
    }
    Ok(changed)
}

/// A file name that is one plain path component: letters, digits, `.`, `_` and `-`.
fn safe_name(name: &str) -> bool {
    !matches!(name, "." | "..")
        && !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::linux::accounts::Passwd;
    use crate::linux::layout::{ensure_person_dirs, person_config_dir, seat_dir};
    use crate::linux::trust_copy::tests::{id, keeps_acls, mode, own_gid};
    use crate::linux::trust_copy::{copy_person_pin, refresh_trust, AVATARS, TRUST_FILES};
    use std::os::unix::fs::MetadataExt as _;

    /// The box's library follows the owner's own files and reaches a seat's trust copy, without
    /// the play stats and first-seen times. Nothing else in the owner's config folder is copied.
    #[test]
    fn the_box_library_follows_the_owner_into_each_seat() {
        let temp = tempfile::tempdir().unwrap();
        let (home, state) = (temp.path().join("home"), temp.path().join("state"));
        let config = home.join(".config/punktfunk");
        std::fs::create_dir_all(config.join("library-metadata")).unwrap();
        std::fs::create_dir(&state).unwrap();
        std::fs::write(config.join("library.json"), r#"{"entries":[]}"#).unwrap();
        std::fs::write(config.join("library-metadata/sgdb.json"), "{}").unwrap();
        std::fs::write(config.join("library-stats.json"), "{}").unwrap();
        std::fs::write(config.join("title-first-seen.json"), "{}").unwrap();
        std::fs::write(config.join("mgmt-token"), "secret").unwrap();
        let (run, romm) = (config.join("plugin-run"), config.join("plugin-state/romm"));
        std::fs::create_dir_all(&run).unwrap();
        std::fs::write(run.join("plugin-grants.json"), r#"{"romm":{"grants":[]}}"#).unwrap();
        std::fs::write(run.join("plugin-tokens.json"), "secret").unwrap();
        for dir in ["firmware/ps2/deeper", "firmware/psx", "cache"] {
            std::fs::create_dir_all(romm.join(dir)).unwrap();
        }
        std::fs::write(romm.join("firmware/ps2/scph39001.bin"), "bios").unwrap();
        std::fs::write(romm.join("firmware/ps2/deeper/x.bin"), "too deep").unwrap();
        std::fs::write(romm.join("firmware/psx/scph5501.bin"), "bios").unwrap();
        std::fs::write(romm.join("firmware/token.json"), "secret").unwrap();
        std::fs::write(romm.join("token.json"), "secret").unwrap();
        std::fs::write(romm.join("cache/x"), "x").unwrap();
        std::fs::create_dir_all(config.join("plugin-state/steam")).unwrap();
        std::fs::write(config.join("plugin-state/steam/key"), "secret").unwrap();
        std::fs::write(config.join("plugin-state/runner.refused"), "x").unwrap();
        let reader = Reader::group(own_gid(&home));

        assert!(refresh_box_library(&home, &state, reader).unwrap());
        let copy = box_library_dir(&state);
        assert_eq!(mode(&copy), 0o750);
        assert_eq!(mode(&copy.join("library.json")), 0o640);
        assert!(copy.join("library-metadata/sgdb.json").exists());
        assert_eq!(mode(&copy.join(PLAY_STATS)), 0o640);
        assert_eq!(mode(&copy.join(FIRST_SEEN)), 0o640);
        for kept in ["mgmt-token", "plugin-run/plugin-tokens.json"] {
            assert!(!copy.join(kept).exists(), "{kept} stays the owner's");
        }
        assert!(
            !refresh_box_library(&home, &state, reader).unwrap(),
            "unchanged is a no-op"
        );

        // Only a made seat gets the owner's adopted emulators; a person's copy loses them.
        std::fs::write(copy.join(adoptions::LIST), "[]").unwrap();
        assert!(refresh_seat_library(&home, &state, &id(), reader, true).unwrap());
        let trust = trust_dir(&state, &id());
        assert!(trust.join(adoptions::LIST).exists());
        assert!(refresh_seat_library(&home, &state, &id(), reader, false).unwrap());
        assert!(!trust.join(adoptions::LIST).exists());
        assert!(trust.join("library.json").exists());
        assert!(trust.join("library-metadata/sgdb.json").exists());
        assert!(!trust.join(PLAY_STATS).exists(), "the door's alone");
        assert!(!trust.join(FIRST_SEEN).exists(), "the door's alone");
        let state_copy = trust.join("plugin-state");
        for copied in [copy.clone(), trust.clone()] {
            assert!(copied.join("plugin-run/plugin-grants.json").exists());
            assert!(!copied.join("plugin-run/plugin-tokens.json").exists());
            let fw = copied.join("plugin-state/romm/firmware");
            assert_eq!(
                std::fs::read_to_string(fw.join("ps2/scph39001.bin")).unwrap(),
                "bios"
            );
            assert_eq!(mode(&fw.join("ps2/scph39001.bin")), 0o640);
            assert!(fw.join("psx/scph5501.bin").exists());
        }
        // Only `<provider>/firmware/<platform>/<file>` crosses: no token beside the firmware or
        // above it, no cache, no deeper folder, no provider without firmware.
        let mut crossed: Vec<String> = Vec::new();
        let mut walk = vec![state_copy.clone()];
        while let Some(dir) = walk.pop() {
            for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                let path = entry.path();
                let rel = path.strip_prefix(&state_copy).unwrap();
                crossed.push(rel.to_string_lossy().into_owned());
                if path.is_dir() {
                    walk.push(path);
                }
            }
        }
        crossed.sort();
        assert_eq!(
            crossed,
            [
                "romm",
                "romm/firmware",
                "romm/firmware/ps2",
                "romm/firmware/ps2/scph39001.bin",
                "romm/firmware/psx",
                "romm/firmware/psx/scph5501.bin",
            ]
        );

        // A file the owner drops leaves both copies, and so does a platform or the grants.
        std::fs::remove_file(config.join("library-metadata/sgdb.json")).unwrap();
        std::fs::remove_dir_all(romm.join("firmware/psx")).unwrap();
        std::fs::remove_file(run.join("plugin-grants.json")).unwrap();
        assert!(refresh_box_library(&home, &state, reader).unwrap());
        assert!(refresh_seat_library(&home, &state, &id(), reader, true).unwrap());
        assert!(!trust.join("library-metadata/sgdb.json").exists());
        assert!(!trust.join("plugin-state/romm/firmware/psx").exists());
        assert!(!trust.join("plugin-run/plugin-grants.json").exists());

        // A platform the plugin links elsewhere is not followed, and its copy goes.
        let elsewhere = temp.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        std::fs::write(elsewhere.join("shadow"), "root only").unwrap();
        std::fs::remove_dir_all(romm.join("firmware/ps2")).unwrap();
        std::os::unix::fs::symlink(&elsewhere, romm.join("firmware/ps2")).unwrap();
        assert!(refresh_box_library(&home, &state, reader).unwrap());
        assert!(!copy.join("plugin-state/romm/firmware/ps2").exists());

        remove_box_library(&state).unwrap();
        assert!(!copy.exists());
        assert!(refresh_seat_library(&home, &state, &id(), reader, true).unwrap());
        assert!(!trust.join("library.json").exists());
        assert!(!state_copy.exists());
    }

    /// A made seat's config folder and a person's row's, each with play stats, and an empty box
    /// library in `state`.
    fn two_seats(state: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
        let made = seat_dir(state, &id()).join("home/.config/punktfunk");
        let person = person_config_dir(state, &SeatId::parse(OTHER_SEAT).unwrap());
        for dir in [&made, &person, &box_library_dir(state)] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(made.join(PLAY_STATS), "made").unwrap();
        std::fs::write(person.join(PLAY_STATS), "person").unwrap();
        (made, person)
    }

    /// The door finds every seat's play stats beside the library, a made seat's and a person's
    /// row's. No seat gets them, nothing else in a seat's config folder is copied, and a seat that
    /// is gone takes its copy along.
    #[test]
    fn the_door_gets_every_seat_s_play_stats() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let reader = Reader::group(own_gid(temp.path()));
        assert!(
            !refresh_seat_stats(&state, reader).unwrap(),
            "no box library"
        );
        let (_, person) = two_seats(&state);
        std::fs::write(person.join("mgmt-token"), "secret").unwrap();
        std::fs::create_dir_all(ledger_root(&state).join("hosts/config")).unwrap();

        assert!(refresh_seat_stats(&state, reader).unwrap());
        let copy = box_library_dir(&state).join(SEAT_STATS);
        assert_eq!(listing(&copy), [id().as_str(), OTHER_SEAT]);
        for (seat, text) in [(id().as_str(), "made"), (OTHER_SEAT, "person")] {
            assert_eq!(listing(&copy.join(seat)), [PLAY_STATS]);
            let file = copy.join(seat).join(PLAY_STATS);
            assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
            assert_eq!((mode(&copy.join(seat)), mode(&file)), (0o750, 0o640));
        }
        assert!(
            !refresh_seat_stats(&state, reader).unwrap(),
            "unchanged is a no-op"
        );
        refresh_seat_library(temp.path(), &state, &id(), reader, true).unwrap();
        assert!(!trust_dir(&state, &id()).join(SEAT_STATS).exists());

        std::fs::remove_dir_all(seat_dir(&state, &id())).unwrap();
        assert!(refresh_seat_stats(&state, reader).unwrap());
        assert_eq!(listing(&copy), [OTHER_SEAT]);
    }

    /// Play stats that are a link, have a second name, are over the cap or sit behind a linked
    /// folder are not copied. The other seat's follow all the same, and a seat that had a good
    /// copy keeps it.
    #[test]
    fn a_seat_spoils_its_own_play_stats_alone() {
        use std::os::unix::fs::symlink;
        type Spoil = fn(file: &Path, secret: &Path);
        let spoils: [(&str, Spoil); 4] = [
            ("a link", |file, secret| symlink(secret, file).unwrap()),
            ("a second name", |file, secret| {
                std::fs::hard_link(secret, file).unwrap();
            }),
            ("over the cap", |file, _| {
                let big = std::fs::File::create(file).unwrap();
                big.set_len(MAX_TRUST_BYTES + 1).unwrap();
            }),
            ("a linked folder", |file, secret| {
                let config = file.parent().unwrap();
                std::fs::remove_dir(config).unwrap();
                symlink(secret.parent().unwrap(), config).unwrap();
            }),
        ];
        for (what, spoil) in spoils {
            let temp = tempfile::tempdir().unwrap();
            let state = temp.path().join("state");
            let reader = Reader::group(own_gid(temp.path()));
            let (made, person) = two_seats(&state);
            let secret = temp.path().join("secret").join(PLAY_STATS);
            std::fs::create_dir(secret.parent().unwrap()).unwrap();
            std::fs::write(&secret, "root only").unwrap();
            std::fs::remove_file(made.join(PLAY_STATS)).unwrap();
            spoil(&made.join(PLAY_STATS), &secret);

            let _ = refresh_seat_stats(&state, reader);
            let copy = box_library_dir(&state).join(SEAT_STATS);
            assert!(
                !copy.join(id().as_str()).join(PLAY_STATS).exists(),
                "{what}"
            );
            let theirs = copy.join(OTHER_SEAT).join(PLAY_STATS);
            assert_eq!(
                std::fs::read_to_string(&theirs).unwrap(),
                "person",
                "{what}"
            );

            std::fs::remove_file(person.join(PLAY_STATS)).unwrap();
            symlink(&secret, person.join(PLAY_STATS)).unwrap();
            let error = refresh_seat_stats(&state, reader).unwrap_err();
            assert_eq!(error.code, "seat_stats", "{what}");
            assert_eq!(
                std::fs::read_to_string(&theirs).unwrap(),
                "person",
                "{what}"
            );
        }
    }

    pub(in crate::linux) const ANNA: &str = "a1a1a1a1a1a1";
    const BEN: &str = "b2b2b2b2b2b2";
    pub(in crate::linux) const OTHER_SEAT: &str = "fedcba9876543210fedcba9876543210";

    /// The door's `profiles.json`: the owner, Anna on `anna`'s seat, Ben on `ben`'s.
    pub(in crate::linux) fn profiles_on(box_dir: &Path, anna: &str, ben: &str) {
        let file = serde_json::json!({"version": 1, "profiles": [
            {"id": "c3c3c3c3c3c3", "display_name": "Owner", "os_account": {"kind": "operator"}},
            {"id": ANNA, "display_name": "Anna", "os_account": {"kind": "seat", "seat": anna}},
            {"id": BEN, "display_name": "Ben", "os_account": {"kind": "seat", "seat": ben}},
        ]});
        std::fs::write(box_dir.join("profiles.json"), file.to_string()).unwrap();
    }

    /// The names in `dir`, sorted; none when it is absent.
    fn listing(dir: &Path) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    /// The door's copy holds every profile's layer; a seat's trust copy holds its own profile's
    /// alone and drops a folder that stops being its own.
    #[test]
    fn a_seat_gets_its_own_profile_s_layer_and_no_other() {
        let temp = tempfile::tempdir().unwrap();
        let (home, state, box_dir) = (
            temp.path().join("home"),
            temp.path().join("state"),
            temp.path().join("box"),
        );
        let layer = home.join(".config/punktfunk").join(LIBRARY_PROFILES);
        for dir in [
            layer.join(ANNA),
            layer.join(BEN),
            state.clone(),
            box_dir.clone(),
        ] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(layer.join(ANNA).join("library-hidden.json"), "[1]").unwrap();
        std::fs::write(layer.join(ANNA).join("session-settings.json"), "{}").unwrap();
        std::fs::write(layer.join(ANNA).join("own-titles.json"), "{}").unwrap();
        std::fs::write(layer.join(ANNA).join("own-metadata.json"), "{}").unwrap();
        std::fs::write(layer.join(ANNA).join("notes.txt"), "not a store").unwrap();
        std::fs::write(layer.join(BEN).join("library-picks.json"), "{}").unwrap();
        profiles_on(&box_dir, id().as_str(), OTHER_SEAT);
        let door = Reader::group(own_gid(&home));
        assert!(refresh_box_library(&home, &state, door).unwrap());
        let copy = box_library_dir(&state).join(LIBRARY_PROFILES);
        assert_eq!(listing(&copy), [ANNA, BEN]);
        assert_eq!(mode(&copy.join(ANNA)), 0o750);
        assert_eq!(mode(&copy.join(ANNA).join("library-hidden.json")), 0o640);
        assert_eq!(
            listing(&copy.join(ANNA)),
            [
                "library-hidden.json",
                "own-metadata.json",
                "own-titles.json",
                "session-settings.json"
            ],
            "the stores alone"
        );

        let me = std::fs::metadata(&home).unwrap();
        let seat = Reader::person(me.uid(), me.gid());
        let seat_copy = |box_dir: &Path| refresh_seat_library(box_dir, &state, &id(), seat, true);
        assert!(seat_copy(&box_dir).unwrap());
        let trust = trust_dir(&state, &id()).join(LIBRARY_PROFILES);
        assert_eq!(listing(&trust), [ANNA]);
        // With ACLs root owns the copy, and the account reads it through its entry.
        let (folder, file) = if keeps_acls(&state) {
            (0o750, 0o640)
        } else {
            (0o700, 0o600)
        };
        assert_eq!(mode(&trust.join(ANNA)), folder);
        assert_eq!(
            std::fs::read_to_string(trust.join(ANNA).join("library-hidden.json")).unwrap(),
            "[1]"
        );
        assert_eq!(mode(&trust.join(ANNA).join("library-hidden.json")), file);
        assert_eq!(mode(&trust.join(ANNA).join("own-titles.json")), file);
        assert!(!seat_copy(&box_dir).unwrap(), "unchanged is a no-op");

        // The seat becomes Ben's: Anna's folder goes, with what a cut-short copy left.
        std::fs::write(trust.join(ANNA).join("library-picks.json.tmp"), "{").unwrap();
        profiles_on(&box_dir, OTHER_SEAT, id().as_str());
        assert!(seat_copy(&box_dir).unwrap());
        assert_eq!(listing(&trust), [BEN]);

        // No profile plays the seat, or the door's file is gone: no profile's folder.
        profiles_on(&box_dir, OTHER_SEAT, OTHER_SEAT);
        assert!(seat_copy(&box_dir).unwrap());
        assert!(listing(&trust).is_empty());
        profiles_on(&box_dir, id().as_str(), OTHER_SEAT);
        assert!(seat_copy(&box_dir).unwrap());
        assert!(seat_copy(&temp.path().join("gone")).unwrap());
        assert!(listing(&trust).is_empty());

        // The owner's host drops Anna's layer: it leaves the door's copy, then the seat's.
        assert!(seat_copy(&box_dir).unwrap());
        std::fs::remove_dir_all(layer.join(ANNA)).unwrap();
        assert!(refresh_box_library(&home, &state, door).unwrap());
        assert_eq!(listing(&copy), [BEN]);
        assert!(seat_copy(&box_dir).unwrap());
        assert!(listing(&trust).is_empty());
    }

    /// These never cross into the copy: a link, a file where a folder belongs, a name that is not
    /// a profile id, and a store that is a link, a folder or over its size cap. The rest of the
    /// layer is still copied.
    #[test]
    fn hostile_profile_entries_are_not_copied() {
        let temp = tempfile::tempdir().unwrap();
        let (home, state, box_dir) = (
            temp.path().join("home"),
            temp.path().join("state"),
            temp.path().join("box"),
        );
        let layer = home.join(".config/punktfunk").join(LIBRARY_PROFILES);
        let (anna, secret) = (layer.join(ANNA), temp.path().join("secret"));
        for dir in [&anna, &state, &box_dir, &secret] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(secret.join("library-hidden.json"), "root only").unwrap();
        std::os::unix::fs::symlink(
            secret.join("library-hidden.json"),
            anna.join("library-hidden.json"),
        )
        .unwrap();
        std::fs::create_dir(anna.join("library-overrides.json")).unwrap();
        let big = std::fs::File::create(anna.join("library-picks.json")).unwrap();
        big.set_len(MAX_LIBRARY_BYTES + 1).unwrap();
        std::fs::write(anna.join("library-scanners.json"), "{}").unwrap();
        std::os::unix::fs::symlink(&secret, layer.join(BEN)).unwrap();
        std::fs::write(layer.join("d4d4d4d4d4d4"), "a file").unwrap();
        for name in ["A1A1A1A1A1A1", "notaprofile", "a1a1a1a1a1a1a1"] {
            std::fs::create_dir(layer.join(name)).unwrap();
            std::fs::write(layer.join(name).join("library-hidden.json"), "[]").unwrap();
        }
        let door = Reader::group(own_gid(&home));
        let error = refresh_box_library(&home, &state, door).unwrap_err();
        assert_eq!(error.code, "box_library");
        let copy = box_library_dir(&state).join(LIBRARY_PROFILES);
        assert_eq!(listing(&copy), [ANNA]);
        assert_eq!(listing(&copy.join(ANNA)), ["library-scanners.json"]);

        profiles_on(&box_dir, id().as_str(), OTHER_SEAT);
        assert!(refresh_seat_library(&box_dir, &state, &id(), door, true).unwrap());
        let trust = trust_dir(&state, &id()).join(LIBRARY_PROFILES);
        assert_eq!(listing(&trust.join(ANNA)), ["library-scanners.json"]);

        // A linked layer folder is refused whole: the copies keep what they had.
        std::fs::remove_dir_all(&layer).unwrap();
        std::os::unix::fs::symlink(&secret, &layer).unwrap();
        assert!(refresh_box_library(&home, &state, door).is_err());
        assert_eq!(listing(&copy), [ANNA]);
    }

    /// A seat's profile is the one whose account names that seat. The owner's row, a light seat,
    /// an id that is no profile id, and a door file that is a link or no JSON name none.
    #[test]
    fn a_seat_s_profile_comes_from_the_door_s_file_alone() {
        let temp = tempfile::tempdir().unwrap();
        let box_dir = temp.path();
        assert_eq!(seat_profile(box_dir, &id()), None, "no file");
        profiles_on(box_dir, id().as_str(), OTHER_SEAT);
        assert_eq!(seat_profile(box_dir, &id()).as_deref(), Some(ANNA));
        let other = SeatId::parse(OTHER_SEAT).unwrap();
        assert_eq!(seat_profile(box_dir, &other).as_deref(), Some(BEN));

        let file = |rows: serde_json::Value| {
            let file = serde_json::json!({ "profiles": rows });
            std::fs::write(box_dir.join("profiles.json"), file.to_string()).unwrap();
            seat_profile(box_dir, &id())
        };
        let seat = serde_json::json!({"kind": "seat", "seat": id().as_str()});
        for bad in [
            "../a1a1a1a1a",
            "A1A1A1A1A1A1",
            "a1a1a1a1a1a1/..",
            "operator",
            "",
        ] {
            let rows = serde_json::json!([{"id": bad, "os_account": seat}]);
            assert_eq!(file(rows), None, "{bad}");
        }
        let light = serde_json::json!([{"id": ANNA, "os_account": {"kind": "seat"}}]);
        assert_eq!(file(light), None, "a light seat");
        let owner = serde_json::json!([{"id": ANNA, "os_account": {"kind": "operator"}}]);
        assert_eq!(file(owner), None, "the owner's");

        std::fs::write(box_dir.join("profiles.json"), "not json").unwrap();
        assert_eq!(seat_profile(box_dir, &id()), None);
        let real = temp.path().join("real.json");
        profiles_on(box_dir, id().as_str(), OTHER_SEAT);
        std::fs::rename(box_dir.join("profiles.json"), &real).unwrap();
        std::os::unix::fs::symlink(&real, box_dir.join("profiles.json")).unwrap();
        assert_eq!(seat_profile(box_dir, &id()), None, "a link");
    }

    /// The owner's display policy and graphics card pick travel with the library: into the copy
    /// the door reads, and from there into a seat's trust copy, never from the door's own
    /// directory.
    #[test]
    fn the_owner_s_settings_reach_the_door_and_the_seats() {
        let temp = tempfile::tempdir().unwrap();
        let (home, state, box_dir) = (
            temp.path().join("home"),
            temp.path().join("state"),
            temp.path().join("box"),
        );
        let config = home.join(".config/punktfunk");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::create_dir_all(&state).unwrap();
        std::fs::create_dir_all(&box_dir).unwrap();
        std::fs::write(config.join("library.json"), "{}").unwrap();
        for name in ["display-settings.json", "gpu-settings.json"] {
            std::fs::write(config.join(name), format!("owner's {name}")).unwrap();
            std::fs::write(box_dir.join(name), format!("door's {name}")).unwrap();
        }
        let reader = Reader::group(own_gid(&home));
        assert!(refresh_box_library(&home, &state, reader).unwrap());
        assert!(refresh_trust(&box_dir, &state, &id(), reader).unwrap());
        for name in ["display-settings.json", "gpu-settings.json"] {
            for dir in [box_library_dir(&state), trust_dir(&state, &id())] {
                let copy = std::fs::read_to_string(dir.join(name)).unwrap();
                assert_eq!(copy, format!("owner's {name}"));
            }
        }
    }

    /// An owner's config folder that isn't there, as in a home not mounted yet, keeps the copy
    /// the door serves; a link among the owner's files is refused and not followed.
    #[test]
    fn the_box_library_survives_a_missing_home_and_refuses_a_link() {
        let temp = tempfile::tempdir().unwrap();
        let (home, state) = (temp.path().join("home"), temp.path().join("state"));
        let config = home.join(".config/punktfunk");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::create_dir(&state).unwrap();
        std::fs::write(config.join("library.json"), "{}").unwrap();
        let reader = Reader::group(own_gid(&home));
        assert!(refresh_box_library(&home, &state, reader).unwrap());

        let gone = temp.path().join("gone");
        assert!(!refresh_box_library(&gone, &state, reader).unwrap());
        assert!(box_library_dir(&state).join("library.json").exists());

        let secret = temp.path().join("secret");
        std::fs::write(&secret, "root only").unwrap();
        std::fs::remove_file(config.join("library.json")).unwrap();
        std::os::unix::fs::symlink(&secret, config.join("library.json")).unwrap();
        let error = refresh_box_library(&home, &state, reader).unwrap_err();
        assert_eq!(error.code, "box_library");
        assert_ne!(
            std::fs::read_to_string(box_library_dir(&state).join("library.json")).unwrap(),
            "root only"
        );
    }

    /// A library file the copy refuses keeps its last good copy and stops none after it: the
    /// later files, the plugins' grants and the display policy still follow.
    #[test]
    fn a_bad_library_file_keeps_its_copy_and_the_rest_follow() {
        let temp = tempfile::tempdir().unwrap();
        let (home, state) = (temp.path().join("home"), temp.path().join("state"));
        let config = home.join(".config/punktfunk");
        let run = config.join("plugin-run");
        std::fs::create_dir_all(&run).unwrap();
        std::fs::create_dir(&state).unwrap();
        std::fs::write(config.join("library.json"), "{}").unwrap();
        std::fs::write(run.join("plugin-grants.json"), "[1]").unwrap();
        let reader = Reader::group(own_gid(&home));
        assert!(refresh_box_library(&home, &state, reader).unwrap());

        // A second link makes the first library file unreadable to the copy.
        std::fs::hard_link(config.join("library.json"), temp.path().join("backup")).unwrap();
        std::fs::write(config.join("library-picks.json"), "[]").unwrap();
        std::fs::write(run.join("plugin-grants.json"), "{}").unwrap();
        std::fs::write(config.join("display-settings.json"), "{}").unwrap();
        let error = refresh_box_library(&home, &state, reader).unwrap_err();
        assert_eq!(error.code, "box_library");
        let copy = box_library_dir(&state);
        let read = |name: &str| std::fs::read_to_string(copy.join(name)).unwrap();
        assert_eq!(read("library.json"), "{}");
        assert_eq!(read("library-picks.json"), "[]");
        assert_eq!(read("plugin-run/plugin-grants.json"), "{}");
        assert_eq!(read("display-settings.json"), "{}");
    }

    /// First-seen times that are a link, have a second name or are over the cap are not copied.
    /// The library follows all the same.
    #[test]
    fn spoiled_first_seen_times_stop_no_library_file() {
        for what in ["a link", "a second name", "over the cap"] {
            let temp = tempfile::tempdir().unwrap();
            let (home, state) = (temp.path().join("home"), temp.path().join("state"));
            let config = home.join(".config/punktfunk");
            std::fs::create_dir_all(&config).unwrap();
            std::fs::create_dir(&state).unwrap();
            std::fs::write(config.join("library.json"), "{}").unwrap();
            let (file, secret) = (config.join(FIRST_SEEN), temp.path().join("secret"));
            std::fs::write(&secret, "root only").unwrap();
            match what {
                "a link" => std::os::unix::fs::symlink(&secret, &file).unwrap(),
                "a second name" => std::fs::hard_link(&secret, &file).unwrap(),
                _ => {
                    let big = std::fs::File::create(&file).unwrap();
                    big.set_len(MAX_TRUST_BYTES + 1).unwrap();
                }
            }
            let reader = Reader::group(own_gid(&home));
            let error = refresh_box_library(&home, &state, reader).unwrap_err();
            assert_eq!(error.code, "box_library", "{what}");
            let copy = box_library_dir(&state);
            assert!(copy.join("library.json").exists(), "{what}");
            assert!(!copy.join(FIRST_SEEN).exists(), "{what}");
        }
    }

    /// The person token stays the person's: no copy list names it, and a person's row hands the
    /// box the certificate alone from the folder that holds it.
    #[test]
    fn no_copy_takes_the_person_token() {
        let token = pf_paths::seat::PERSON_TOKEN;
        let named = TRUST_FILES
            .iter()
            .chain(&LIBRARY_FILES)
            .chain(&PROFILE_FILES)
            .chain(&OWNER_SETTINGS)
            .chain(&[
                AVATARS,
                LIBRARY_METADATA,
                LIBRARY_PROFILES,
                PLAY_STATS,
                FIRST_SEEN,
                SEAT_STATS,
                PLUGIN_RUN,
                PLUGIN_GRANTS,
                PLUGIN_STATE,
                FIRMWARE,
            ]);
        for name in named {
            assert!(!name.contains(token), "{name}");
        }
        let temp = tempfile::tempdir().unwrap();
        let (state, pin) = (temp.path().join("state"), temp.path().join("pin"));
        // The folder the token lands in is the person's, and closed to the door's user.
        let me = std::fs::metadata(temp.path()).unwrap();
        let person = Passwd {
            name: "jane".into(),
            uid: me.uid(),
            gid: me.gid(),
            gecos: String::new(),
            home: temp.path().join("home"),
        };
        ensure_person_dirs(&state, &id(), &person).unwrap();
        let config = person_config_dir(&state, &id());
        let made = std::fs::metadata(&config).unwrap();
        assert_eq!((made.uid(), mode(&config)), (me.uid(), 0o700));
        std::fs::write(config.join("native-cert.pem"), "pem").unwrap();
        std::fs::write(config.join(token), "secret").unwrap();
        copy_person_pin(&state, &id(), &pin).unwrap();
        let copied: Vec<_> = std::fs::read_dir(&pin)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(copied, ["native-cert.pem"]);
    }

    /// Every name a walk lists takes one of its budget's names, a folder too, and a file past
    /// the budget's bytes loses its copy. Once the pass's rewrites are spent, a changed file keeps
    /// its last copy until a later pass.
    #[test]
    fn a_copied_tree_stops_at_its_budget() {
        let temp = tempfile::tempdir().unwrap();
        let (src, dst) = (temp.path().join("src"), temp.path().join("dst"));
        std::fs::create_dir_all(src.join("folder")).unwrap();
        std::fs::create_dir(&dst).unwrap();
        for name in ["a", "b", "c"] {
            std::fs::write(src.join(name), "four").unwrap();
        }
        let (from, to) = (safe_open::dir(&src).unwrap(), safe_open::dir(&dst).unwrap());
        let reader = Reader::group(own_gid(temp.path()));
        let sync = |names: usize, bytes: u64, rewrite: u64| {
            let rewrite = Cell::new(rewrite);
            let budget = Budget {
                names: Cell::new(names),
                bytes: Cell::new(bytes),
                rewrite: &rewrite,
            };
            sync_files(Some(&from), &to, reader, 100, &budget).unwrap();
            (budget.names.get(), rewrite.get())
        };
        assert_eq!(sync(10, 100, 100), (6, 88), "the folder takes a name");
        assert_eq!(listing(&dst), ["a", "b", "c"]);
        assert_eq!(names_within(&from, &Cell::new(2)).unwrap().len(), 2);
        let left = Cell::new(10);
        assert_eq!(
            folders(Some(&from), &left, |dir| Ok(Some(dir)))
                .unwrap()
                .len(),
            1
        );
        assert_eq!(left.get(), 6, "the files take a name in a folder walk");

        std::fs::write(src.join("a"), "FOUR").unwrap();
        let a = std::fs::File::options().write(true).open(src.join("a"));
        let then = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1);
        a.unwrap().set_modified(then).unwrap();
        let copy_of_a = || std::fs::read_to_string(dst.join("a")).unwrap();
        sync(10, 100, 0);
        assert_eq!(copy_of_a(), "four", "a changed file waits for a later pass");
        assert_eq!(
            sync(10, 100, 1).1,
            0,
            "the file that crosses it is copied whole"
        );
        assert_eq!(copy_of_a(), "FOUR");

        sync(10, 9, 100);
        assert_eq!(listing(&dst).len(), 2, "the third file is past the bytes");
    }

    #[test]
    fn a_copy_that_outgrows_its_size_spends_the_rewrites() {
        // A /proc file stats at zero bytes and reads more, as a file grown during its copy does.
        let from = safe_open::dir(Path::new("/proc/sys/kernel/random")).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let to = safe_open::dir(temp.path()).unwrap();
        let rewrite = Cell::new(100);
        let budget = Budget {
            names: Cell::new(64),
            bytes: Cell::new(100),
            rewrite: &rewrite,
        };
        let reader = Reader::group(own_gid(temp.path()));
        // Each of these files reads at least a digit and a newline.
        sync_files(Some(&from), &to, reader, 1, &budget).unwrap();
        let kept = listing(temp.path());
        assert!(kept.is_empty(), "a copy past 1 byte is not kept: {kept:?}");
        assert!(
            rewrite.get() <= 98,
            "each refused copy spent 1: {}",
            rewrite.get()
        );
    }
}
