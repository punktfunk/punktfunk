//! Puts the box owner's Steam shortcuts into a made seat's own Steam ([`shortcuts`]).
//!
//! A shortcut reaches a seat when the box's catalog lists it from a source left on, its program
//! is inside its start folder, and that folder belongs to the owner, lies deeper than directly in
//! the owner's home, and passes the limits of a granted root ([`libraries::shareable`]).
//!
//! The seat sees the folder at `/run/media/punktfunk/shortcuts/<key>` as an [`Overlay`]: each
//! person's saves stay apart, and the owner's folder never changes. The Proton prefix the owner's
//! Steam runs the shortcut in is an overlay too, without the owner's `users` folder and per-user
//! registry, and the seat's `compatdata/<appid>` links to it. A folder in that prefix is part of it.
//! A custom Proton tool a shortcut maps arrives as an overlay too, linked into the seat's
//! `compatibilitytools.d`. A shortcut whose launch options still name the owner's home after the
//! move stays off seats.
//!
//! Root writes the seat's Steam records through directory handles while the seat's session is
//! down: `shortcuts.vdf` and grid art in [`shortcuts::MAX_SEAT_ACCOUNTS`] accounts at most
//! ([`shortcuts::seat_accounts`]), the Proton rows of `config/config.vdf`, and the links. The
//! appids are written twice: to the box's [`shortcuts::SEAT_FILE`], for the door, and to the
//! seat's own copy, which also records what the box put there.

use super::accounts::Passwd;
use super::libraries::{self, Library, Overlay, Refused, Shortcut, Shown, VIEW};
use super::safe_open;
use super::trust_copy::{self, Reader};
use super::{layout, library_copy, steam_home};
use crate::account_choice;
use crate::ipc::Diagnostic;
use crate::model::{ordinary_uid, SeatId};
use crate::steam::shortcuts::{self, CompatRow, Fields};
use crate::steam::unshared::{self, Record, Skipped, Unshared};
use rustix::fs::AtFlags;
use rustix::io::Errno;
use std::collections::BTreeSet;
use std::os::fd::OwnedFd;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Mutex, PoisonError};

/// Twice what one plugin may send the box's host in a sync: the host writes the catalog
/// indented, and every plugin's titles share the file. Past this it isn't the box's.
const MAX_CATALOG_BYTES: u64 = 128 * 1024 * 1024;
/// A `shortcuts.vdf`, a `config.vdf` or a piece of grid art; past this it isn't one.
const MAX_STEAM_FILE_BYTES: u64 = 16 * 1024 * 1024;
/// Grid art one start writes into a seat's Steam installs; the rest waits for a later start.
const MAX_ART_BYTES_PER_START: u64 = 4 * 1024 * 1024 * 1024;
const TOOLS: &str = "compatibilitytools.d";

/// Seats starting together rewrite the box's one [`shortcuts::SEAT_FILE`] and
/// [`unshared::RECORD_FILE`] in turn.
static SEAT_FILE_LOCK: Mutex<()> = Mutex::new(());

/// What a seat gets of the owner's shortcuts.
#[derive(Default)]
struct Picked {
    /// Each entry with its paths moved to its view.
    entries: Vec<Fields>,
    /// The grid art to copy: each file's appid and name, and the owner's `grid` folder that holds
    /// it. The bytes are read only as [`place_in`] writes the file.
    art: Vec<(u32, String, Rc<OwnedFd>)>,
    /// The owner's uid. An art file another uid owns isn't copied.
    owner: u32,
    compat: Vec<CompatRow>,
    overlays: Vec<Overlay>,
    /// Each tool's link name in the seat's `compatibilitytools.d`, and its view.
    tools: Vec<(String, PathBuf)>,
    /// Each shortcut that runs in the prefix that holds its folder: its appid, the link's name in
    /// the seat's `compatdata`, and the prefix's view.
    prefixes: Vec<(String, PathBuf)>,
    /// The appids the catalog listed, which [`pick`] looked at.
    listed: BTreeSet<u32>,
    /// The listed shortcuts left out, with why.
    skipped: Vec<Skipped>,
    /// Nothing was looked at: the owner's Steam is missing or unreadable.
    blocked: bool,
}

impl Picked {
    /// Drop the shortcuts whose folder or prefix is in `unstaged`, with their prefix links, and
    /// the tools there. Such a tile doesn't start, or starts in a prefix of the seat's that the
    /// next link moves aside.
    fn leave_out(&mut self, unstaged: &[Overlay]) {
        let shown = |path: &Path| !unstaged.iter().any(|o| path.starts_with(&o.view));
        let lost: BTreeSet<String> = (self.prefixes.iter())
            .filter(|(_, view)| !shown(view))
            .map(|(id, _)| id.clone())
            .collect();
        self.entries.retain(|entry| {
            shortcuts::folder(entry).is_none_or(|folder| shown(Path::new(&folder)))
                && shortcuts::appid(entry).is_none_or(|id| !lost.contains(&id.to_string()))
        });
        let kept: BTreeSet<String> = (self.entries.iter())
            .filter_map(shortcuts::appid)
            .map(|id| id.to_string())
            .collect();
        self.prefixes.retain(|(id, _)| kept.contains(id));
        self.tools.retain(|(_, view)| shown(view));
    }
}

/// The owner's shortcuts made seat `id` gets, written into `seat`'s Steam, and the overlays its
/// unit stages for them. `steam_root` is the owner's Steam, `libraries` what the seat sees of it,
/// `door` the reader of the box's library copy. What the start looked at and left out, and why,
/// goes to the seat's [`Record`]. A seat that is the owner gets nothing written.
pub(super) fn share(
    state: &Path,
    id: &SeatId,
    seat: &Passwd,
    owner: Option<&Passwd>,
    steam_root: Option<&Path>,
    libraries: &[Library],
    door: Option<Reader>,
) -> Vec<Overlay> {
    if owner.is_some_and(|owner| owner.uid == seat.uid) {
        return Vec::new();
    }
    let trust = safe_open::dir(&layout::trust_dir(state, id)).ok();
    let before = trust
        .as_ref()
        .and_then(|dir| read(dir, shortcuts::SEAT_FILE, MAX_STEAM_FILE_BYTES))
        .map_or_else(BTreeSet::new, |file| {
            shortcuts::shared_with(&file, id.as_str())
        });
    let mut picked = match (owner, steam_root) {
        (Some(owner), Some(root)) => pick(state, seat, owner, root, libraries),
        _ => Picked {
            blocked: true,
            ..Picked::default()
        },
    };
    let (overlays, unstaged): (Vec<Overlay>, Vec<Overlay>) = (picked.overlays.iter().cloned())
        .partition(|overlay| {
            let staged = prepare(state, id, seat, overlay);
            if let Err(error) = &staged {
                let folder = overlay.root.display();
                tracing::warn!(seat = %id, %folder, %error, "shared shortcut folder not staged");
            }
            staged.is_ok()
        });
    picked.leave_out(&unstaged);
    let ours = place(seat, &picked, &before);
    publish(state, id, seat, trust.as_ref(), &ours, door);
    let start = if picked.blocked {
        Record::blocked()
    } else {
        let no_account = ours.is_empty() && !picked.entries.is_empty();
        let listed = std::mem::take(&mut picked.listed);
        Record::new(listed, std::mem::take(&mut picked.skipped), no_account)
    };
    record(state, id, &start);
    tracing::info!(seat = %id, shared = ours.len(), folders = overlays.len(),
        tools = picked.tools.len(), "owner's shortcuts shared with the seat");
    overlays
}

/// The appids of the owner's shortcuts that the box's library copy lists from a source left on, of
/// the accounts the owner chose, without the entries the Decky plugin made.
fn listed(state: &Path) -> BTreeSet<u32> {
    let box_library = safe_open::dir(&layout::box_library_dir(state)).ok();
    let catalog = |name, max| (box_library.as_ref()).and_then(|dir| read(dir, name, max));
    let off = shortcuts::off_sources(
        &catalog("library-scanners.json", MAX_STEAM_FILE_BYTES).unwrap_or_default(),
    );
    let listed = shortcuts::listed(
        &catalog("library.json", MAX_CATALOG_BYTES).unwrap_or_default(),
        &off,
        &catalog(account_choice::FILE, MAX_STEAM_FILE_BYTES).unwrap_or_default(),
    );
    let plugin = catalog(shortcuts::PLUGIN_ENTRIES_FILE, MAX_STEAM_FILE_BYTES);
    &listed - &shortcuts::plugin_entries(&plugin.unwrap_or_default())
}

/// The owner's shortcuts the box's catalog lists from a source left on, from each account of the
/// owner's Steam at `root`, the first of an appid kept, that seat `seat` can play, and those left
/// out with why. Their art is named here, with the `grid` folder of the account the shortcut came
/// from, and not read.
fn pick(state: &Path, seat: &Passwd, owner: &Passwd, root: &Path, libraries: &[Library]) -> Picked {
    let listed = listed(state);
    let mut picked = Picked {
        owner: owner.uid,
        listed: listed.clone(),
        ..Picked::default()
    };
    if listed.is_empty() {
        return picked;
    }
    let steam = match owned_dir(root, owner.uid) {
        Ok(steam) => steam,
        Err(error) => {
            tracing::warn!(steam = %root.display(), %error, "owner's steam unreadable; no shortcut shared");
            picked.blocked = true;
            return picked;
        }
    };
    let mut skipped = Vec::new();
    let mut skip = |entry: &Fields, id: u32, why: Unshared, reason: &str| {
        let name = shortcuts::text(entry, "AppName");
        let shortcut = name.as_deref().unwrap_or_default();
        let folder = shortcuts::folder(entry).unwrap_or_default();
        tracing::info!(
            shortcut,
            folder,
            reason,
            "owner's shortcut not shared with seats"
        );
        skipped.push(Skipped::new(id, name, why));
    };
    let home = std::fs::canonicalize(&owner.home).unwrap_or_else(|_| owner.home.clone());
    // Each listed entry with its appid, its account's grid, its folder as stored, and that folder
    // once it passed those limits.
    let mut found = Vec::new();
    let mut seen = BTreeSet::new();
    for config in account_configs(&steam) {
        let Some(entries) = read_owned(&config, "shortcuts.vdf", owner.uid)
            .and_then(|bytes| shortcuts::parse(&bytes))
        else {
            continue;
        };
        let grid = (safe_open::dir_at(&config, "grid").ok().flatten()).map(Rc::new);
        for entry in entries {
            let Some(id) = shortcuts::appid(&entry).filter(|id| listed.contains(id)) else {
                continue;
            };
            if !seen.insert(id) {
                continue;
            }
            let Some(stored) = shortcuts::folder(&entry) else {
                skip(
                    &entry,
                    id,
                    Unshared::NoFolder,
                    "it starts in no absolute folder",
                );
                continue;
            };
            let path = Path::new(&stored);
            let options = shortcuts::text(&entry, "LaunchOptions").unwrap_or_default();
            let pinned = shortcuts::pinned_prefix(&options);
            let shortcut = Shortcut {
                appid: id,
                pinned: pinned.as_deref(),
            };
            let shown = libraries::shareable(path, state, owner, libraries, root, Some(shortcut));
            let shown = match shown {
                Ok(shown) if in_home_itself(&shown.folder, &home) => {
                    let reason = "it starts in a folder directly in the owner's home";
                    skip(&entry, id, Unshared::InHome, reason);
                    continue;
                }
                Ok(mut shown) if owns(shown.root(), owner.uid) => {
                    shown.run_in = shown.run_in.filter(|prefix| owns(prefix, owner.uid));
                    shown
                }
                Ok(shown) => {
                    let system = std::fs::symlink_metadata(shown.root())
                        .is_ok_and(|meta| !ordinary_uid(meta.uid()));
                    let why = if system {
                        Unshared::SystemFolder
                    } else {
                        Unshared::NotYours
                    };
                    skip(&entry, id, why, "its folder isn't the owner's");
                    continue;
                }
                Err(refused) => {
                    let canonical = std::fs::canonicalize(&stored);
                    let why = if canonical.is_ok_and(|folder| at_home(refused, &folder, &home)) {
                        Unshared::InHome
                    } else {
                        unshared_for(refused)
                    };
                    skip(&entry, id, why, refused.as_str());
                    continue;
                }
            };
            found.push((entry, id, grid.clone(), stored, shown));
        }
    }
    let prefixes: BTreeSet<&Path> = (found.iter())
        .flat_map(|(.., shown)| shown.prefix.iter().chain(&shown.run_in))
        .map(PathBuf::as_path)
        .collect();
    let folders = outermost(
        (found.iter())
            .filter(|(.., shown)| shown.prefix.is_none())
            .map(|(.., shown)| shown.folder.clone())
            .collect(),
    );
    let idmap = libraries::idmap((owner.uid, owner.gid), seat);
    for (entry, id, grid, stored, shown) in &found {
        let (id, folder) = (*id, &shown.folder);
        let Some(root) = view_root(shown, &prefixes, &folders) else {
            continue;
        };
        let overlay = |root: &Path| {
            let key = libraries::key(root);
            Overlay {
                root: root.to_path_buf(),
                view: Path::new(VIEW).join("shortcuts").join(&key),
                key,
                owner: owner.uid,
                idmap: idmap.clone(),
                prefix: prefixes.contains(root),
            }
        };
        let shows = overlay(root);
        let inside = folder.strip_prefix(root).unwrap_or(Path::new(""));
        let to = shows.view.join(inside);
        let moved = (to.to_str()).and_then(|to| shortcuts::moved(entry, stored, to));
        let Some(moved) = moved.map(shortcuts::unpinned) else {
            let reason = "its program isn't in its folder";
            skip(entry, id, Unshared::ProgramOutsideFolder, reason);
            continue;
        };
        if shows.prefix && program_in_profile(entry, stored, folder, root) {
            let reason = "its program is in a Proton prefix's users folder, beside the saves";
            skip(entry, id, Unshared::UserFolder, reason);
            continue;
        }
        if names_home(&moved, [owner.home.as_path(), home.as_path()]) {
            let reason = "its launch options name the owner's home";
            skip(entry, id, Unshared::LaunchOptionsHome, reason);
            continue;
        }
        let runs_in = shown.run_in.as_deref().map(overlay);
        if let Some(prefix) = &runs_in {
            picked.prefixes.push((id.to_string(), prefix.view.clone()));
        }
        for overlay in [Some(shows), runs_in].into_iter().flatten() {
            if !picked.overlays.iter().any(|o| o.key == overlay.key) {
                picked.overlays.push(overlay);
            }
        }
        if let Some(grid) = grid {
            let art = shortcuts::art_names(id).map(|name| (id, name, Rc::clone(grid)));
            picked.art.extend(art);
        }
        picked.entries.push(moved);
    }
    for &id in listed.difference(&seen) {
        skipped.push(Skipped::new(id, None, Unshared::NotInSteam));
    }
    picked.skipped = skipped;
    let ids = picked.entries.iter().filter_map(shortcuts::appid).collect();
    let windows = (picked.entries.iter())
        .filter(|entry| shortcuts::runs_windows(entry))
        .filter_map(shortcuts::appid)
        .collect();
    let config = (safe_open::dir_at(&steam, "config").ok().flatten())
        .and_then(|dir| read_owned(&dir, "config.vdf", owner.uid));
    let config = String::from_utf8_lossy(config.as_deref().unwrap_or_default());
    picked.compat = shortcuts::compat_rows(&config, &ids, &windows);
    tools(state, owner, root, libraries, &idmap, &mut picked);
    picked
}

/// The owner's custom Proton tools that a row of `picked` maps, each as an overlay at
/// `/run/media/punktfunk/tools/<key>`. A Valve Proton is a Steam app in a shared library, and a
/// system tool every account has.
fn tools(
    state: &Path,
    owner: &Passwd,
    root: &Path,
    libraries: &[Library],
    idmap: &str,
    picked: &mut Picked,
) {
    let wanted: BTreeSet<&str> = picked.compat.iter().map(|row| row.tool.as_str()).collect();
    if wanted.is_empty() {
        return;
    }
    // The owner may keep the tools on another drive, behind a link of theirs.
    let at = std::fs::canonicalize(root.join(TOOLS));
    let Ok(dir) = at.and_then(|at| owned_dir(&at, owner.uid)) else {
        return;
    };
    let mut found = Vec::new();
    for name in library_copy::names(&dir).unwrap_or_default() {
        let declared = (safe_open::dir_at(&dir, &name).ok().flatten())
            .and_then(|tool| read_owned(&tool, "compatibilitytool.vdf", owner.uid))
            .map(|vdf| shortcuts::tool_names(&String::from_utf8_lossy(&vdf)))
            .unwrap_or_default();
        if !declared.iter().any(|tool| wanted.contains(tool.as_str())) {
            continue;
        }
        let path = root.join(TOOLS).join(&name);
        match libraries::shareable(&path, state, owner, libraries, root, None) {
            Ok(tool) if owns(&tool.folder, owner.uid) => found.push((name, tool.folder)),
            Ok(_) => tracing::info!(tool = %name, "owner's proton tool isn't theirs; not shared"),
            Err(refused) => {
                let reason = refused.as_str();
                tracing::info!(tool = %name, reason, "owner's proton tool not shared");
            }
        }
    }
    for (name, tool) in found {
        let key = libraries::key(&tool);
        let view = Path::new(VIEW).join("tools").join(&key);
        picked.tools.push((name, view.clone()));
        picked.overlays.push(Overlay {
            root: tool,
            key,
            view,
            owner: owner.uid,
            idmap: idmap.to_owned(),
            prefix: false,
        });
    }
}

/// Whether `entry`'s launch options name a path in the owner's home, by any of `homes`.
fn names_home<'a>(entry: &Fields, homes: impl IntoIterator<Item = &'a Path>) -> bool {
    let options = shortcuts::text(entry, "LaunchOptions").unwrap_or_default();
    homes.into_iter().any(|home| {
        let home = home.to_string_lossy();
        !home.is_empty() && home != "/" && options.contains(&format!("{home}/"))
    })
}

/// Whether a folder `refused` is the owner's `home` or sits directly in it, so moving the game
/// into a folder of its own lets seats have it.
fn at_home(refused: Refused, folder: &Path, home: &Path) -> bool {
    match refused {
        Refused::HoldsHome => folder == home,
        Refused::SteamSignIn => in_home_itself(folder, home),
        _ => false,
    }
}

/// `folder` sits directly in the owner's `home`: Downloads, Desktop, a Games folder of every game.
/// A seat reads all of a shared folder as its own, so only a game's own folder deeper down goes.
fn in_home_itself(folder: &Path, home: &Path) -> bool {
    folder.parent() == Some(home)
}

/// Whether the program of `entry`, which starts in `stored`, the canonical `folder`, lies in the
/// `users` folder of `prefix`. A seat shown that prefix doesn't see the program then.
fn program_in_profile(entry: &Fields, stored: &str, folder: &Path, prefix: &Path) -> bool {
    let exe = shortcuts::text(entry, "Exe").unwrap_or_default();
    let inside = exe.strip_prefix(stored).unwrap_or_default();
    libraries::in_profile(&folder.join(inside.trim_start_matches('/')), prefix)
}

/// The folder whose overlay shows a seat `shown`: its prefix, the prefix in `prefixes` that holds
/// its folder, else the one of `folders` that does. A whole prefix hides its `users`, so a game in
/// there keeps an overlay of its own. A prefix in one of `folders` keeps its own too, since only
/// that one hides the owner's profile.
fn view_root<'a>(
    shown: &'a Shown,
    prefixes: &BTreeSet<&'a Path>,
    folders: &'a [PathBuf],
) -> Option<&'a Path> {
    let folder = &shown.folder;
    let sees =
        |prefix: &&Path| folder.starts_with(prefix) && !libraries::in_profile(folder, prefix);
    (shown.prefix.as_deref())
        .or_else(|| prefixes.iter().copied().find(|prefix| sees(prefix)))
        .or_else(|| (folders.iter().map(PathBuf::as_path)).find(|outer| folder.starts_with(outer)))
}

/// `folders`, each once, none inside another.
fn outermost(mut folders: Vec<PathBuf>) -> Vec<PathBuf> {
    folders.sort();
    let mut kept: Vec<PathBuf> = Vec::new();
    for folder in folders {
        if !kept.iter().any(|outer| folder.starts_with(outer)) {
            kept.push(folder);
        }
    }
    kept
}

/// Overlay `overlay`'s stage, its lower layer's, the seat's upper and work folders, and a
/// prefix's mask ([`libraries::make_mask`]). The upper is the seat's; every folder above it is
/// root's, so the seat can't move it.
fn prepare(state: &Path, id: &SeatId, seat: &Passwd, overlay: &Overlay) -> std::io::Result<()> {
    libraries::make_stage(id, &overlay.key)?;
    let stage = libraries::stage_dir(id, &overlay.key);
    std::fs::create_dir_all(format!("{}.lower", stage.display()))?;
    let dir = libraries::overlay_dir(state, id, &overlay.key);
    if let Some(overlays) = dir.parent() {
        layout::make_dir(overlays, 0o711)?;
    }
    layout::make_dir(&dir, 0o711)?;
    let upper = dir.join("upper");
    if std::fs::symlink_metadata(&upper).is_err() {
        std::fs::create_dir(&upper)?;
        std::os::unix::fs::chown(&upper, Some(seat.uid), Some(seat.gid))?;
    }
    if overlay.prefix {
        libraries::make_mask(&dir, seat, &overlay.root, overlay.owner)?;
    }
    layout::make_dir(&dir.join("work"), 0o700)
}

/// `picked` in each of the seat's Steam installs, which share [`MAX_ART_BYTES_PER_START`] of art
/// writes. The appids the box has in any account.
fn place(seat: &Passwd, picked: &Picked, before: &BTreeSet<u32>) -> BTreeSet<u32> {
    let mut ours = BTreeSet::new();
    let mut art = MAX_ART_BYTES_PER_START;
    for root in steam_home::SEAT_STEAMS {
        let names: Vec<&str> = root.split('/').collect();
        let steam = safe_open::dir(&seat.home).and_then(|home| safe_open::walk(home, &names));
        let placed = match steam {
            Ok(Some(steam)) => place_in(&steam, seat, picked, before, &mut ours, &mut art),
            Ok(None) => Ok(()),
            Err(error) => Err(error),
        };
        if let Err(error) = placed {
            tracing::warn!(account = %seat.name, root, %error, "seat's steam shortcuts not written");
        }
    }
    ours
}

/// `picked` in the seat's Steam at `steam`: the shortcuts and art of the accounts
/// [`shortcuts::seat_accounts`] picks, the Proton rows, and the links to tools and prefixes
/// ([`link_views`]). Adds the appids the box has there to `ours`.
///
/// Each art file is read from the owner's grid, written when the seat's copy differs, and dropped
/// before the next, so one file's bytes are held at a time. Only the art of an appid the merge put
/// in the account is read. A written art file takes its size from `art`; a file larger than what
/// is left, or than [`room`], stays as the seat has it until a later start. A `config.vdf` over
/// [`libraries::MAX_TEXT_VDF_BYTES`] is left as it is, and so is a file past [`room`]. An account
/// whose `shortcuts.vdf` is past [`room`] keeps its file, no new art, and `before` as its record.
fn place_in(
    steam: &OwnedFd,
    seat: &Passwd,
    picked: &Picked,
    before: &BTreeSet<u32>,
    ours: &mut BTreeSet<u32>,
    art: &mut u64,
) -> std::io::Result<()> {
    let reader = Reader::person(seat.uid, seat.gid);
    let mut here = BTreeSet::new();
    let mut waits = 0_usize;
    if let Some(userdata) = safe_open::dir_at(steam, "userdata")? {
        let login_users = (safe_open::dir_at(steam, "config").ok().flatten())
            .and_then(|config| read(&config, "loginusers.vdf", libraries::MAX_TEXT_VDF_BYTES))
            .unwrap_or_default();
        let accounts = shortcuts::seat_accounts(
            library_copy::names(&userdata)?,
            &String::from_utf8_lossy(&login_users),
        );
        for account in accounts {
            let config = safe_open::dir_at(&userdata, &account)?
                .map(|account| safe_open::walk(account, &["config"]))
                .transpose()?
                .flatten();
            let Some(config) = config else { continue };
            let had = read(&config, "shortcuts.vdf", MAX_STEAM_FILE_BYTES);
            let ours_there = &boxed(had.as_deref()) | before;
            let merged = shortcuts::merge(had.as_deref(), &picked.entries, &ours_there);
            let Some(merged) = merged else {
                tracing::warn!(account = %seat.name, steam_account = %account,
                    "seat's shortcuts.vdf unreadable; left as it is");
                continue;
            };
            if merged.file.len() as u64 > room(&config)? {
                tracing::warn!(account = %seat.name, steam_account = %account,
                    "seat's disk is full; shortcuts.vdf left as it is");
                here.extend(before.iter().copied());
                continue;
            }
            trust_copy::put_file(&config, "shortcuts.vdf", &merged.file, reader)?;
            let mut seat_grid = None;
            for (_, name, from) in (picked.art.iter()).filter(|(id, ..)| merged.ours.contains(id)) {
                let Some((file, meta)) = owned_file(from, name, picked.owner) else {
                    continue;
                };
                let grid = match &seat_grid {
                    Some(grid) => grid,
                    None => seat_grid.insert(layout::seat_folder(&config, "grid", seat)?),
                };
                if meta.len() > (*art).min(room(grid)?) {
                    waits += 1;
                    continue;
                }
                let Ok(bytes) = safe_open::read_opened(file, &meta, name, MAX_STEAM_FILE_BYTES)
                else {
                    continue;
                };
                if trust_copy::put_file(grid, name, &bytes, reader)? {
                    *art = art.saturating_sub(bytes.len() as u64);
                }
            }
            here.extend(merged.ours);
        }
    }
    if waits > 0 {
        tracing::warn!(account = %seat.name, waits,
            "shortcut art over the start's budget or the disk's room; it waits for a later start");
    }
    let rows: Vec<CompatRow> = (picked.compat.iter())
        .filter(|row| here.contains(&row.appid))
        .cloned()
        .collect();
    if let Some(config) = safe_open::dir_at(steam, "config")?
        && let Some(text) = read(&config, "config.vdf", libraries::MAX_TEXT_VDF_BYTES)
    {
        let text = String::from_utf8_lossy(&text);
        if let Some(merged) = shortcuts::with_compat_rows(&text, &rows)
            && merged != text
            && merged.len() as u64 <= room(&config)?
        {
            trust_copy::put_file(&config, "config.vdf", merged.as_bytes(), reader)?;
        }
    }
    // A seat may keep its tools folder elsewhere, behind a link. The games don't wait for it.
    if let Err(error) = link_views(steam, seat, &[TOOLS], "tools", None, &picked.tools) {
        tracing::warn!(account = %seat.name, folder = TOOLS, %error, "seat's proton tools not linked");
    }
    let compatdata = ["steamapps", "compatdata"];
    link_views(
        steam,
        seat,
        &compatdata,
        "shortcuts",
        Some("earlier"),
        &picked.prefixes,
    )?;
    ours.extend(here);
    Ok(())
}

/// The appids in `file`, a seat's `shortcuts.vdf`, that start in one of the box's views. Only the
/// box writes such an entry, so it is the box's even where a start ended before its record.
fn boxed(file: Option<&[u8]>) -> BTreeSet<u32> {
    let views = Path::new(VIEW).join("shortcuts");
    let entries = file.and_then(shortcuts::parse).unwrap_or_default();
    (entries.iter())
        .filter(|e| shortcuts::folder(e).is_some_and(|f| Path::new(&f).starts_with(&views)))
        .filter_map(shortcuts::appid)
        .collect()
}

/// Links each of `links`, a name and the view it names, into the seat's folder at `path` below
/// `steam` where the seat has nothing of that name, and removes the box's links into
/// `<VIEW>/<views>` that no shared shortcut wants any more. A folder of the seat's at a link's
/// name stays, or with `aside` moves to `<name>.<aside>` so the link takes its place.
fn link_views(
    steam: &OwnedFd,
    seat: &Passwd,
    path: &[&str],
    views: &str,
    aside: Option<&str>,
    links: &[(String, PathBuf)],
) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt as _;
    let ours = Path::new(VIEW).join(views);
    let mut dir = steam.try_clone()?;
    for name in path {
        dir = match safe_open::dir_at(&dir, name)? {
            Some(next) => next,
            None if links.is_empty() => return Ok(()),
            None => layout::seat_folder(&dir, name, seat)?,
        };
    }
    for name in library_copy::names(&dir)? {
        let Ok(target) = rustix::fs::readlinkat(&dir, name.as_str(), Vec::new()) else {
            continue;
        };
        let target = Path::new(std::ffi::OsStr::from_bytes(target.as_bytes()));
        let wanted = links.iter().any(|(n, view)| *n == name && view == target);
        if target.starts_with(&ours) && !wanted {
            rustix::fs::unlinkat(&dir, name.as_str(), AtFlags::empty())?;
        }
    }
    let (uid, gid) = (
        rustix::fs::Uid::from_raw(seat.uid),
        rustix::fs::Gid::from_raw(seat.gid),
    );
    for (name, view) in links {
        match rustix::fs::statat(&dir, name.as_str(), AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => match aside {
                Some(aside) if rustix::fs::FileType::from_raw_mode(stat.st_mode).is_dir() => {
                    let to = format!("{name}.{aside}");
                    let keep = rustix::fs::RenameFlags::NOREPLACE;
                    if let Err(error) = rustix::fs::renameat_with(&dir, name, &dir, &to, keep) {
                        tracing::warn!(account = %seat.name, folder = %name, %error,
                            "seat's folder not moved aside; the box's link waits");
                        continue;
                    }
                }
                _ => continue,
            },
            Err(Errno::NOENT) => {}
            Err(e) => return Err(e.into()),
        }
        rustix::fs::symlinkat(view, &dir, name.as_str())?;
        let flags = AtFlags::SYMLINK_NOFOLLOW;
        rustix::fs::chownat(&dir, name.as_str(), Some(uid), Some(gid), flags)?;
    }
    Ok(())
}

/// Why a seat doesn't get a shortcut whose folder [`libraries::shareable`] refused.
fn unshared_for(refused: Refused) -> Unshared {
    match refused {
        Refused::NotFound | Refused::NotAFolder => Unshared::Missing,
        Refused::UnitUnsafe => Unshared::PathCharacters,
        Refused::HoldsHome | Refused::SteamSignIn | Refused::InLibrary => Unshared::NoFolder,
        Refused::UserFolder => Unshared::UserFolder,
        Refused::WindowsSteam => Unshared::InWindowsSteam,
        Refused::Unreadable => Unshared::Unreadable,
    }
}

/// Made seat `id`'s [`Record`] into the box's [`unshared::RECORD_FILE`] in `state`, readable by
/// root alone.
pub(super) fn record(state: &Path, id: &SeatId, record: &Record) {
    let name = unshared::RECORD_FILE;
    let dir = match safe_open::dir(state) {
        Ok(dir) => dir,
        Err(error) => {
            tracing::warn!(seat = %id, %error, "seat shortcut record not written");
            return;
        }
    };
    let _turn = SEAT_FILE_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let had = read(&dir, name, MAX_STEAM_FILE_BYTES);
    let file = shortcuts::with_seat(had.as_deref(), id.as_str(), record);
    if let Err(error) = trust_copy::put_file(&dir, name, &file, Reader::group(0)) {
        tracing::warn!(seat = %id, %error, "seat shortcut record not written");
    }
}

/// Doctor's rows about the owner's shortcuts for the made `seats`, each with whether it runs.
pub(super) fn doctor_rows(state: &Path, seats: &[(SeatId, bool)]) -> Vec<Diagnostic> {
    let records = (safe_open::dir(state).ok())
        .and_then(|dir| read(&dir, unshared::RECORD_FILE, MAX_STEAM_FILE_BYTES))
        .unwrap_or_default();
    unshared::doctor_rows(seats, &records, || listed(state))
}

/// The seat's appids into the box's library copy, beside every other seat's row, and into its
/// own copy alone.
fn publish(
    state: &Path,
    id: &SeatId,
    seat: &Passwd,
    trust: Option<&OwnedFd>,
    ours: &BTreeSet<u32>,
    door: Option<Reader>,
) {
    let name = shortcuts::SEAT_FILE;
    if let Some(door) = door
        && let Ok(dir) = safe_open::dir(&layout::box_library_dir(state))
    {
        let _turn = SEAT_FILE_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let had = read(&dir, name, MAX_STEAM_FILE_BYTES);
        let file = shortcuts::with_seat(had.as_deref(), id.as_str(), ours);
        if let Err(error) = trust_copy::put_file(&dir, name, &file, door) {
            tracing::warn!(seat = %id, %error, "box shortcut list not written");
        }
    }
    if let Some(dir) = trust {
        let file = shortcuts::with_seat(None, id.as_str(), ours);
        if let Err(error) = trust_copy::put_file(dir, name, &file, Reader::group(seat.gid)) {
            tracing::warn!(seat = %id, %error, "seat's shortcut list not written");
        }
    }
}

/// `path`, a folder of `uid`'s. Root reads below it one folder at a time, so a link the owner
/// placed inside is never followed.
fn owned_dir(path: &Path, uid: u32) -> std::io::Result<OwnedFd> {
    let dir = safe_open::dir(path)?;
    if rustix::fs::fstat(&dir)?.st_uid != uid {
        return Err(std::io::Error::other("it isn't the owner's"));
    }
    Ok(dir)
}

/// Each account's `config` folder in the Steam at `steam`.
fn account_configs(steam: &OwnedFd) -> Vec<OwnedFd> {
    let Ok(Some(userdata)) = safe_open::dir_at(steam, "userdata") else {
        return Vec::new();
    };
    (library_copy::names(&userdata).unwrap_or_default().iter())
        .filter_map(|account| safe_open::dir_at(&userdata, account).ok().flatten())
        .filter_map(|account| safe_open::walk(account, &["config"]).ok().flatten())
        .collect()
}

fn read(dir: &OwnedFd, name: &str, max: u64) -> Option<Vec<u8>> {
    Some(safe_open::read_at(dir, name, max).ok()??.0)
}

/// `name` in `dir` when it is `uid`'s.
fn read_owned(dir: &OwnedFd, name: &str, uid: u32) -> Option<Vec<u8>> {
    let (file, meta) = owned_file(dir, name, uid)?;
    safe_open::read_opened(file, &meta, name, MAX_STEAM_FILE_BYTES).ok()
}

/// `name` in `dir`, opened and not read, when it is `uid`'s.
fn owned_file(dir: &OwnedFd, name: &str, uid: u32) -> Option<(std::fs::File, std::fs::Metadata)> {
    let (file, meta) = safe_open::file_at(dir, name, MAX_STEAM_FILE_BYTES).ok()??;
    (meta.uid() == uid).then_some((file, meta))
}

/// Bytes an unprivileged user may still write on the filesystem holding `dir`. Root writes into
/// a seat's home no more than this, so the filesystem's reserve stays root's own.
fn room(dir: &OwnedFd) -> std::io::Result<u64> {
    let fs = rustix::fs::fstatvfs(dir)?;
    Ok(fs.f_bavail.saturating_mul(fs.f_frsize))
}

fn owns(path: &Path, uid: u32) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.uid() == uid)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The owner's shortcuts `entries` (appid, name, folder, launch options), listed in the box
    /// catalog and in the Steam at `steam`, as a seat's start picks them. The owner is the test's
    /// own user.
    fn pick_from(
        base: &Path,
        steam: &Path,
        libraries: &[Library],
        entries: &[(u32, &str, PathBuf, &str)],
    ) -> Picked {
        use crate::steam::shortcuts::Value;
        let text = |v: &str| Value::Str(v.as_bytes().to_vec());
        let me = (
            rustix::process::getuid().as_raw(),
            rustix::process::getgid().as_raw(),
        );
        let passwd = |name: &str, (uid, gid)| Passwd {
            name: name.into(),
            uid,
            gid,
            gecos: String::new(),
            home: base.join("home").join(name),
        };
        let (owner, seat) = (passwd("o", me), passwd("s", (4242, 4242)));
        let state = base.join("state");
        std::fs::create_dir_all(state.join("library")).unwrap();
        let catalog: Vec<String> = (entries.iter())
            .map(|(id, ..)| {
                let id = shortcuts::game_id(*id);
                format!(r#"{{"launch":{{"kind":"steam_appid","value":"{id}"}}}}"#)
            })
            .collect();
        let catalog = format!(r#"{{"entries":[{}]}}"#, catalog.join(","));
        std::fs::write(state.join("library/library.json"), catalog).unwrap();
        let config = steam.join("userdata/1/config");
        std::fs::create_dir_all(&config).unwrap();
        let fields: Vec<Fields> = (entries.iter())
            .map(|(id, name, folder, options)| {
                std::fs::create_dir_all(folder).unwrap();
                std::fs::write(folder.join("game.exe"), "x").unwrap();
                let folder = folder.display();
                vec![
                    (
                        b"appid".to_vec(),
                        Value::Fixed(2, id.to_le_bytes().to_vec()),
                    ),
                    (b"AppName".to_vec(), text(name)),
                    (b"Exe".to_vec(), text(&format!("\"{folder}/game.exe\""))),
                    (b"StartDir".to_vec(), text(&format!("\"{folder}/\""))),
                    (b"LaunchOptions".to_vec(), text(options)),
                ]
            })
            .collect();
        std::fs::write(config.join("shortcuts.vdf"), shortcuts::write(&fields)).unwrap();
        pick(&state, &seat, &owner, steam, libraries)
    }

    /// A seat runs a Proton game in the prefix the owner's Steam runs it in: by appid, through a
    /// prefix linked to it or by launch options. That prefix is one masked overlay with a
    /// `compatdata` link for each appid, and it holds the games installed into it. A game in its
    /// `users` has an overlay of its own, as the mask hides that folder, and so has a game outside
    /// its prefix. No prefix of the owner's stays in the launch options.
    #[test]
    #[ignore = "needs root: reads each folder as the owner through setpriv"]
    fn a_proton_game_reaches_seats_from_its_prefix() {
        let temp = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(temp.path()).unwrap();
        let steam = base.join("home/o/.local/share/Steam");
        let steamapps = steam.join("steamapps");
        let compatdata = steamapps.join("compatdata");
        std::fs::create_dir_all(&compatdata).unwrap();
        let library = Library {
            steamapps: steamapps.clone(),
            key: "00aa".into(),
            spots: Vec::new(),
            anchor: None,
        };
        let game = compatdata.join("111/pfx/drive_c/Program Files/Game");
        std::os::unix::fs::symlink(compatdata.join("111"), compatdata.join("555")).unwrap();
        let pinned = format!(
            "STEAM_COMPAT_DATA_PATH=\"{}/111/\" %command%",
            compatdata.display()
        );
        let gone = "STEAM_COMPAT_DATA_PATH=/mnt/compatdata/111 %command%";
        let users = compatdata.join("111/pfx/drive_c/users/steamuser");
        let mine = users.join("Games/G");
        let apart = base.join("games/Apart");
        std::fs::create_dir_all(compatdata.join("888/pfx")).unwrap();
        let picked = pick_from(
            &base,
            &steam,
            &[library],
            &[
                (222, "Moved", game.clone(), ""),
                (111, "Own", game.clone(), ""),
                (333, "Pinned", game.clone(), &pinned),
                (555, "Linked", game.clone(), ""),
                (666, "Mine", mine.clone(), ""),
                (777, "Elsewhere", game.clone(), gone),
                (444, "Users", users.join("AppData/Local/G"), ""),
                (888, "Apart", apart.clone(), ""),
            ],
        );
        let shared: Vec<_> = (picked.entries.iter())
            .filter_map(|entry| shortcuts::text(entry, "AppName"))
            .collect();
        let all = [
            "Moved",
            "Own",
            "Pinned",
            "Linked",
            "Mine",
            "Elsewhere",
            "Apart",
        ];
        assert_eq!(shared, all);
        for entry in &picked.entries {
            let options = shortcuts::text(entry, "LaunchOptions").unwrap_or_default();
            assert!(["", "%command%"].contains(&options.as_str()), "{options}");
        }
        let [overlay, own, game, prefix] = picked.overlays.as_slice() else {
            panic!("four overlays: {:?}", picked.overlays);
        };
        assert_eq!((&own.root, own.prefix), (&mine, false));
        assert_eq!((&game.root, game.prefix), (&apart, false));
        assert_eq!(
            (&prefix.root, prefix.prefix),
            (&compatdata.join("888"), true)
        );
        assert_eq!(overlay.root, compatdata.join("111"));
        assert!(overlay.prefix);
        let view = &overlay.view;
        let exe = format!("{}/pfx/drive_c/Program Files/Game/game.exe", view.display());
        assert_eq!(shortcuts::text(&picked.entries[1], "Exe"), Some(exe));
        let links = [
            ("111".to_owned(), view.clone()),
            ("333".to_owned(), view.clone()),
            ("555".to_owned(), view.clone()),
            ("888".to_owned(), prefix.view.clone()),
        ];
        assert_eq!(picked.prefixes, links);
        let skipped: Vec<_> = (picked.skipped.iter())
            .map(|s| (s.name.as_str(), s.reason))
            .collect();
        assert_eq!(skipped, [("Users", Unshared::UserFolder)]);
    }

    /// The seat's `compatdata` gets a link for each prefix and loses the box's stale ones. A
    /// prefix the seat made there earlier moves aside; a tool folder of the seat's stays.
    #[test]
    fn a_seat_links_each_shared_prefix_into_its_steam() {
        let temp = tempfile::tempdir().unwrap();
        let steam = temp.path().join("Steam");
        let compatdata = steam.join("steamapps/compatdata");
        std::fs::create_dir_all(compatdata.join("111/pfx")).unwrap();
        std::fs::create_dir_all(steam.join(format!("{TOOLS}/GE-Proton"))).unwrap();
        let shared = Path::new(VIEW).join("shortcuts");
        std::os::unix::fs::symlink(shared.join("gone"), compatdata.join("999")).unwrap();
        std::os::unix::fs::symlink("/elsewhere", compatdata.join("888")).unwrap();
        let seat = Passwd {
            name: "s".into(),
            uid: rustix::process::getuid().as_raw(),
            gid: rustix::process::getgid().as_raw(),
            gecos: String::new(),
            home: temp.path().into(),
        };
        let at = safe_open::dir(&steam).unwrap();
        let view = shared.join("00aa");
        let links = [("111".into(), view.clone()), ("555".into(), view.clone())];
        let compat = ["steamapps", "compatdata"];
        link_views(&at, &seat, &compat, "shortcuts", Some("earlier"), &links).unwrap();
        for name in ["111", "555"] {
            assert_eq!(std::fs::read_link(compatdata.join(name)).unwrap(), view);
        }
        assert!(compatdata.join("111.earlier/pfx").is_dir());
        assert!(std::fs::symlink_metadata(compatdata.join("999")).is_err());
        assert!(compatdata.join("888").is_symlink());
        let tools = [("GE-Proton".into(), Path::new(VIEW).join("tools/00bb"))];
        link_views(&at, &seat, &[TOOLS], "tools", None, &tools).unwrap();
        assert!(steam.join(format!("{TOOLS}/GE-Proton")).is_dir());
    }

    /// A program in the `users` folder of a prefix shown whole would be a tile that can't start.
    #[test]
    fn a_program_in_a_shown_prefix_s_users_folder_is_found() {
        let s = |v: &str| shortcuts::Value::Str(v.as_bytes().to_vec());
        let prefix = Path::new("/c/111");
        for (exe, hidden) in [
            ("pfx/drive_c/users/steamuser/Desktop/G/g.exe", true),
            ("pfx/drive_c/Games/G/g.exe", false),
        ] {
            let entry: Fields = vec![(b"Exe".to_vec(), s(&format!("\"/c/111/{exe}\"")))];
            assert_eq!(program_in_profile(&entry, "/c/111", prefix, prefix), hidden);
        }
    }

    /// The mask gives a seat Wine's settings from the owner's registry and no other key, in place
    /// of whatever an earlier version left at the name. A registry that isn't the owner's is not
    /// read.
    #[test]
    fn a_prefix_s_mask_gives_a_seat_a_registry_of_its_own() {
        let temp = tempfile::tempdir().unwrap();
        let (prefix, pfx) = (temp.path().join("111"), temp.path().join("mask/pfx"));
        std::fs::create_dir_all(prefix.join("pfx")).unwrap();
        std::fs::create_dir_all(&pfx).unwrap();
        let owner = "WINE REGISTRY Version 2\n\n[Software\\\\Launcher] 1\n\"token\"=\"secret\"\n\n\
                     [Software\\\\Wine\\\\DllOverrides] 1\n\"quartz\"=\"native\"\n";
        std::fs::write(prefix.join("pfx/user.reg"), owner).unwrap();
        for old in ["user.reg", "creation_sync_guard"] {
            let mode = rustix::fs::Mode::RUSR;
            let fifo = rustix::fs::FileType::Fifo;
            rustix::fs::mknodat(rustix::fs::CWD, pfx.join(old), fifo, mode, 0).unwrap();
        }
        let me = rustix::process::getuid().as_raw();
        let seat = Passwd {
            name: "s".into(),
            uid: me,
            gid: rustix::process::getgid().as_raw(),
            gecos: String::new(),
            home: temp.path().into(),
        };
        for _ in 0..2 {
            libraries::mask_files(&pfx, &seat, &prefix, me).unwrap();
            let registry = std::fs::read_to_string(pfx.join("user.reg")).unwrap();
            assert!(registry.contains("\"quartz\"=\"native\"") && !registry.contains("secret"));
            let guard = std::fs::metadata(pfx.join("creation_sync_guard")).unwrap();
            assert!(guard.is_file() && guard.len() == 0);
        }
        libraries::mask_files(&pfx, &seat, &prefix, me + 1).unwrap();
        let other = std::fs::read_to_string(pfx.join("user.reg")).unwrap();
        assert!(other.starts_with("WINE REGISTRY Version 2") && !other.contains("quartz"));
    }

    /// A seat's layer keeps its registry once a Proton start finished there. Before that, what
    /// a failed start left is taken away, so the seat starts from the mask's registry.
    #[test]
    fn a_start_that_never_finished_leaves_no_registry() {
        let temp = tempfile::tempdir().unwrap();
        let upper = temp.path();
        let left = [upper.join("pfx/user.reg"), upper.join("tracked_files")];
        libraries::forget_unfinished_start(upper).unwrap();
        std::fs::create_dir(upper.join("pfx")).unwrap();
        for finished in [false, true] {
            for file in &left {
                std::fs::write(file, "x").unwrap();
            }
            if finished {
                std::fs::write(upper.join("version"), "10.1000-105\n").unwrap();
            }
            libraries::forget_unfinished_start(upper).unwrap();
            assert!(left.iter().all(|file| file.exists() == finished));
        }
    }

    /// An earlier version's mask, with a whiteout at `user.reg`, becomes the mask of today, and
    /// what the failed start under it left in the seat's layer goes. A later start keeps the
    /// seat's registry.
    #[test]
    #[ignore = "needs root: hands files to another account"]
    fn an_earlier_mask_is_replaced_once() {
        use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _};
        // A container's own root is an overlay, which refuses the markers of another.
        let temp = tempfile::tempdir_in("/dev/shm").unwrap();
        let (prefix, dir) = (temp.path().join("111"), temp.path().join("overlay"));
        let (pfx, upper) = (dir.join("mask/pfx"), dir.join("upper"));
        for folder in [&prefix.join("pfx"), &pfx, &upper.join("pfx")] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let owner = "WINE REGISTRY Version 2\n\n[Software\\\\Wine\\\\DllOverrides] 1\n\"quartz\"=\"native\"\n";
        std::fs::write(prefix.join("pfx/user.reg"), owner).unwrap();
        for old in ["user.reg", "creation_sync_guard"] {
            let whiteout = rustix::fs::FileType::CharacterDevice;
            let none = rustix::fs::Mode::empty();
            rustix::fs::mknodat(rustix::fs::CWD, pfx.join(old), whiteout, none, 0).unwrap();
        }
        let left = [upper.join("pfx/user.reg"), upper.join("tracked_files")];
        let seat = Passwd {
            name: "s".into(),
            uid: 4242,
            gid: 4242,
            gecos: String::new(),
            home: temp.path().into(),
        };
        for kept in [false, true] {
            for file in &left {
                std::fs::write(file, "x").unwrap();
            }
            libraries::make_mask(&dir, &seat, &prefix, 0).unwrap();
            assert!(left.iter().all(|file| file.exists() == kept));
            let registry = std::fs::read_to_string(pfx.join("user.reg")).unwrap();
            assert!(registry.contains("\"quartz\"=\"native\""));
            for name in ["user.reg", "creation_sync_guard", "drive_c/users"] {
                let meta = std::fs::symlink_metadata(pfx.join(name)).unwrap();
                assert!(!meta.file_type().is_char_device() && meta.uid() == 4242);
            }
            let stamp = std::fs::symlink_metadata(pfx.join(".update-timestamp")).unwrap();
            assert!(stamp.file_type().is_char_device());
        }
    }

    /// A game whose folder or prefix didn't stage brings no tile or link, and its tool none
    /// either; the others stay.
    #[test]
    fn a_game_without_its_folder_or_prefix_brings_nothing() {
        let view = |key: &str| Path::new(VIEW).join("shortcuts").join(key);
        let at = |id: u32, key: &str| -> Fields {
            let dir = shortcuts::Value::Str(view(key).display().to_string().into_bytes());
            let mut fields = entry(id);
            fields.push((b"StartDir".to_vec(), dir));
            fields
        };
        let link = |name: &str, key: &str| (name.to_owned(), view(key));
        let mut picked = Picked {
            entries: vec![at(1, "00aa"), at(2, "00bb"), at(3, "00bb"), at(4, "00bb")],
            prefixes: vec![link("1", "00dd"), link("2", "00aa"), link("3", "00bb")],
            tools: vec![link("Lost", "00aa"), link("Kept", "00cc")],
            ..Picked::default()
        };
        picked.leave_out(&[Overlay {
            root: "/g".into(),
            key: "00aa".into(),
            view: view("00aa"),
            owner: 1000,
            idmap: String::new(),
            prefix: true,
        }]);
        assert_eq!(picked.entries, [at(3, "00bb"), at(4, "00bb")]);
        assert_eq!(picked.prefixes, [link("3", "00bb")]);
        assert_eq!(picked.tools, [link("Kept", "00cc")]);
    }

    #[test]
    fn a_folder_directly_in_the_home_stays_home() {
        let home = Path::new("/home/u");
        assert!(in_home_itself(Path::new("/home/u/Downloads"), home));
        assert!(in_home_itself(Path::new("/home/u/Games"), home));
        assert!(!in_home_itself(Path::new("/home/u/Games/Celeste"), home));
        assert!(!in_home_itself(Path::new("/home/u"), home));
        assert!(!in_home_itself(Path::new("/mnt/games/Celeste"), home));
    }

    /// The home itself, or a folder directly in it that holds a Steam, is fixed by moving the
    /// game; a deeper folder that holds a Steam is not.
    #[test]
    fn a_game_at_the_home_is_fixed_by_moving_it() {
        let home = Path::new("/home/u");
        assert!(at_home(Refused::HoldsHome, home, home));
        assert!(!at_home(Refused::HoldsHome, Path::new("/home"), home));
        assert!(at_home(
            Refused::SteamSignIn,
            Path::new("/home/u/.local"),
            home
        ));
        assert!(!at_home(
            Refused::SteamSignIn,
            Path::new("/home/u/.local/share"),
            home
        ));
        assert!(!at_home(
            Refused::InLibrary,
            Path::new("/home/u/Games"),
            home
        ));
    }

    #[test]
    fn a_folder_inside_another_shares_its_overlay() {
        let kept = outermost(vec![
            PathBuf::from("/g/A/bin"),
            PathBuf::from("/g/B"),
            PathBuf::from("/g/A"),
            PathBuf::from("/g/AB"),
        ]);
        assert_eq!(
            kept,
            [Path::new("/g/A"), Path::new("/g/AB"), Path::new("/g/B")]
        );
    }

    /// Options that still reach into the owner's home after the move keep the shortcut there.
    #[test]
    fn options_naming_the_owner_s_home_keep_a_shortcut_home() {
        let s = |v: &str| shortcuts::Value::Str(v.as_bytes().to_vec());
        let with = |options: &str| -> Fields { vec![(b"LaunchOptions".to_vec(), s(options))] };
        let homes = [Path::new("/home/o"), Path::new("/var/home/o")];
        assert!(names_home(
            &with("-L '/var/home/o/Emulation/roms/x.sfc'"),
            homes
        ));
        assert!(names_home(&with("--cfg /home/o/.config/x"), homes));
        assert!(!names_home(
            &with("--data /run/media/punktfunk/shortcuts/00aa/x"),
            homes
        ));
        assert!(!names_home(&with("/home/other/x /home/o2/x"), homes));
        assert!(!names_home(&Vec::new(), homes));
    }

    /// A seat user that is whoever runs the test, so its files can be handed to it.
    fn seat_user(temp: &Path) -> Passwd {
        Passwd {
            name: "pf-seat-1".into(),
            uid: rustix::process::getuid().as_raw(),
            gid: rustix::process::getgid().as_raw(),
            gecos: String::new(),
            home: temp.join("home"),
        }
    }

    fn entry(id: u32) -> Fields {
        let appid = shortcuts::Value::Fixed(2, id.to_le_bytes().to_vec());
        vec![(b"appid".to_vec(), appid)]
    }

    /// Every art name of `ids` in the owner's grid at `grid`, as [`pick`] lists them.
    fn art(grid: &Path, ids: &[u32]) -> Vec<(u32, String, Rc<OwnedFd>)> {
        let grid = Rc::new(safe_open::dir(grid).unwrap());
        (ids.iter())
            .flat_map(|&id| shortcuts::art_names(id).map(move |name| (id, name)))
            .map(|(id, name)| (id, name, Rc::clone(&grid)))
            .collect()
    }

    /// Each signed-in account gets the art of the shortcuts the merge put there. Art the seat
    /// has already stays as it is, and an appid the merge left out brings none.
    #[test]
    fn a_made_seat_gets_the_owner_s_art_in_each_signed_in_account() {
        let temp = tempfile::tempdir().unwrap();
        let seat = seat_user(temp.path());
        let owner_grid = temp.path().join("owner/grid");
        std::fs::create_dir_all(&owner_grid).unwrap();
        for (name, bytes) in [
            ("1p.png", "cover"),
            ("1_hero.jpg", "hero"),
            ("2p.png", "owner"),
        ] {
            std::fs::write(owner_grid.join(name), bytes).unwrap();
        }
        let steam = seat.home.join(steam_home::SEAT_STEAMS[0]);
        let (both, theirs) = (
            steam.join("userdata/10/config"),
            steam.join("userdata/20/config"),
        );
        std::fs::create_dir_all(both.join("grid")).unwrap();
        std::fs::create_dir_all(&theirs).unwrap();
        std::fs::write(both.join("grid/1p.png"), "cover").unwrap();
        // The person's own shortcut has appid 2, so the owner's 2 stays out of this account.
        std::fs::write(theirs.join("shortcuts.vdf"), shortcuts::write(&[entry(2)])).unwrap();
        let inode = |path: &Path| std::fs::metadata(path).unwrap().ino();
        let kept = inode(&both.join("grid/1p.png"));
        let picked = Picked {
            entries: vec![entry(1), entry(2)],
            art: art(&owner_grid, &[1, 2]),
            owner: seat.uid,
            ..Picked::default()
        };
        let ours = place(&seat, &picked, &BTreeSet::new());
        assert_eq!(ours, BTreeSet::from([1, 2]));
        let read = |path: PathBuf| std::fs::read_to_string(path).ok();
        assert_eq!(
            inode(&both.join("grid/1p.png")),
            kept,
            "the same art isn't rewritten"
        );
        assert_eq!(read(both.join("grid/1_hero.jpg")).as_deref(), Some("hero"));
        assert_eq!(read(both.join("grid/2p.png")).as_deref(), Some("owner"));
        assert_eq!(read(theirs.join("grid/1p.png")).as_deref(), Some("cover"));
        assert_eq!(
            read(theirs.join("grid/1_hero.jpg")).as_deref(),
            Some("hero")
        );
        assert_eq!(read(theirs.join("grid/2p.png")), None, "the person's appid");
    }

    /// Art past what one start may write keeps the seat's copy as it is and arrives at a later
    /// start. Art the seat already has costs nothing.
    #[test]
    fn art_past_the_start_s_budget_waits_for_the_next_start() {
        let temp = tempfile::tempdir().unwrap();
        let seat = seat_user(temp.path());
        let owner_grid = temp.path().join("owner/grid");
        std::fs::create_dir_all(&owner_grid).unwrap();
        std::fs::write(owner_grid.join("1p.png"), "cover").unwrap();
        std::fs::write(owner_grid.join("1_hero.jpg"), "hero").unwrap();
        let root = seat.home.join(steam_home::SEAT_STEAMS[0]);
        let config = root.join("userdata/10/config");
        std::fs::create_dir_all(&config).unwrap();
        let picked = Picked {
            entries: vec![entry(1)],
            art: art(&owner_grid, &[1]),
            owner: seat.uid,
            ..Picked::default()
        };
        let steam = safe_open::dir(&root).unwrap();
        let read = |name: &str| std::fs::read_to_string(config.join(name)).ok();
        let inode = || std::fs::metadata(config.join("grid/1p.png")).unwrap().ino();
        let (mut ours, mut budget) = (BTreeSet::new(), 5);
        place_in(
            &steam,
            &seat,
            &picked,
            &BTreeSet::new(),
            &mut ours,
            &mut budget,
        )
        .unwrap();
        assert!(config.join("shortcuts.vdf").is_file());
        assert_eq!(read("grid/1p.png").as_deref(), Some("cover"));
        assert_eq!(read("grid/1_hero.jpg"), None, "over the budget");
        assert_eq!(budget, 0);
        let cover = inode();
        let mut budget = 100;
        place_in(
            &steam,
            &seat,
            &picked,
            &ours.clone(),
            &mut ours,
            &mut budget,
        )
        .unwrap();
        assert_eq!(read("grid/1_hero.jpg").as_deref(), Some("hero"));
        assert_eq!(inode(), cover, "the same art isn't rewritten");
        assert_eq!(budget, 96, "only the new art is charged");
    }

    /// A seat whose tools folder is a link of its own gets no tool there, and still every game with
    /// the link to its prefix, also where an earlier start wrote the game but no record of it.
    #[test]
    fn a_linked_tools_folder_keeps_only_the_tools_away() {
        let temp = tempfile::tempdir().unwrap();
        let seat = seat_user(temp.path());
        let steam = seat.home.join(steam_home::SEAT_STEAMS[0]);
        let elsewhere = temp.path().join("elsewhere");
        std::fs::create_dir_all(steam.join("userdata/10/config")).unwrap();
        std::fs::create_dir(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, steam.join(TOOLS)).unwrap();
        let view = Path::new(VIEW).join("shortcuts/00aa");
        let picked = Picked {
            entries: vec![entry(1)],
            tools: vec![("Tool".into(), Path::new(VIEW).join("tools/00bb"))],
            prefixes: vec![("1".into(), view.clone())],
            ..Picked::default()
        };
        // An entry of the box's that no record names, as a start that broke off leaves it.
        let mut left = entry(1);
        let dir = shortcuts::Value::Str(view.display().to_string().into_bytes());
        left.push((b"StartDir".to_vec(), dir));
        let file = steam.join("userdata/10/config/shortcuts.vdf");
        std::fs::write(file, shortcuts::write(&[left])).unwrap();
        assert_eq!(place(&seat, &picked, &BTreeSet::new()), BTreeSet::from([1]));
        let link = std::fs::read_link(steam.join("steamapps/compatdata/1")).unwrap();
        assert_eq!(link, view);
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
    }

    /// A seat's `config.vdf` over the cap gets no Proton row and stays as it is, while the
    /// shortcuts still go in. The same settings within the cap get the row.
    #[test]
    fn a_seat_s_config_vdf_over_the_cap_gets_no_proton_row() {
        let settings = "\"InstallConfigStore\" { \"Software\" { \"Valve\" { \"Steam\" { } } } }\n";
        let row = CompatRow {
            appid: 1,
            block: "{ \"name\" \"proton-x\" }".into(),
            tool: "proton-x".into(),
        };
        let picked = Picked {
            entries: vec![entry(1)],
            compat: vec![row],
            ..Picked::default()
        };
        let cap = libraries::MAX_TEXT_VDF_BYTES as usize;
        let over = format!("{settings}//{}\n", "x".repeat(cap));
        for (text, gets_row) in [(settings.to_owned(), true), (over, false)] {
            let temp = tempfile::tempdir().unwrap();
            let seat = seat_user(temp.path());
            let steam = seat.home.join(steam_home::SEAT_STEAMS[0]);
            std::fs::create_dir_all(steam.join("userdata/10/config")).unwrap();
            std::fs::create_dir_all(steam.join("config")).unwrap();
            std::fs::write(steam.join("config/config.vdf"), &text).unwrap();
            assert_eq!(place(&seat, &picked, &BTreeSet::new()), BTreeSet::from([1]));
            let after = std::fs::read_to_string(steam.join("config/config.vdf")).unwrap();
            assert_eq!(after.contains("proton-x"), gets_row);
            assert!(
                gets_row || after == text,
                "the file over the cap is unchanged"
            );
            assert!(steam.join("userdata/10/config/shortcuts.vdf").is_file());
        }
    }
}
