//! Shows the box owner's Steam libraries to a made seat, without copying them.
//!
//! Each library the owner's Steam lists appears in the seat at `/run/media/punktfunk/<key>`:
//!
//! - Its `steamapps` folder comes through an id-mapped mount. On disk every file still belongs
//!   to the owner. Inside the seat it belongs to the seat's user, so the seat's Steam can play,
//!   update and run Proton from it with no ACL.
//! - The folder around it is the seat's own, on the library's drive ([`make_anchor`]). Steam
//!   reads the free space for an install from there.
//! - The seat's own `compatdata` and `shadercache`, under `seats/<id>/private/<key>`, are mounted
//!   over the owner's, and the library's real path is hidden from the unit. Of the owner's Wine
//!   prefixes, only a shortcut's game folder or the prefix it runs in reaches a seat ([`rom_root`]).
//!
//! The supervisor has no `CAP_SYS_ADMIN`, so it cannot mount. The seat's unit does it before each
//! start: an `ExecStartPre=+` line runs [`super::mount_share`], which checks the folder again and
//! mounts it on a root-only stage under [`STAGE_ROOT`]. The line goes through `nsenter` into PID
//! 1's mount namespace, because systemd gives even a `+` command the unit's own namespace.
//! `BindPaths=` then carries the stage into the seat. The libraries are read at each start, so a
//! drive the owner mounts later reaches the seat on its next start.
//!
//! With the box setting `seat_library_writable` off (`library_writable` in [`DEFAULTS`]) the
//! mounts are read-only, and the few files a game must write get private copies ([`spots`]). A
//! folder the owner granted a plugin is read-only ([`Rom`]); a shortcut's is an [`Overlay`].

use super::accounts::Passwd;
use super::layout::{self, make_dir};
use super::library_copy::names;
use super::library_folder::{self, Folder};
use super::{err, run, safe_open, steam_home, trust_copy};
use crate::backend::BackendError;
use crate::model::SeatId;
use crate::steam;
use std::collections::HashSet;
use std::io::Write as _;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};

/// What a seat keeps its own of in each library. Steam stages updates in `temp`.
pub(super) const PRIVATE: [&str; 4] = ["compatdata", "shadercache", "downloading", "temp"];

/// The [`PRIVATE`] folders a writable library shares with the owner: Steam stages a download
/// there and renames it into `common`, which only works on one mount of one drive.
const STAGING: [&str; 2] = ["downloading", "temp"];

/// Root-only: each seat's stages wait here for its unit to bind them, and [`super::mount_share`] names
/// a scratch beside each that no one else can swap.
pub(super) const STAGE_ROOT: &str = "/run/punktfunk/libraries";

/// Where a seat sees each library and the shared games folder: in its own `/run/media`, a tmpfs
/// only root writes, so a seat can't swap a bind target for a link. Steam's client container
/// shares `/run/media` and no part of `/var`, where both live on the host.
pub(super) const VIEW: &str = "/run/media/punktfunk";

/// Filesystems that take an idmapped mount. A library elsewhere (exFAT, NTFS, FUSE) is skipped.
/// ZFS takes one from OpenZFS 2.2; an older one fails the mount, which [`unmounted`] reports.
pub(super) const IDMAP_FS: [&str; 5] = ["btrfs", "ext4", "xfs", "f2fs", "zfs"];

/// `pf_host_config::seat_defaults::FILE`, which the box writes into its config dir.
const DEFAULTS: &str = "seat-defaults.json";

const LIST: &str = "libraryfolders.vdf";
/// The file Steam keeps at a library's root, with the library's id and label.
const ROOT_FILE: &str = "libraryfolder.vdf";
const LIST_TEMP: &str = "libraryfolders.vdf.punktfunk";
/// Root tokenises a text VDF whole, at about 40 bytes a byte. A real library list is a few
/// kilobytes, a real `config.vdf` tens of kilobytes.
pub(super) const MAX_TEXT_VDF_BYTES: u64 = 1024 * 1024;

/// One of the owner's libraries a seat sees.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Library {
    /// The owner's `steamapps`, canonical.
    pub steamapps: PathBuf,
    /// Its folder under the seat's: a hash of the path, so the seat's prefixes stay with it.
    pub key: String,
    /// What the seat writes in it while it is read-only; empty while it is writable.
    pub spots: Vec<Spot>,
    /// The seat's folder on the library's drive ([`make_anchor`]); `None` keeps it on the seat's.
    pub anchor: Option<PathBuf>,
}

/// A path under a read-only `steamapps` the seat gets a private copy of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Spot {
    /// Relative to `steamapps`.
    pub path: PathBuf,
    pub dir: bool,
}

/// A root the owner granted a plugin, which a seat sees read-only at its own path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Rom {
    /// Canonical.
    pub root: PathBuf,
    /// Its stage's name: a hash of the path, as a library's.
    pub key: String,
    /// `X-mount.idmap=` when its filesystem takes one. Without, a plain bind shows what the
    /// files' own modes let anyone read.
    pub idmap: Option<String>,
}

/// One of the owner's folders a seat sees at `view` as its own: the owner's files below,
/// idmapped as the seat's, and the seat's writes above, kept under [`overlay_dir`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Overlay {
    /// Canonical, and the owner's.
    pub root: PathBuf,
    /// Its stage's name: a hash of the path.
    pub key: String,
    pub view: PathBuf,
    /// The uid the stage checks the folder against.
    pub owner: u32,
    /// `X-mount.idmap=` of the lower layer.
    pub idmap: String,
    /// `root` is a Proton prefix that a shortcut runs in. Between it and the seat's writes lies a
    /// root-only layer ([`MASK`]) that hides the prefix's `users` folder and per-user registry.
    pub prefix: bool,
}

/// What a seat's unit needs to show the owner's libraries and granted roots.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Shares {
    pub nsenter: PathBuf,
    /// This binary, whose [`super::mount_share`] mounts each folder.
    pub seats: PathBuf,
    pub mount: PathBuf,
    pub umount: PathBuf,
    /// Whose each library and its seat folder must be: the Steam's owner.
    pub steam_owner: u32,
    /// `X-mount.idmap=`: the owner's ids on disk, the seat's in the mount.
    pub idmap: String,
    /// The box's `seat_library_writable` is off.
    pub read_only: bool,
    /// Whether the seat sees the shared games folder ([`needs_games`]).
    pub games: bool,
    pub libraries: Vec<Library>,
    /// The folder of every library the owner's Steam lists, of those not in `libraries` too: each
    /// `steamapps` is hidden at its own path.
    pub folders: Vec<Folder>,
    pub roms: Vec<Rom>,
    /// The account that must be able to read each of `roms`: the owner's.
    pub reader: Option<String>,
    /// The owner's home, canonical, when a root lies in it: an empty folder covers it in the
    /// seat, so the seat can walk to the root through a home that is closed to it.
    pub home: Option<PathBuf>,
    pub overlays: Vec<Overlay>,
}

pub(super) fn libraries_dir(state: &Path, id: &SeatId) -> PathBuf {
    layout::seat_dir(state, id).join("libraries")
}

/// The seat's folder for library `key` on the seat's drive, bound at its [`VIEW`] path when the
/// library's drive holds no anchor ([`make_anchor`]).
fn root_dir(state: &Path, id: &SeatId, key: &str) -> PathBuf {
    libraries_dir(state, id).join(key)
}

/// Library `key` as the seat and its Steam see it.
fn view_dir(key: &str) -> PathBuf {
    Path::new(VIEW).join(key)
}

/// The shared games folder as the seat and its Steam see it.
pub(super) fn games_view() -> PathBuf {
    Path::new(VIEW).join("games")
}

fn private_dir(state: &Path, id: &SeatId, key: &str) -> PathBuf {
    layout::seat_dir(state, id).join("private").join(key)
}

pub(super) fn stage_dir(id: &SeatId, key: &str) -> PathBuf {
    Path::new(STAGE_ROOT).join(id.as_str()).join(key)
}

/// Where seat `id` keeps its writes to overlay `key`: `upper` and overlayfs's `work`, and the
/// [`MASK`] and [`HIDE`] of a prefix.
pub(super) fn overlay_dir(state: &Path, id: &SeatId, key: &str) -> PathBuf {
    layout::seat_dir(state, id).join("overlays").join(key)
}

/// The folder in an [`overlay_dir`] that holds a prefix's middle layer ([`make_mask`]).
/// [`super::mount_share`] never shows the prefix without it and [`HIDE`].
pub(super) const MASK: &str = "mask";
/// The folder beside [`MASK`] with the layer below it.
pub(super) const HIDE: &str = "hide";

/// A `user.reg` over this size isn't read: the seat then starts from Wine's defaults alone.
const MAX_USER_REG_BYTES: u64 = 32 * 1024 * 1024;

/// The middle layer of a prefix's overlay in `dir`, which hides the owner's profile in `prefix`
/// from the seat. Only root can enter the layer. Its folders are the seat's, so Wine takes the
/// prefix as the seat's own.
///
/// - `users` is empty: a whiteout in [`HIDE`], the layer below, ends the owner's there. The
///   supervisor lacks `CAP_SYS_ADMIN`, which a `trusted.` attribute on `users` would need.
/// - `user.reg` holds Wine's own settings alone ([`seat_user_reg`]).
/// - `user.reg` and `creation_sync_guard` exist, so no Proton fills the prefix from its default
///   one. That copy stops at the first link into a Proton folder the seat can't reach.
/// - `.update-timestamp` is gone, so Wine updates the prefix at the seat's first start. The
///   update writes Wine's defaults into `user.reg` and makes the folders in `users`.
///
/// [`seat_user_reg`]: steam::prefix::seat_user_reg
pub(super) fn make_mask(
    dir: &Path,
    seat: &Passwd,
    prefix: &Path,
    owner: u32,
) -> std::io::Result<()> {
    use rustix::fs::{FileType, Mode};
    use std::os::unix::fs::FileTypeExt as _;
    let whiteout = |path: &Path| match rustix::fs::mknodat(
        rustix::fs::CWD,
        path,
        FileType::CharacterDevice,
        Mode::empty(),
        0,
    ) {
        Ok(()) | Err(rustix::io::Errno::EXIST) => Ok(()),
        Err(e) => Err(std::io::Error::from(e)),
    };
    let own = |path: &Path| std::os::unix::fs::chown(path, Some(seat.uid), Some(seat.gid));
    let mask = dir.join(MASK);
    make_dir(&mask, 0o700)?;
    let pfx = mask.join("pfx");
    let users = pfx.join("drive_c/users");
    for folder in [&pfx, &pfx.join("drive_c"), &users] {
        if std::fs::symlink_metadata(folder).is_err() {
            std::fs::create_dir(folder)?;
        }
        own(folder)?;
    }
    let hide = dir.join(HIDE);
    make_dir(&hide, 0o700)?;
    std::fs::create_dir_all(hide.join("pfx/drive_c"))?;
    whiteout(&hide.join("pfx/drive_c/users"))?;
    // A whiteout at `user.reg` is an earlier version's mask, under which Proton couldn't start.
    let earlier = std::fs::symlink_metadata(pfx.join("user.reg"))
        .is_ok_and(|meta| meta.file_type().is_char_device());
    if earlier {
        forget_unfinished_start(&dir.join("upper"))?;
    }
    mask_files(&pfx, seat, prefix, owner)?;
    whiteout(&pfx.join(".update-timestamp"))
}

/// The seat's `user.reg` and `creation_sync_guard` in `pfx`, a mask's `pfx` folder
/// ([`make_mask`]), for the owner's `prefix`. Each takes the place of what is there: an earlier
/// version left a whiteout at either name.
pub(super) fn mask_files(
    pfx: &Path,
    seat: &Passwd,
    prefix: &Path,
    owner: u32,
) -> std::io::Result<()> {
    let registry = steam::prefix::seat_user_reg(&owner_user_reg(prefix, owner));
    for (name, bytes) in [
        ("user.reg", registry.as_slice()),
        ("creation_sync_guard", &[]),
    ] {
        let new = pfx.join(format!("{name}.new"));
        std::fs::write(&new, bytes)?;
        std::os::unix::fs::chown(&new, Some(seat.uid), Some(seat.gid))?;
        std::fs::rename(&new, pfx.join(name))?;
    }
    Ok(())
}

/// Takes from `upper`, a seat's layer over a prefix, what a start that never finished left: a
/// `user.reg` that covers the mask's, and a list of the prefix's files cut short. Proton writes
/// `version` at the end of each prefix setup it finishes; a layer that has one is the seat's.
pub(super) fn forget_unfinished_start(upper: &Path) -> std::io::Result<()> {
    use rustix::fs::{statat, unlinkat, AtFlags};
    let upper = safe_open::dir(upper)?;
    if statat(&upper, "version", AtFlags::SYMLINK_NOFOLLOW).is_ok() {
        return Ok(());
    }
    let gone = |result| match result {
        Ok(()) | Err(rustix::io::Errno::NOENT) => Ok(()),
        Err(e) => Err(std::io::Error::from(e)),
    };
    gone(unlinkat(&upper, "tracked_files", AtFlags::empty()))?;
    match safe_open::dir_at(&upper, "pfx")? {
        Some(pfx) => gone(unlinkat(&pfx, "user.reg", AtFlags::empty())),
        None => Ok(()),
    }
}

/// The `user.reg` of the owner's `prefix`, read without following a link and only when it is
/// `owner`'s. Empty when there is none to read.
fn owner_user_reg(prefix: &Path, owner: u32) -> Vec<u8> {
    let read = || {
        let pfx = safe_open::walk(safe_open::dir(prefix).ok()?, &["pfx"]).ok()??;
        let (file, meta) = safe_open::file_at(&pfx, "user.reg", MAX_USER_REG_BYTES).ok()??;
        (meta.uid() == owner)
            .then(|| safe_open::read_opened(file, &meta, "user.reg", MAX_USER_REG_BYTES).ok())?
    };
    read().unwrap_or_default()
}

/// The stage of the seat's folder on the drive of library `key`.
fn anchor_stage(id: &SeatId, key: &str) -> PathBuf {
    stage_dir(id, &format!("{key}.root"))
}

pub(super) fn key(steamapps: &Path) -> String {
    use std::os::unix::ffi::OsStrExt as _;
    let bytes = steamapps.as_os_str().as_bytes();
    let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, bytes);
    hex::encode(&digest.as_ref()[..8])
}

/// libmount writes each triple into the mount's user namespace as given, and the kernel reads the
/// first id as the one on disk. mount(8) names the two columns the other way around.
pub(super) fn idmap(owner: (u32, u32), seat: &Passwd) -> String {
    format!("u:{}:{}:1 g:{}:{}:1", owner.0, seat.uid, owner.1, seat.gid)
}

/// A path a unit file carries inside double quotes as written: no escape, specifier or variable,
/// and no `:`, which `BindPaths=` reads as the source/target split.
pub(super) fn unit_safe(path: &str) -> bool {
    !path
        .chars()
        .any(|c| c.is_control() || matches!(c, '"' | '\\' | '%' | '$' | ':'))
}

/// The list of library folders the Steam at `root` keeps. Steam writes the same list into
/// `steamapps`, where a seat's user can replace it, so root reads only this one.
pub(super) fn library_list(root: &Path) -> PathBuf {
    root.join("config").join(LIST)
}

/// The `steamapps` of the library at `path`, which may be a link to another drive, `owner`'s or
/// root's. A link a seat could have made would name any folder of the owner's to share, so it is
/// refused: another user's, or one inside a folder a seat writes, where new files are the owner's.
pub(super) fn steamapps_of(path: &str, owner: u32) -> Result<PathBuf, &'static str> {
    let library = std::fs::canonicalize(path).map_err(|_| "not found")?;
    let steamapps = library.join("steamapps");
    let meta = std::fs::symlink_metadata(&steamapps).map_err(|_| "no steamapps folder")?;
    let shared = |part: &std::ffi::OsStr| part == "steamapps" || part == steam::SEAT_ROOTS;
    if meta.is_symlink() && (![0, owner].contains(&meta.uid()) || library.iter().any(shared)) {
        return Err("its steamapps is a link a seat could have made");
    }
    std::fs::canonicalize(steamapps).map_err(|_| "no steamapps folder")
}

/// The library at `path` as a seat would see it, with its `steamapps`' device and inode, or why
/// a seat can't.
fn check(
    path: &str,
    owner_uid: u32,
    fstype: &impl Fn(&Path) -> Option<String>,
) -> Result<(Library, (u64, u64)), &'static str> {
    let steamapps = steamapps_of(path, owner_uid)?;
    if !steamapps.to_str().is_some_and(unit_safe) {
        return Err("its path has characters a unit file can't carry");
    }
    let meta = std::fs::symlink_metadata(&steamapps).map_err(|_| "no steamapps folder")?;
    if !meta.is_dir() {
        return Err("no steamapps folder");
    }
    if meta.uid() != owner_uid {
        return Err("its steamapps isn't the owner's");
    }
    if !fstype(&steamapps).is_some_and(|t| IDMAP_FS.contains(&t.as_str())) {
        return Err("its filesystem can't take an idmapped mount");
    }
    for name in PRIVATE {
        let private = std::fs::symlink_metadata(steamapps.join(name));
        if private.is_ok_and(|m| !m.is_dir()) {
            return Err("a folder a seat keeps its own of is a link or a file");
        }
    }
    let inode = (meta.dev(), meta.ino());
    Ok((
        Library {
            key: key(&steamapps),
            steamapps,
            spots: Vec::new(),
            anchor: None,
        },
        inode,
    ))
}

/// The Flatpak Steam's own folder, which its sandbox shows as the user's home.
const FLATPAK_HOME: &str = ".var/app/com.valvesoftware.Steam";

/// The folders the owner's Steam at `root` lists in `vdf`, as the host sees them. Entry `0` is that
/// install itself, whatever path Steam saw it at: a Flatpak writes its sandbox's. A Flatpak's
/// other folders under the owner's home lie in its own folder unless the home holds them.
fn listed(vdf: &str, root: &Path) -> Vec<String> {
    let mut paths = steam::library_paths(vdf);
    if let Some(own) = paths.first_mut() {
        *own = root.to_string_lossy().into_owned();
    }
    let sandbox = root.ancestors().find(|dir| dir.ends_with(FLATPAK_HOME));
    let Some((app, home)) = sandbox.and_then(|app| Some((app, app.parent()?.parent()?.parent()?)))
    else {
        return paths;
    };
    for path in paths.iter_mut().skip(1) {
        let Ok(inside) = Path::new(path.as_str()).strip_prefix(home) else {
            continue;
        };
        let kept = app.join(inside);
        if !Path::new(path.as_str()).join("steamapps").is_dir() && kept.join("steamapps").is_dir() {
            *path = kept.to_string_lossy().into_owned();
        }
    }
    paths
}

/// The libraries at `paths` a seat can see, each once.
fn find(
    paths: &[String],
    owner_uid: u32,
    fstype: impl Fn(&Path) -> Option<String>,
) -> Vec<Library> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for path in paths {
        match check(path, owner_uid, &fstype) {
            Ok((library, inode)) => {
                if seen.insert(inode) {
                    out.push(library);
                }
            }
            Err(reason) => {
                tracing::info!(library = %path, reason, "owner's library not shown to seats")
            }
        }
    }
    out
}

/// The folders in `dir` a unit file can name, sorted. A link is not a folder.
fn folders(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<String> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| unit_safe(name))
        .collect();
    out.sort();
    out
}

/// The few places a game still writes in a read-only `steamapps`, as they are found there:
///
/// - each Steam Linux Runtime's `var`, and `files/.ref` in each of the runtime's
///   `*_platform_*` folders. pressure-vessel opens these before a native game starts.
/// - each Proton's `dist.lock`
///
/// If one of these is read-only, the launch fails with EROFS. Links are never followed. A file
/// that doesn't exist yet stays read-only.
fn spots(steamapps: &Path) -> Vec<Spot> {
    let found = |spot: &Spot| {
        let meta = std::fs::symlink_metadata(steamapps.join(&spot.path));
        meta.is_ok_and(|m| if spot.dir { m.is_dir() } else { m.is_file() })
    };
    let spot = |path: PathBuf, dir| Spot { path, dir };
    let mut out = Vec::new();
    for name in folders(&steamapps.join("common")) {
        let tool = Path::new("common").join(&name);
        if name.starts_with("SteamLinuxRuntime_") {
            out.push(spot(tool.join("var"), true));
            let platforms = folders(&steamapps.join(&tool));
            for platform in platforms.iter().filter(|p| p.contains("_platform_")) {
                let files = spot(tool.join(platform).join("files"), true);
                if found(&files) {
                    out.push(spot(files.path.join(".ref"), false));
                }
            }
        } else if name.starts_with("Proton") {
            out.push(spot(tool.join("dist.lock"), false));
        }
    }
    out.retain(found);
    out
}

/// The box's `seat_library_writable`, read from its [`DEFAULTS`] in `box_dir`. On when the box
/// wrote none, or none that names the setting. A file that can't be read, or a value that isn't
/// a bool, reads as off: this setting only ever narrows what a seat may do.
fn writable(box_dir: &Path) -> bool {
    let read = || -> std::io::Result<bool> {
        let path = box_dir.join(DEFAULTS);
        let Some((bytes, _)) = safe_open::read(&path, trust_copy::MAX_TRUST_BYTES)? else {
            return Ok(true);
        };
        let defaults: serde_json::Value = serde_json::from_slice(&bytes)?;
        let object = defaults.as_object().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "not a JSON object")
        })?;
        Ok(object
            .get("library_writable")
            .is_none_or(|value| value.as_bool().unwrap_or(false)))
    };
    read().unwrap_or_else(|error| {
        tracing::warn!(%error, "seat defaults unreadable; the owner's libraries are read-only");
        false
    })
}

pub(super) fn fstype(path: &Path) -> Option<String> {
    let path = path.to_str()?;
    let found = run(
        "findmnt",
        "findmnt",
        &["-n", "-o", "FSTYPE", "--target", path],
    );
    Some(found.ok()?.trim().to_owned())
}

/// What seat `seat` is shown of the owner's: the libraries of the Steam at `steam_root`, read-only
/// when the box's defaults in `box_dir` say so, and every root `owner` granted a plugin. Their
/// folders are put in place under `state`, and the libraries logged. `None` without the mount
/// tools or a path to this binary a unit file can carry.
pub(super) fn share(
    box_dir: &Path,
    state: &Path,
    id: &SeatId,
    seat: &Passwd,
    steam_root: Option<&Path>,
    owner: Option<&Passwd>,
) -> Option<Shares> {
    let [Some(nsenter), Some(mount), Some(umount)] =
        ["nsenter", "mount", "umount"].map(super::checks::which)
    else {
        tracing::warn!("nsenter, mount or umount not found; no library shown");
        return None;
    };
    let Some(seats) = this_binary() else {
        tracing::warn!("this binary's path can't go in a unit file; no library shown");
        return None;
    };
    let read_only = !writable(box_dir);
    let Listed {
        owner: steam_owner,
        idmap,
        mut folders,
        libraries,
    } = steam_root
        .and_then(|root| steam_libraries(state, id, seat, root, read_only))
        .unwrap_or_default();
    // Each folder the seat's Steam lists, beside the owner's library it is.
    let shown: Vec<String> = (libraries.iter())
        .map(|library| format!("{} {}", library.key, library.steamapps.display()))
        .collect();
    tracing::info!(seat = %id, read_only, libraries = ?shown, "owner's libraries shown to the seat");
    let (roms, home) = owner.map_or_else(Default::default, |owner| {
        granted_roms(state, id, seat, owner, &libraries, steam_root)
    });
    let steam = steam_root.and_then(|root| std::fs::canonicalize(root).ok());
    for folder in &mut folders {
        folder.view = folder.denied
            && needs_view(&folder.path, steam.as_deref(), home.as_deref(), &roms)
            && make_stage(id, &folder.stage_key()).is_ok();
    }
    let games = read_only || libraries.is_empty() || needs_games(state);
    Some(Shares {
        nsenter,
        seats,
        mount,
        umount,
        steam_owner,
        idmap,
        read_only,
        games,
        libraries,
        folders,
        roms,
        reader: owner.map(|owner| owner.name.clone()),
        home,
        overlays: Vec::new(),
    })
}

/// Whether a seat kept out of the library folder `path` needs a view of what lies beside
/// `steamapps`. It doesn't where that is out of its sight already: under `/run/media`, in the
/// owner's `home` below a cover, or in a granted root. Nor does it in the owner's `steam` folder,
/// which holds Steam's own files and sign-in, unless a granted root lies there.
fn needs_view(path: &Path, steam: Option<&Path>, home: Option<&Path>, roms: &[Rom]) -> bool {
    let covered = path.starts_with("/run/media")
        || home.is_some_and(|home| path.starts_with(home))
        || roms.iter().any(|rom| path.starts_with(&rom.root));
    let leads_to_a_root = || roms.iter().any(|rom| rom.root.starts_with(path));
    !covered && (steam != Some(path) || leads_to_a_root())
}

/// Whether the shared games folder under `state` holds anything of the seats': a game, or a file
/// beside Steam's own. A seat that can install into the owner's libraries sees the folder only
/// then, as Steam would show it as one more drive. A folder that can't be read counts as in use.
fn needs_games(state: &Path) -> bool {
    let holds = || -> std::io::Result<bool> {
        let games = safe_open::dir(&layout::games_dir(state))?;
        let ours =
            |name: &String| name == "steamapps" || name == ROOT_FILE || name.starts_with('.');
        if names(&games)?.iter().any(|name| !ours(name)) {
            return Ok(true);
        }
        let Some(steamapps) = safe_open::dir_at(&games, "steamapps")? else {
            return Ok(false);
        };
        if names(&steamapps)?.iter().any(|name| name.ends_with(".acf")) {
            return Ok(true);
        }
        let common = safe_open::dir_at(&steamapps, "common")?;
        common.map_or(Ok(false), |common| Ok(!names(&common)?.is_empty()))
    };
    holds().unwrap_or_else(|error| error.kind() != std::io::ErrorKind::NotFound)
}

/// This binary, as the seat unit can name it. A binary an upgrade replaced reads as its path
/// plus ` (deleted)`; the suffix is dropped to name the file now at that path.
fn this_binary() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let path = exe.to_str()?;
    let path = path.strip_suffix(" (deleted)").unwrap_or(path);
    unit_safe(path).then(|| PathBuf::from(path))
}

/// What the owner's Steam lists: its libraries that a seat is shown, that owner's uid, the idmap
/// they are mounted with, and the folder of every library, shown or not.
#[derive(Default)]
struct Listed {
    owner: u32,
    idmap: String,
    folders: Vec<Folder>,
    libraries: Vec<Library>,
}

/// The libraries of the owner's Steam at `steam_root`, each closed to the seat at its own path
/// before a mount lets the seat write in it. `None` when there is nothing to show: a Steam that is root's or the seat's,
/// or no list. Root's is never mapped: a seat would own every root file in the library.
fn steam_libraries(
    state: &Path,
    id: &SeatId,
    seat: &Passwd,
    steam_root: &Path,
    read_only: bool,
) -> Option<Listed> {
    let meta = std::fs::metadata(steam_root).ok()?;
    let owner = (meta.uid(), meta.gid());
    if owner.0 == 0 || owner.1 == 0 || owner.0 == seat.uid {
        let steam = steam_root.display();
        tracing::info!(%steam, "steam is root's or the seat's; no library shown");
        return None;
    }
    let list = library_list(steam_root);
    let list_path = list.display();
    let vdf = match safe_open::read(&list, MAX_TEXT_VDF_BYTES) {
        Ok(Some((bytes, _))) => match String::from_utf8(bytes) {
            Ok(vdf) => vdf,
            Err(_) => {
                tracing::warn!(list = %list_path, "owner's steam library list isn't text");
                return None;
            }
        },
        Ok(None) => {
            tracing::info!(list = %list_path, "owner's steam has no library list; no library shown");
            return None;
        }
        Err(error) => {
            tracing::warn!(list = %list_path, %error, "owner's steam library list unreadable");
            return None;
        }
    };
    let paths = listed(&vdf, steam_root);
    let mut folders = library_folder::folders(&paths, owner.0, fstype);
    library_folder::close(&mut folders, owner.0, &[seat.uid]);
    let found = find(&paths, owner.0, fstype);
    let orphans = orphans(&layout::seat_dir(state, id).join("private"), &found);
    if !orphans.is_empty() {
        tracing::info!(seat = %id, ?orphans, "private folders of libraries no longer listed");
    }
    let libraries = found
        .into_iter()
        .map(|mut library| {
            if read_only {
                library.spots = spots(&library.steamapps);
            }
            library
        })
        .filter_map(|mut library| match prepare(state, id, seat, owner, &mut library) {
            Ok(()) => Some(library),
            Err(error) => {
                let path = library.steamapps.display();
                tracing::warn!(library = %path, %error, "owner's library not shown to the seat");
                None
            }
        })
        .collect();
    Some(Listed {
        owner: owner.0,
        idmap: idmap(owner, seat),
        folders,
        libraries,
    })
}

/// The roots `owner` granted a plugin, as the box's library copy lists them, that seat `seat`
/// is shown, each with its stage in place; and the owner's home when one lies in it. The owner's
/// Steam is read at `steam_root`.
fn granted_roms(
    state: &Path,
    id: &SeatId,
    seat: &Passwd,
    owner: &Passwd,
    libraries: &[Library],
    steam_root: Option<&Path>,
) -> (Vec<Rom>, Option<PathBuf>) {
    let text = match safe_open::read(&layout::box_grants(state), trust_copy::MAX_TRUST_BYTES) {
        Ok(Some((bytes, _))) => String::from_utf8_lossy(&bytes).into_owned(),
        Ok(None) => return (Vec::new(), None),
        Err(error) => {
            tracing::warn!(%error, "owner's plugin grants unreadable; no root shown");
            return (Vec::new(), None);
        }
    };
    let off_limits = OffLimits::of(owner, state, libraries, steam_root);
    let reads = |root: &Path| owner_reads(owner, root);
    let idmap = idmap((owner.uid, owner.gid), seat);
    let roms: Vec<Rom> = roms(
        &granted(&text, &owner.home),
        &off_limits,
        reads,
        fstype,
        &idmap,
    )
    .into_iter()
    .filter(|rom| {
        let staged = make_stage(id, &rom.key).is_ok();
        if !staged {
            tracing::warn!(root = %rom.root.display(), "granted root's stage not made");
        }
        staged
    })
    .collect();
    let home =
        Some(off_limits.home).filter(|home| roms.iter().any(|rom| rom.root.starts_with(home)));
    (roms, home)
}

/// Every plugin's granted paths in `grants`, the text of `plugin-grants.json`, write grants too:
/// `{id: {grants: [{path}]}}`, or the older `{id: [path]}`. `~/` is the owner's `home`; a path
/// that isn't absolute is left out.
fn granted(grants: &str, home: &Path) -> Vec<PathBuf> {
    use serde_json::Value;
    let Ok(Value::Object(plugins)) = serde_json::from_str::<Value>(grants) else {
        tracing::warn!("owner's plugin grants aren't a JSON object; no root shown");
        return Vec::new();
    };
    let spelled = plugins.values().flat_map(|entry| match entry {
        Value::Array(paths) => paths.iter().filter_map(Value::as_str).collect(),
        Value::Object(access) => access
            .get("grants")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|grant| grant.get("path")?.as_str())
            .collect(),
        _ => Vec::new(),
    });
    spelled
        .map(|path| match path.strip_prefix("~/") {
            Some(rest) => home.join(rest),
            None => PathBuf::from(path),
        })
        .filter(|path| path.is_absolute())
        .collect()
}

/// What a folder shown to a seat must keep clear of: the owner's home and the supervisor's
/// state, both canonical, the libraries a seat sees already, and the owner's Steam folders.
struct OffLimits<'a> {
    home: PathBuf,
    state: PathBuf,
    libraries: &'a [Library],
    steam: SteamFolders,
}

impl<'a> OffLimits<'a> {
    /// The limits for `owner`, whose Steam the supervisor reads at `steam_root`.
    fn of(
        owner: &Passwd,
        state: &Path,
        libraries: &'a [Library],
        steam_root: Option<&Path>,
    ) -> Self {
        let home = std::fs::canonicalize(&owner.home).unwrap_or_else(|_| owner.home.clone());
        let state = std::fs::canonicalize(state).unwrap_or_else(|_| state.to_path_buf());
        let steam = SteamFolders::of(&home, steam_root);
        Self {
            home,
            state,
            libraries,
            steam,
        }
    }

    /// Every `steamapps` known of the owner's: each library's and each Steam folder's.
    fn steamapps(&self) -> impl Iterator<Item = PathBuf> + '_ {
        let steams = self.steam.steams.iter();
        (self.libraries.iter().map(|l| l.steamapps.clone()))
            .chain(steams.map(|steam| steam.join("steamapps")))
    }

    /// The Proton prefix Steam runs `shortcut` in, canonical: the one its launch options name,
    /// else the one Steam keeps for its appid, which may be a link to another prefix. `None`
    /// until Steam has made it, and for a folder that holds more than one prefix.
    fn run_prefix(&self, shortcut: Shortcut<'_>) -> Option<PathBuf> {
        let appid = shortcut.appid.to_string();
        let kept = || {
            (self.steamapps())
                .find_map(|s| std::fs::canonicalize(s.join("compatdata").join(&appid)).ok())
        };
        let prefix = match shortcut.pinned {
            Some(path) => std::fs::canonicalize(path).ok(),
            None => kept(),
        };
        // A folder with a Steam library in it holds other games' prefixes, with their saves.
        prefix.filter(|prefix| {
            prefix.join("pfx").is_dir()
                && !prefix.join("steamapps").exists()
                && !self.every_game_in(prefix)
        })
    }

    /// Whether `folder` is a whole `steamapps` or `compatdata`, which holds every game's prefix.
    fn every_game_in(&self, folder: &Path) -> bool {
        let is = |path: PathBuf| std::fs::canonicalize(path).is_ok_and(|path| path == folder);
        ["steamapps", "steamapps/compatdata"]
            .iter()
            .any(|whole| folder.ends_with(whole))
            || self.steamapps().any(|s| is(s.join("compatdata")) || is(s))
    }
}

/// The owner's Steam folders: each Steam in the owner's home and the one at the supervisor's
/// Steam root, and the `config` and `userdata` of each, which hold the owner's Steam sign-in.
/// Each path is resolved as far as it exists, so a Steam made later is kept off seats too.
#[derive(Default)]
struct SteamFolders {
    steams: Vec<PathBuf>,
    sign_in: Vec<PathBuf>,
}

impl SteamFolders {
    fn of(home: &Path, steam_root: Option<&Path>) -> Self {
        let roots = (steam_home::STEAM_ROOTS.iter().map(|root| home.join(root)))
            .chain(steam_root.map(Path::to_path_buf));
        let mut folders = Self::default();
        for root in roots {
            let sign_in = ["config", "userdata"].map(|folder| resolved(&root.join(folder)));
            folders.sign_in.extend(sign_in);
            folders.steams.push(resolved(&root));
        }
        for list in [&mut folders.steams, &mut folders.sign_in] {
            list.sort();
            list.dedup();
        }
        folders
    }

    /// Whether `root` is or holds a Steam folder, or holds or lies inside a sign-in folder.
    fn reached_from(&self, root: &Path) -> bool {
        let holds = |folder: &PathBuf| folder.starts_with(root);
        self.steams.iter().chain(&self.sign_in).any(holds)
            || self.sign_in.iter().any(|folder| root.starts_with(folder))
    }
}

/// `path` with its links resolved as far as it exists, and the rest as written.
fn resolved(path: &Path) -> PathBuf {
    path.ancestors()
        .find_map(|known| {
            let rest = path.strip_prefix(known).ok()?;
            Some(std::fs::canonicalize(known).ok()?.join(rest))
        })
        .unwrap_or_else(|| path.to_path_buf())
}

/// Why a seat can't be shown a folder ([`rom_root`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Refused {
    NotFound,
    NotAFolder,
    UnitUnsafe,
    HoldsHome,
    InLibrary,
    UserFolder,
    SteamSignIn,
    WindowsSteam,
    Unreadable,
}

impl Refused {
    /// The log's words for it.
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::NotFound => "not found",
            Self::NotAFolder => "not a folder",
            Self::UnitUnsafe => "its path has characters a unit file can't carry",
            Self::HoldsHome => "it holds the owner's home or the seats' own folders",
            Self::InLibrary => "it is in a Steam library or a Proton prefix",
            Self::UserFolder => "it is in a Proton prefix's users folder, beside the saves",
            Self::SteamSignIn => "it holds a Steam folder of the owner's, or is inside its sign-in",
            Self::WindowsSteam => "it is in, or holds, a Windows Steam someone signed in to",
            Self::Unreadable => "the owner can't read it",
        }
    }
}

/// A shortcut whose folder [`rom_root`] checks.
#[derive(Clone, Copy, Debug)]
pub(super) struct Shortcut<'a> {
    pub(super) appid: u32,
    /// The Proton prefix its launch options set in `STEAM_COMPAT_DATA_PATH`, as written there.
    pub(super) pinned: Option<&'a str>,
}

/// A folder a seat may be shown ([`rom_root`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Shown {
    /// The folder, canonical.
    pub folder: PathBuf,
    /// The Proton prefix that holds `folder`, canonical, when the seat is shown that whole prefix
    /// without the owner's profile ([`Overlay::prefix`]) in place of the folder.
    pub prefix: Option<PathBuf>,
    /// The Proton prefix Steam runs the shortcut in, canonical. The seat's Steam runs it in a
    /// view of that prefix without the owner's profile, so the seat has what the owner
    /// installed there. `None` leaves the seat's Steam to make a prefix of the seat's own.
    pub run_in: Option<PathBuf>,
}

impl Shown {
    fn folder(folder: PathBuf) -> Self {
        Self {
            folder,
            prefix: None,
            run_in: None,
        }
    }

    /// What the seat is shown: the prefix, else the folder.
    pub(super) fn root(&self) -> &Path {
        self.prefix.as_deref().unwrap_or(&self.folder)
    }
}

/// The root at `path` as a seat would see it, or why a seat can't. The owner's grants are
/// theirs to edit, so the supervisor shows only a folder the owner can read (`reads`) as
/// themselves, never one that holds their home or the seats' own folders, nor one that reaches
/// their Steam sign-in ([`SteamFolders`]). A granted root is none in a shown Steam library or a
/// Proton prefix either; for a `shortcut`, [`shortcut_root`] decides there.
fn rom_root(
    path: &Path,
    off_limits: &OffLimits<'_>,
    reads: &impl Fn(&Path) -> bool,
    shortcut: Option<Shortcut<'_>>,
) -> Result<Shown, Refused> {
    let root = std::fs::canonicalize(path).map_err(|_| Refused::NotFound)?;
    if !root.is_dir() {
        return Err(Refused::NotAFolder);
    }
    if !root.to_str().is_some_and(unit_safe) {
        return Err(Refused::UnitUnsafe);
    }
    let mut shown = match shortcut {
        Some(shortcut) => shortcut_root(root, off_limits, shortcut)?,
        None => {
            let in_library = |l: &Library| root.starts_with(&l.steamapps);
            if in_compatdata(&root)
                || prefix_dir(&root).is_some()
                || off_limits.libraries.iter().any(in_library)
            {
                return Err(Refused::InLibrary);
            }
            Shown::folder(root)
        }
    };
    let refused = |seen: &Path| {
        if off_limits.home.starts_with(seen)
            || off_limits.state.starts_with(seen)
            || seen.starts_with(&off_limits.state)
        {
            Some(Refused::HoldsHome)
        } else if off_limits.steam.reached_from(seen) {
            Some(Refused::SteamSignIn)
        } else if !reads(seen) {
            Some(Refused::Unreadable)
        } else {
            None
        }
    };
    if let Some(refused) = refused(shown.root()) {
        return Err(refused);
    }
    if !reads(&shown.folder) {
        return Err(Refused::Unreadable);
    }
    let fits = |prefix: &PathBuf| prefix.to_str().is_some_and(unit_safe);
    shown.run_in = (shown.run_in.take()).filter(|prefix| fits(prefix) && refused(prefix).is_none());
    Ok(shown)
}

/// What a seat is shown of `shortcut`, which starts in `folder`, and the prefix it runs in.
///
/// - The seat runs the game in a view of the prefix the owner's Steam runs it in
///   ([`Shown::run_in`]), wherever the game's folder lies. A prefix with a Windows Steam sign-in
///   is never shown, so its games run in a prefix of the seat's own.
/// - The seat is shown the folder. A folder in the prefix the game runs in is part of that view.
/// - A folder that holds more than one game ([`Place::Wide`]) is shown as its whole prefix
///   without the owner's profile, since the folder alone would show the profile.
///
/// Refused is what would hand over saves or sign-ins: a folder beside the saves, one that holds
/// every game's prefix, and one in a signed-in Windows Steam.
fn shortcut_root(
    folder: PathBuf,
    off_limits: &OffLimits<'_>,
    shortcut: Shortcut<'_>,
) -> Result<Shown, Refused> {
    if off_limits.every_game_in(&folder) {
        return Err(Refused::InLibrary);
    }
    let signed_in = |prefix: &Path| holds_steam_sign_in(&prefix.join("pfx/drive_c"));
    let masked = |prefix: &PathBuf| maskable(prefix) && !signed_in(prefix);
    let run_in = off_limits.run_prefix(shortcut);
    let holds = |prefix: &PathBuf| folder.starts_with(prefix);
    let Some(prefix) = (run_in.clone().filter(holds)).or_else(|| prefix_dir(&folder)) else {
        let run_in = run_in.filter(masked);
        return Ok(Shown {
            run_in,
            ..Shown::folder(folder)
        });
    };
    // A prefix named for the appid, at a place Steam's folders don't list.
    let run_in = run_in.or_else(|| {
        let own = prefix.ends_with(shortcut.appid.to_string()) && shortcut.pinned.is_none();
        own.then(|| prefix.clone())
    });
    let run_in = run_in.filter(masked);
    let whole = match Place::of(&folder, &prefix) {
        Place::Profile => return Err(Refused::UserFolder),
        Place::Wide => true,
        Place::ProfileGame | Place::Game => false,
    };
    if whole && masked(&prefix) {
        return Ok(Shown {
            folder,
            prefix: Some(prefix),
            run_in,
        });
    }
    if whole && signed_in(&prefix)
        || in_steam_sign_in(&folder, &prefix)
        || holds_steam_sign_in(&folder)
    {
        return Err(Refused::WindowsSteam);
    }
    if whole {
        return Err(Refused::InLibrary);
    }
    Ok(Shown {
        run_in,
        ..Shown::folder(folder)
    })
}

/// The folder at `path` as a seat may be shown it, or why not. The limits are those of a
/// granted root ([`rom_root`]): clear of `owner`'s home and Steam folders, with the Steam at
/// `steam_root`, the seats' `state` and `libraries`. A shortcut's folder gives its `shortcut`.
pub(super) fn shareable(
    path: &Path,
    state: &Path,
    owner: &Passwd,
    libraries: &[Library],
    steam_root: &Path,
    shortcut: Option<Shortcut<'_>>,
) -> Result<Shown, Refused> {
    let off_limits = OffLimits::of(owner, state, libraries, Some(steam_root));
    rom_root(
        path,
        &off_limits,
        &|root: &Path| owner_reads(owner, root),
        shortcut,
    )
}

/// Where in a Proton prefix a shortcut's folder lies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    /// It holds more than one game: the prefix, its `drive_c`, `Program Files` or `ProgramData`.
    Wide,
    /// In `users`, which holds the owner's saves and sign-ins, and not a game's own folder.
    Profile,
    /// A game's own folder in `users`: in a folder there such as `Downloads`, or in
    /// `AppData/Local/Programs`, where Windows installs a program for one user. The rest of
    /// `AppData` is where programs keep their sign-ins.
    ProfileGame,
    Game,
}

impl Place {
    fn of(folder: &Path, prefix: &Path) -> Self {
        let below: Vec<String> = (folder.strip_prefix(prefix).unwrap_or(folder).iter())
            .map(|part| part.to_string_lossy().to_lowercase())
            .collect();
        let below: Vec<&str> = below.iter().map(String::as_str).collect();
        // A prefix whose `pfx` is a link to itself has its `drive_c` beside it.
        let below = below.strip_prefix(&["pfx"]).unwrap_or(&below);
        match below {
            [] | ["drive_c"] => Self::Wide,
            ["drive_c", "program files" | "program files (x86)" | "programdata"] => Self::Wide,
            ["drive_c", "users", user @ ..] => match user {
                [_, "appdata", "local", "programs", _, ..] => Self::ProfileGame,
                [_, "appdata" | "application data" | "local settings", ..] => Self::Profile,
                [_, "documents" | "my documents", "my games"] => Self::Profile,
                [_, _, _, ..] => Self::ProfileGame,
                _ => Self::Profile,
            },
            _ => Self::Game,
        }
    }
}

/// Whether `folder` lies in the `users` folder of `prefix`, which a seat shown that whole prefix
/// doesn't see.
pub(super) fn in_profile(folder: &Path, prefix: &Path) -> bool {
    let place = Place::of(folder, prefix);
    matches!(place, Place::Profile | Place::ProfileGame)
}

/// Whether [`make_mask`] hides the owner's profile in `prefix`: a link on the way to `users` would
/// leave it in view under its other name.
fn maskable(prefix: &Path) -> bool {
    ["pfx", "pfx/drive_c", "pfx/drive_c/users"]
        .iter()
        .all(|part| !prefix.join(part).is_symlink())
}

/// Whether `dir` is a Windows Steam someone signed in to: a `Steam` folder with
/// `config/loginusers.vdf`, `config/config.vdf`, `userdata` or an `ssfn` file. The `Steam` folder
/// Proton keeps in every prefix holds none of these.
fn steam_sign_in(dir: &Path) -> bool {
    let marks = ["config/loginusers.vdf", "config/config.vdf", "userdata"];
    let ssfn = || {
        let mut entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
        entries.any(|e| e.file_name().to_string_lossy().starts_with("ssfn"))
    };
    dir.file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("steam"))
        && (marks.iter().any(|mark| dir.join(mark).exists()) || ssfn())
}

/// Whether a folder in `root` is a [`steam_sign_in`]. It looks two folders deep, as far as
/// `Program Files (x86)` or a launcher's folder puts one.
fn holds_steam_sign_in(root: &Path) -> bool {
    let folders = |dir: &Path| -> Vec<PathBuf> {
        let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
        let folders = entries.filter(|e| e.file_type().is_ok_and(|t| t.is_dir()));
        folders.map(|e| e.path()).collect()
    };
    folders(root)
        .iter()
        .any(|dir| steam_sign_in(dir) || folders(dir).iter().any(|inner| steam_sign_in(inner)))
}

/// Whether `folder` is or lies in a [`steam_sign_in`] of `prefix`, and isn't a game's folder in
/// that Steam's `steamapps`.
fn in_steam_sign_in(folder: &Path, prefix: &Path) -> bool {
    let game_of = |steam: &Path| {
        let below: Vec<_> = folder
            .strip_prefix(steam)
            .unwrap_or(folder)
            .iter()
            .collect();
        below.len() > 2 && below[0].eq_ignore_ascii_case("steamapps")
    };
    (folder.ancestors().take_while(|dir| dir.starts_with(prefix)))
        .any(|dir| steam_sign_in(dir) && !game_of(dir))
}

/// The Proton prefix `folder` lies in. Steam keeps a prefix at `compatdata/<appid>`, with its
/// files in `pfx`: one is known by that place, by its `pfx` there when the name is no appid, and
/// by the shape `<appid>/pfx` where `compatdata` is a link.
fn prefix_dir(folder: &Path) -> Option<PathBuf> {
    let parts: Vec<_> = folder.iter().collect();
    let appid = |part: &std::ffi::OsStr| {
        (part.to_str()).is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
    };
    let up_to = |at: usize| parts[..=at].iter().collect::<PathBuf>();
    if let Some(at) = (parts.windows(2)).position(|w| appid(w[0]) && w[1] == "pfx") {
        return Some(up_to(at));
    }
    let at = (parts.windows(2)).position(|w| w[0] == "steamapps" && w[1] == "compatdata")? + 2;
    let name = parts.get(at)?;
    (appid(name) || up_to(at).join("pfx").exists()).then(|| up_to(at))
}

/// Whether `root` is or lies below a `steamapps/compatdata`, where Steam keeps its Proton
/// prefixes.
fn in_compatdata(root: &Path) -> bool {
    let parts: Vec<_> = root.iter().collect();
    (parts.windows(2)).any(|w| w[0] == "steamapps" && w[1] == "compatdata")
}

/// The roots at `paths` a seat can see, each once and none inside another, idmapped by `idmap`
/// where `fstype` takes one.
fn roms(
    paths: &[PathBuf],
    off_limits: &OffLimits<'_>,
    reads: impl Fn(&Path) -> bool,
    fstype: impl Fn(&Path) -> Option<String>,
    idmap: &str,
) -> Vec<Rom> {
    let mut roots: Vec<PathBuf> = paths
        .iter()
        .filter_map(|path| match rom_root(path, off_limits, &reads, None) {
            Ok(shown) => Some(shown.folder),
            Err(reason) => {
                let reason = reason.as_str();
                tracing::info!(root = %path.display(), reason, "granted root not shown to seats");
                None
            }
        })
        .collect();
    // Sorted, a folder comes before what is inside it.
    roots.sort();
    let mut kept: Vec<PathBuf> = Vec::new();
    for root in roots {
        if !kept.iter().any(|outer| root.starts_with(outer)) {
            kept.push(root);
        }
    }
    kept.into_iter()
        .map(|root| Rom {
            key: key(&root),
            idmap: fstype(&root)
                .filter(|t| IDMAP_FS.contains(&t.as_str()))
                .map(|_| idmap.to_owned()),
            root,
        })
        .collect()
}

/// Whether `owner` may list and enter `root` as themselves, with their own groups.
fn owner_reads(owner: &Passwd, root: &Path) -> bool {
    let (uid, gid) = (owner.uid.to_string(), owner.gid.to_string());
    let Some(root) = root.to_str() else {
        return false;
    };
    let args = [
        "--reuid",
        &uid,
        "--regid",
        &gid,
        "--init-groups",
        "test",
        "-r",
        root,
        "-a",
        "-x",
        root,
    ];
    run("rom_root", "setpriv", &args).is_ok()
}

/// The keys under `private` that none of `libraries` carries: prefixes and caches of a library
/// the owner's Steam no longer lists, or whose drive is away. They are kept, never deleted.
fn orphans(private: &Path, libraries: &[Library]) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(private)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|key| libraries.iter().all(|library| &library.key != key))
        .collect();
    out.sort();
    out
}

/// The stages of `shares` that aren't mounts once seat `id`'s unit has started: its
/// `ExecStartPre=-` lines go on past a folder refused or not mounted, and the seat then shows an
/// empty folder. A stage is on `/run`'s tmpfs and what it mounts is not, so a mounted stage's
/// device differs from its parent's.
pub(super) fn unmounted(id: &SeatId, shares: &Shares) -> Vec<PathBuf> {
    let libraries = shares.libraries.iter().flat_map(|library| {
        let anchor = library
            .anchor
            .as_ref()
            .map(|_| anchor_stage(id, &library.key));
        std::iter::once(stage_dir(id, &library.key)).chain(anchor)
    });
    let dev = |path: &Path| std::fs::metadata(path).map(|meta| meta.dev()).ok();
    let parent = dev(&Path::new(STAGE_ROOT).join(id.as_str()));
    libraries
        .chain(views(shares).map(|folder| stage_dir(id, &folder.stage_key())))
        .chain(shares.roms.iter().map(|rom| stage_dir(id, &rom.key)))
        .chain(shares.overlays.iter().map(|o| stage_dir(id, &o.key)))
        .filter(|stage| dev(stage) == parent)
        .collect()
}

/// The library folders of `shares` that a seat sees through a view.
fn views(shares: &Shares) -> impl Iterator<Item = &Folder> {
    shares.folders.iter().filter(|folder| folder.view)
}

/// Removes `id`'s stage folders, the mount points its unit mounted the libraries at. `rmdir`
/// only: a mount still up fails with `EBUSY` and stays, so no library is emptied through one.
pub(super) fn remove_stage(id: &SeatId) {
    remove_empty_dirs(&Path::new(STAGE_ROOT).join(id.as_str()));
}

/// `root` and the folders directly in it, each only if empty.
fn remove_empty_dirs(root: &Path) {
    for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let _ = std::fs::remove_dir(entry.path());
    }
    let _ = std::fs::remove_dir(root);
}

/// Makes, before the unit starts, every directory that a library's binds name, and the seat's
/// copy of each of the library's [`Spot`]s. A missing directory fails the unit with
/// `226/NAMESPACE`. None can be made inside the idmapped mount, where root has no id. Also sets
/// the library's [`make_anchor`] folder.
fn prepare(
    state: &Path,
    id: &SeatId,
    seat: &Passwd,
    owner: (u32, u32),
    library: &mut Library,
) -> Result<(), BackendError> {
    let io = |what: &str, e: std::io::Error| err("library_dirs", format!("{what}: {e}"));
    let missing: Vec<String> = PRIVATE
        .iter()
        .map(|name| library.steamapps.join(name))
        .filter(|path| !path.exists())
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    if !missing.is_empty() {
        // As the owner: root walking the owner's tree would follow what the owner links.
        let (uid, gid) = (owner.0.to_string(), owner.1.to_string());
        let mut args = vec![
            "--reuid",
            &uid,
            "--regid",
            &gid,
            "--clear-groups",
            "mkdir",
            "--",
        ];
        args.extend(missing.iter().map(String::as_str));
        run("library_dirs", "setpriv", &args)?;
    }
    make_dir(&libraries_dir(state, id), 0o711).map_err(|e| io("create the libraries", e))?;
    let root = root_dir(state, id, &library.key);
    let mount_point = root.join("steamapps");
    std::fs::create_dir_all(&root).map_err(|e| io("create the library", e))?;
    // The mount point is made while the folder is root's alone; the sticky bit then keeps the
    // seat, which writes beside it, from swapping it for a link.
    match std::fs::symlink_metadata(&mount_point) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => {
            return Err(err(
                "library_dirs",
                "the library's mount point isn't a folder",
            ))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| io("close the library", e))?;
            std::fs::create_dir(&mount_point).map_err(|e| io("create the mount point", e))?;
        }
        Err(e) => return Err(io("read the mount point", e)),
    }
    std::os::unix::fs::chown(&root, Some(0), Some(seat.gid))
        .map_err(|e| io("own the library", e))?;
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o1770))
        .map_err(|e| io("open the library to the seat", e))?;
    let private = private_dir(state, id, &library.key);
    make_dir(&layout::seat_dir(state, id).join("private"), 0o711)
        .and_then(|()| make_dir(&private, 0o711))
        .map_err(|e| io("create the private folders", e))?;
    for name in PRIVATE {
        let dir = private.join(name);
        make_dir(&dir, 0o700).map_err(|e| io("create a private folder", e))?;
        std::os::unix::fs::chown(&dir, Some(seat.uid), Some(seat.gid))
            .map_err(|e| io("own a private folder", e))?;
    }
    make_spots(&private, &library.spots, seat).map_err(|e| io("create a private copy", e))?;
    make_stage(id, &library.key).map_err(|e| io("create the stage", e))?;
    library.anchor = make_anchor(id, owner, &library.steamapps)
        .filter(|_| std::fs::create_dir_all(anchor_stage(id, &library.key)).is_ok());
    Ok(())
}

/// `<library>/.punktfunk-seats/<seat id>` with its `steamapps` mount point, made as the owner:
/// the seat's folder for the library, on the library's own drive, where Steam reads the free
/// space an install needs. The folder that holds it is `0700` ([`library_folder`]). `None` where
/// the owner can't write beside `steamapps`, or where that folder isn't the owner's or is a link;
/// the seat's folder then stays under `seats/<id>`, and Steam reads the seat's free space.
fn make_anchor(id: &SeatId, owner: (u32, u32), steamapps: &Path) -> Option<PathBuf> {
    let library = steamapps.parent()?;
    let seats = library.join(steam::SEAT_ROOTS);
    let anchor = seats.join(id.as_str());
    let mount_point = anchor.join("steamapps");
    let (uid, gid) = (owner.0.to_string(), owner.1.to_string());
    let make = |path: &Path| -> Result<(), String> {
        let path = path.to_str().ok_or("its path is not UTF-8")?;
        let owner = ["--reuid", &uid, "--regid", &gid, "--clear-groups"];
        let args = [&owner[..], &["mkdir", "-p", "--", path]].concat();
        run("library_dirs", "setpriv", &args)
            .map(drop)
            .map_err(|e| e.to_string())
    };
    let made = make(&seats)
        .and_then(
            |()| match library_folder::close_seat_roots(library, owner.0) {
                Ok(true) => Ok(()),
                Ok(false) => Err("the seats' folder isn't the owner's".to_owned()),
                Err(e) => Err(format!("close the seats' folder: {e}")),
            },
        )
        .and_then(|()| make(&mount_point));
    if let Err(error) = made {
        let library = steamapps.display();
        tracing::info!(%library, %error, "seat's library folder kept off the library's drive");
        return None;
    }
    let owned = |path: &Path| {
        std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && m.uid() == owner.0)
    };
    (owned(&anchor) && owned(&mount_point)).then_some(anchor)
}

/// The owner of the Steam at `steam_root`, and the libraries it lists. `None` when the list can't
/// be read or the Steam is root's.
pub(super) fn listed_in(steam_root: &Path) -> Option<((u32, u32), Vec<String>)> {
    let meta = std::fs::metadata(steam_root).ok()?;
    let (bytes, _) = safe_open::read(&library_list(steam_root), MAX_TEXT_VDF_BYTES).ok()??;
    let paths = listed(&String::from_utf8_lossy(&bytes), steam_root);
    (meta.uid() != 0).then_some(((meta.uid(), meta.gid()), paths))
}

/// Removes seat `id`'s folders from the drives of the libraries the owner's Steam at
/// `steam_root` lists, as the owner. One of a library unlisted since, or on a drive that is away,
/// keeps its few bytes.
pub(super) fn forget(id: &SeatId, steam_root: &Path) {
    let Some((owner, paths)) = listed_in(steam_root) else {
        return;
    };
    let (uid, gid) = (owner.0.to_string(), owner.1.to_string());
    for path in paths {
        // Beside the `steamapps` the anchor was made for, linked or not.
        let Some(drive) = steamapps_of(&path, owner.0)
            .ok()
            .and_then(|s| s.parent().map(Path::to_path_buf))
        else {
            continue;
        };
        let seats = drive.join(steam::SEAT_ROOTS);
        let anchor = seats.join(id.as_str());
        let (Some(seats), Some(anchor)) = (seats.to_str(), anchor.to_str()) else {
            continue;
        };
        if std::fs::symlink_metadata(anchor).is_err() {
            continue;
        }
        let owner = ["--reuid", &uid, "--regid", &gid, "--clear-groups"];
        let _ = run(
            "library_dirs",
            "setpriv",
            &[&owner[..], &["rm", "-rf", "--", anchor]].concat(),
        );
        let _ = run(
            "library_dirs",
            "setpriv",
            &[&owner[..], &["rmdir", "--", seats]].concat(),
        );
    }
}

/// `key`'s stage for seat `id`, under the root-only [`STAGE_ROOT`].
pub(super) fn make_stage(id: &SeatId, key: &str) -> std::io::Result<()> {
    make_dir(Path::new(STAGE_ROOT), 0o700)?;
    std::fs::create_dir_all(stage_dir(id, key))
}

/// The seat's own copy of each spot under `private`, empty and the seat user's; a copy already
/// there is kept. Root makes the folders on the way, each through the one above it: a link there
/// is replaced, never followed, and a FIFO in a file's place answers at once.
fn make_spots(private: &Path, spots: &[Spot], seat: &Passwd) -> std::io::Result<()> {
    use rustix::fs::{fchmod, Mode, OFlags};
    for spot in spots {
        let names: Vec<&str> = spot
            .path
            .to_str()
            .into_iter()
            .flat_map(|p| p.split('/'))
            .collect();
        let Some((last, parents)) = names.split_last() else {
            continue;
        };
        let mut at = safe_open::dir(private)?;
        for name in parents {
            at = layout::dir_in(&at, name, true)?;
            fchmod(&at, Mode::from_raw_mode(0o755))?;
        }
        let copy = if spot.dir {
            let dir = layout::dir_in(&at, last, true)?;
            fchmod(&dir, Mode::from_raw_mode(0o700))?;
            dir
        } else {
            let flags = OFlags::WRONLY
                | OFlags::CREATE
                | OFlags::NOFOLLOW
                | OFlags::NONBLOCK
                | OFlags::CLOEXEC;
            rustix::fs::openat(&at, *last, flags, Mode::from_raw_mode(0o644))?
        };
        std::os::unix::fs::fchown(&copy, Some(seat.uid), Some(seat.gid))?;
    }
    Ok(())
}

/// The drop-in lines that show `shares` to seat `id`. For each library:
///
/// 1. Stage the library before the unit starts, read-only if the box says so, and unmount it
///    after the unit stops. Do the same for the seat's folder on the library's drive. Both must
///    still belong to the owner of that Steam where they are mounted.
/// 2. Bind the seat's folder, the one on that drive or else [`root_dir`], at the library's
///    [`VIEW`] path.
/// 3. Bind the stage at the view's `steamapps`. Over that,
///    bind the seat's private folders ([`STAGING`] only while read-only) and the seat's copies
///    of the library's spots. Keep the owner's library list there read-only.
///
/// Then each library's own path is hidden, one a seat isn't shown too ([`folder_lines`]).
///
/// A folder that isn't mounted leaves the seat an empty library, not a failed start. After the
/// libraries come each granted root ([`rom_lines`]) and each overlay ([`overlay_lines`]).
pub(super) fn unit_lines(state: &Path, id: &SeatId, shares: &Shares) -> String {
    let host = format!("{} -t 1 -m --", shares.nsenter.display());
    let ro = if shares.read_only { "ro," } else { "" };
    let owner_check = format!("owner={}", shares.steam_owner);
    let mut out = String::new();
    for library in &shares.libraries {
        let stage = stage_dir(id, &library.key);
        let view = view_dir(&library.key);
        let target = view.join("steamapps");
        let private = private_dir(state, id, &library.key);
        let folder = match &library.anchor {
            Some(anchor) => {
                let anchor_stage = anchor_stage(id, &library.key);
                let options = format!("nosuid,nodev,X-mount.idmap={}", shares.idmap);
                out.push_str(&stage_lines(
                    shares,
                    &host,
                    &owner_check,
                    &options,
                    anchor,
                    &anchor_stage,
                    None,
                ));
                anchor_stage
            }
            None => root_dir(state, id, &library.key),
        };
        out.push_str(&format!(
            "BindPaths={}:{}\n",
            folder.display(),
            view.display()
        ));
        let options = format!("{ro}nosuid,nodev,X-mount.idmap={}", shares.idmap);
        let steamapps = &library.steamapps;
        out.push_str(&stage_lines(
            shares,
            &host,
            &owner_check,
            &options,
            steamapps,
            &stage,
            None,
        ));
        let stage = stage.display();
        out.push_str(&format!("BindPaths={stage}:{}\n", target.display()));
        let private_names = PRIVATE
            .iter()
            .filter(|name| shares.read_only || !STAGING.contains(name));
        for name in private_names {
            out.push_str(&format!(
                "BindPaths={}:{}\n",
                private.join(name).display(),
                target.join(name).display()
            ));
        }
        // Each side quoted on its own: a spot's path may hold a space.
        for spot in &library.spots {
            out.push_str(&format!(
                "BindPaths=\"{}\":\"{}\"\n",
                private.join(&spot.path).display(),
                target.join(&spot.path).display()
            ));
        }
        let list = target.join(LIST);
        out.push_str(&format!(
            "BindReadOnlyPaths=-{stage}/{LIST}:{}\n",
            list.display()
        ));
    }
    out.push_str(&folder_lines(id, shares, &host));
    out.push_str(&rom_lines(id, shares, &host));
    out.push_str(&overlay_lines(state, id, shares, &host));
    out
}

/// Each library's own path hidden, and what lies beside `steamapps` in its folder staged and
/// bound where the seat needs that view. systemd mounts the view first, as the outer path.
fn folder_lines(id: &SeatId, shares: &Shares, host: &str) -> String {
    let mut out = String::new();
    for folder in &shares.folders {
        let steamapps = folder.steamapps.display();
        if folder.view {
            let stage = stage_dir(id, &folder.stage_key());
            let stage = stage.display();
            out.push_str(&format!(
                "ExecStartPre=-+{host} \"{}\" {} owner={} \"{steamapps}\" {stage}\n\
                 ExecStopPost=-+{host} {} -l {stage}\n\
                 BindPaths={stage}:\"{}\"\n",
                shares.seats.display(),
                super::mount_share::BESIDE,
                shares.steam_owner,
                shares.umount.display(),
                folder.path.display()
            ));
        }
        out.push_str(&format!("InaccessiblePaths=\"-{steamapps}\"\n"));
    }
    out
}

/// Each overlay staged for its owner, the seat's writes kept under [`overlay_dir`], and bound
/// at its view.
fn overlay_lines(state: &Path, id: &SeatId, shares: &Shares, host: &str) -> String {
    let mut out = String::new();
    for overlay in &shares.overlays {
        let stage = stage_dir(id, &overlay.key);
        let options = format!("ro,nosuid,nodev,X-mount.idmap={}", overlay.idmap);
        out.push_str(&stage_lines(
            shares,
            host,
            &format!("owner={}", overlay.owner),
            &options,
            &overlay.root,
            &stage,
            Some(&overlay_dir(state, id, &overlay.key)),
        ));
        out.push_str(&format!(
            "BindPaths={}:{}\n",
            stage.display(),
            overlay.view.display()
        ));
    }
    out
}

/// Each granted root read-only at its own path, through a stage as a library's: idmapped where
/// its filesystem takes it, and only while the owner can still walk to it and read it. An empty
/// folder covers the owner's home first when a root lies in it; systemd mounts a parent before
/// what lies inside it, as under `/run/media`.
fn rom_lines(id: &SeatId, shares: &Shares, host: &str) -> String {
    let mut out = String::new();
    if let Some(home) = &shares.home {
        out.push_str(&format!("TemporaryFileSystem=\"{}:ro\"\n", home.display()));
    }
    let reader_check = format!("reader={}", shares.reader.as_deref().unwrap_or_default());
    for rom in &shares.roms {
        let stage = stage_dir(id, &rom.key);
        let options = match &rom.idmap {
            Some(idmap) => format!("ro,nosuid,nodev,X-mount.idmap={idmap}"),
            None => "ro,nosuid,nodev".to_owned(),
        };
        out.push_str(&stage_lines(
            shares,
            host,
            &reader_check,
            &options,
            &rom.root,
            &stage,
            None,
        ));
        out.push_str(&format!(
            "BindReadOnlyPaths={}:\"{}\"\n",
            stage.display(),
            rom.root.display()
        ));
    }
    out
}

/// The lines that mount `source` at `stage` before each start, judged by `check` where it is
/// mounted ([`super::mount_share`]), below an overlay into `upper` when given, and unmount it after.
fn stage_lines(
    shares: &Shares,
    host: &str,
    check: &str,
    options: &str,
    source: &Path,
    stage: &Path,
    upper: Option<&Path>,
) -> String {
    let stage = stage.display();
    let umount = shares.umount.display();
    let (upper, lower) = match upper {
        Some(upper) => (
            format!(" {}", upper.display()),
            format!(
                "ExecStopPost=-+{host} {umount} -l {stage}.lower\n\
                 ExecStopPost=-+{host} \"{}\" {} {}\n",
                shares.seats.display(),
                super::mount_share::DROP_COPY,
                upper.display(),
            ),
        ),
        None => Default::default(),
    };
    format!(
        "ExecStartPre=-+{host} \"{}\" {} {check} {} \"{options}\" \"{}\" {stage}{upper}\n\
         ExecStopPost=-+{host} {umount} -l {stage}\n{lower}",
        shares.seats.display(),
        super::mount_share::VERB,
        shares.mount.display(),
        source.display(),
    )
}

/// Lists `shares`' libraries and the shared games folder at their [`VIEW`] paths in the seat's
/// Steam. Drops any other folder under `/run/media`, which a seat never sees, and the host paths
/// of ours, under `seats/<id>/libraries` and the games folder's, which Steam's client container
/// can't open. Steam's own entries stay as written, and a folder missing from the list goes last:
/// Steam reads entry `0` as its own install and drops a folder listed there. Each of
/// [`steam_home::SEAT_STEAMS`] the seat has gets the list. Never fails the start: an unlisted
/// library is one the seat's Steam doesn't offer.
///
/// The games folder and the library in the owner's Steam folder, at `steam_root`, get a label:
/// Steam would name both after the drive they share with the seat's home.
pub(super) fn register(
    state: &Path,
    id: &SeatId,
    seat: &Passwd,
    shares: Option<&Shares>,
    steam_root: Option<&Path>,
) {
    let ours = libraries_dir(state, id);
    let games = layout::games_dir(state);
    let libraries = shares.map_or(&[][..], |s| s.libraries.as_slice());
    let home_library = steam_root
        .and_then(|root| std::fs::canonicalize(root.join("steamapps")).ok())
        .map(|steamapps| key(&steamapps));
    let folder = |path: PathBuf, label: Option<String>| steam::Folder {
        path: path.to_string_lossy().into_owned(),
        label,
    };
    let mut wanted = Vec::new();
    if shares.is_none_or(|s| s.games) {
        drop_empty_label(&games, None);
        let label = pf_l10n::tools::seats_shared_games();
        wanted.push(folder(games_view(), Some(label.to_string())));
    }
    for library in libraries {
        let main = home_library.as_ref() == Some(&library.key);
        if main {
            match &library.anchor {
                Some(anchor) => drop_empty_label(anchor, steam_root),
                None => drop_empty_label(&root_dir(state, id, &library.key), None),
            }
        }
        let label = main.then(|| pf_l10n::tools::seats_host_library().to_string());
        wanted.push(folder(view_dir(&library.key), label));
    }
    let managed = |path: &str| {
        let path = Path::new(path);
        path.starts_with(&ours) || path == games || path.starts_with("/run/media")
    };
    // Steam writes both copies and reads the one under `config`.
    for (root, dir) in steam_home::SEAT_STEAMS
        .iter()
        .flat_map(|root| [(root, "steamapps"), (root, "config")])
    {
        let merge = |vdf: &str| steam::merge_library_folders(vdf, managed, &wanted);
        if let Err(error) = merge_list(&seat.home, root, dir, seat, merge) {
            tracing::warn!(%error, root, dir, "seat's steam library list not updated");
        }
    }
}

/// Removes the [`ROOT_FILE`] of the library at `root` while its label is empty, so Steam takes
/// the label from its list and writes the file again with it. A label stays: it may be the
/// player's. `owned_by` is a folder of the user who owns `root`, and the file then goes as that
/// user, who can link `root` elsewhere; without one, only root can change `root`'s path.
fn drop_empty_label(root: &Path, owned_by: Option<&Path>) {
    let file = root.join(ROOT_FILE);
    let empty = match safe_open::read(&file, MAX_TEXT_VDF_BYTES) {
        Ok(Some((bytes, _))) => steam::library_unlabelled(&String::from_utf8_lossy(&bytes)),
        Ok(None) => false,
        Err(error) => {
            tracing::info!(file = %file.display(), %error, "seat library's label unreadable");
            false
        }
    };
    if !empty {
        return;
    }
    let removed = match owned_by.map(std::fs::metadata) {
        None => std::fs::remove_file(&file).map_err(|error| error.to_string()),
        Some(Err(error)) => Err(error.to_string()),
        Some(Ok(meta)) if meta.uid() == 0 => Err("the library is root's".to_owned()),
        Some(Ok(meta)) => {
            let (uid, gid) = (meta.uid().to_string(), meta.gid().to_string());
            let path = file.to_string_lossy();
            let owner = ["--reuid", &uid, "--regid", &gid, "--clear-groups"];
            let args = [&owner[..], &["rm", "-f", "--", &path]].concat();
            run("library_dirs", "setpriv", &args)
                .map(drop)
                .map_err(|error| error.to_string())
        }
    };
    if let Err(error) = removed {
        tracing::info!(file = %file.display(), %error, "seat library keeps its drive's name");
    }
}

/// Rewrites `<root>/<dir>/libraryfolders.vdf` under `home` through `merge`, `root` a Steam
/// folder such as `.local/share/Steam`. Root writes in a tree the seat user owns, so it goes
/// through [`safe_open`]: no link on the way is followed, a FIFO there doesn't block, and the new
/// file is the seat's. An absent file stays absent: Steam writes its own on first run.
pub(super) fn merge_list(
    home: &Path,
    root: &str,
    dir: &str,
    seat: &Passwd,
    merge: impl Fn(&str) -> Option<String>,
) -> std::io::Result<()> {
    let path: Vec<&str> = root.split('/').chain([dir]).collect();
    let Some(at) = safe_open::walk(safe_open::dir(home)?, &path)? else {
        return Ok(());
    };
    match safe_open::read_at(&at, LIST, MAX_TEXT_VDF_BYTES)? {
        Some((bytes, meta)) => rewrite(&at, &bytes, &meta, seat, merge),
        None => Ok(()),
    }
}

fn rewrite(
    dir: &OwnedFd,
    bytes: &[u8],
    meta: &std::fs::Metadata,
    seat: &Passwd,
    merge: impl Fn(&str) -> Option<String>,
) -> std::io::Result<()> {
    use rustix::fs::{AtFlags, Mode, OFlags};
    let invalid =
        |what: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, what.to_owned());
    let text = std::str::from_utf8(bytes).map_err(|_| invalid("not text"))?;
    let merged = merge(text).ok_or_else(|| invalid("not a steam library list"))?;
    if merged == text {
        return Ok(());
    }
    let _ = rustix::fs::unlinkat(dir, LIST_TEMP, AtFlags::empty());
    let create =
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let temp = rustix::fs::openat(dir, LIST_TEMP, create, Mode::RUSR | Mode::WUSR)?;
    let mut temp = std::fs::File::from(temp);
    temp.write_all(merged.as_bytes())?;
    temp.set_permissions(std::fs::Permissions::from_mode(meta.mode() & 0o777))?;
    std::os::unix::fs::fchown(&temp, Some(seat.uid), Some(seat.gid))?;
    drop(temp);
    rustix::fs::renameat(dir, LIST_TEMP, dir, LIST)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id() -> SeatId {
        SeatId::parse("0123456789abcdef0123456789abcdef").unwrap()
    }

    /// A Flatpak's own entry is its install, and its folders under the home lie in its own folder
    /// when the home doesn't hold them. A native Steam's list is read as written.
    #[test]
    fn a_flatpak_steam_s_list_is_read_as_the_host_sees_it() {
        let temp = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(temp.path()).unwrap();
        let app = home.join(FLATPAK_HOME);
        let root = app.join("data/Steam");
        for dir in [&root, &app.join("Games/Lib"), &home.join("Shared")] {
            std::fs::create_dir_all(dir.join("steamapps")).unwrap();
        }
        let h = home.display();
        let vdf = steam::library_folders_vdf(&[
            format!("{h}/.local/share/Steam"),
            format!("{h}/Games/Lib"),
            format!("{h}/Shared"),
            "/mnt/games".to_owned(),
        ]);
        let shown = |path: PathBuf| path.to_string_lossy().into_owned();
        assert_eq!(
            listed(&vdf, &root),
            [
                shown(root.clone()),
                shown(app.join("Games/Lib")),
                format!("{h}/Shared"),
                "/mnt/games".to_owned(),
            ]
        );
        let native = home.join(".local/share/Steam");
        let read = listed(&vdf, &native);
        assert_eq!(read[0], shown(native));
        assert_eq!(
            read[1],
            format!("{h}/Games/Lib"),
            "a native Steam's folders are as listed"
        );
    }

    /// A seat user that is whoever owns `home`, so the test can hand files to it.
    fn me(home: &Path) -> Passwd {
        let meta = std::fs::metadata(home).unwrap();
        Passwd {
            name: "pf-seat-1".into(),
            uid: meta.uid(),
            gid: meta.gid(),
            gecos: String::new(),
            home: home.to_path_buf(),
        }
    }

    fn btrfs(_: &Path) -> Option<String> {
        Some("btrfs".into())
    }

    #[test]
    fn the_idmap_puts_the_owner_s_ids_on_disk_first() {
        let seat = Passwd {
            uid: 987,
            gid: 956,
            ..me(Path::new("/"))
        };
        assert_eq!(idmap((1000, 1000), &seat), "u:1000:987:1 g:1000:956:1");
    }

    #[test]
    fn a_library_s_key_follows_its_path() {
        let a = key(Path::new("/run/media/bazzite/QEMU HARDDISK/steamapps"));
        assert_eq!(a.len(), 16);
        assert!(a.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(
            a,
            key(Path::new("/run/media/bazzite/QEMU HARDDISK/steamapps"))
        );
        assert_ne!(
            a,
            key(Path::new("/run/media/bazzite/QEMU HARDDISK1/steamapps"))
        );
    }

    /// Only a library a seat can use is shown, and each reason to skip one is named.
    #[test]
    fn a_library_is_shown_only_when_a_seat_can_use_it() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let uid = std::fs::metadata(&root).unwrap().uid();
        let library = |name: &str| {
            let dir = root.join(name);
            std::fs::create_dir_all(dir.join("steamapps/compatdata")).unwrap();
            dir.to_string_lossy().into_owned()
        };
        let reason = |path: &str, owner: u32, fs: &str| {
            let fs = fs.to_owned();
            check(path, owner, &|_: &Path| Some(fs.clone())).map(|(l, _)| l)
        };

        let good = library("QEMU HARDDISK");
        let shown = reason(&good, uid, "btrfs").unwrap();
        assert_eq!(shown.steamapps, root.join("QEMU HARDDISK/steamapps"));
        assert_eq!(reason(&good, uid, "ext4"), Ok(shown.clone()));

        let missing = root.join("QEMU HARDDISK1").to_string_lossy().into_owned();
        assert_eq!(reason(&missing, uid, "btrfs"), Err("not found"));
        assert_eq!(
            reason(&good, uid + 1, "btrfs"),
            Err("its steamapps isn't the owner's")
        );
        for fs in ["exfat", "ntfs3", "fuseblk", "vfat"] {
            assert_eq!(
                reason(&good, uid, fs),
                Err("its filesystem can't take an idmapped mount"),
                "{fs}"
            );
        }

        let empty = root.join("empty");
        std::fs::create_dir(&empty).unwrap();
        let empty = empty.to_string_lossy().into_owned();
        assert_eq!(reason(&empty, uid, "btrfs"), Err("no steamapps folder"));
        let linked = root.join("linked");
        std::fs::create_dir(&linked).unwrap();
        let target = root.join("QEMU HARDDISK/steamapps");
        std::os::unix::fs::symlink(&target, linked.join("steamapps")).unwrap();
        let linked = linked.to_string_lossy().into_owned();
        let followed = reason(&linked, uid, "btrfs").expect("a steamapps on another drive");
        assert_eq!(followed.steamapps, target, "the folder the link names");
        std::fs::remove_file(root.join("linked/steamapps")).unwrap();
        std::os::unix::fs::symlink(root.join("gone"), root.join("linked/steamapps")).unwrap();
        assert_eq!(reason(&linked, uid, "btrfs"), Err("no steamapps folder"));

        let quoted = library("say \"hi\"");
        assert_eq!(
            reason(&quoted, uid, "btrfs"),
            Err("its path has characters a unit file can't carry")
        );
        let split = library("a:b");
        assert_eq!(
            reason(&split, uid, "btrfs"),
            Err("its path has characters a unit file can't carry"),
            "a `:` would split a BindPaths= line"
        );
        let prefixes_elsewhere = library("prefixes elsewhere");
        let compatdata = root.join("prefixes elsewhere/steamapps/compatdata");
        std::fs::remove_dir(&compatdata).unwrap();
        std::os::unix::fs::symlink(&root, &compatdata).unwrap();
        assert_eq!(
            reason(&prefixes_elsewhere, uid, "btrfs"),
            Err("a folder a seat keeps its own of is a link or a file")
        );
    }

    /// A seat's private folders for a library it no longer sees are named, not touched; the
    /// stage goes empty folder by empty folder, and a folder holding anything stays.
    #[test]
    fn a_library_the_seat_lost_is_named_and_its_stage_goes() {
        let temp = tempfile::tempdir().unwrap();
        let private = temp.path().join("private");
        for key in ["00aa", "11bb", "22cc"] {
            std::fs::create_dir_all(private.join(key).join("compatdata")).unwrap();
        }
        let library = |key: &str| Library {
            steamapps: PathBuf::from("/x/steamapps"),
            key: key.into(),
            spots: Vec::new(),
            anchor: None,
        };
        assert_eq!(orphans(&private, &[library("11bb")]), ["00aa", "22cc"]);
        assert!(orphans(&temp.path().join("gone"), &[]).is_empty());
        assert!(private.join("00aa/compatdata").exists());

        let stage = temp.path().join("stage");
        std::fs::create_dir_all(stage.join("00aa")).unwrap();
        std::fs::create_dir_all(stage.join("11bb")).unwrap();
        std::fs::write(stage.join("11bb/mounted"), "x").unwrap();
        remove_empty_dirs(&stage);
        assert!(!stage.join("00aa").exists());
        assert!(stage.join("11bb/mounted").exists(), "not recursive");
        remove_empty_dirs(&temp.path().join("gone"));
    }

    /// A seat's user can replace the list in `steamapps` and link a `steamapps` of its own to any
    /// folder of the owner's. Neither makes a library.
    #[test]
    fn a_seat_can_t_name_a_folder_to_share() {
        use std::os::unix::fs::{chown, lchown, symlink};
        let temp = tempfile::tempdir().unwrap();
        let steam = std::fs::canonicalize(temp.path()).unwrap().join("Steam");
        let common = steam.join("steamapps/common");
        let home = steam.join("home");
        for made in [
            &common.join("trap"),
            &home,
            &steam.join("theirs"),
            &steam.join("config"),
        ] {
            std::fs::create_dir_all(made).unwrap();
        }
        let [trap, theirs] = [common.join("trap"), steam.join("theirs")];
        for library in [&trap, &theirs] {
            symlink(&home, library.join("steamapps")).unwrap();
        }
        let text = |path: &Path| path.to_str().unwrap().to_owned();
        let list = |paths: &[String]| steam::library_folders_vdf(paths);
        std::fs::write(library_list(&steam), list(&[text(&steam)])).unwrap();
        let swapped = list(&[text(&steam), text(&trap)]);
        std::fs::write(steam.join("steamapps").join(LIST), swapped).unwrap();
        // Root's own Steam lists nothing, so root hands it to a user.
        let root = chown(&steam, Some(4321), Some(4321)).is_ok();
        let uid = std::fs::metadata(&steam).unwrap().uid();
        let (_, paths) = listed_in(&steam).unwrap();
        assert_eq!(paths, [text(&steam)]);

        assert!(steamapps_of(&text(&trap), uid).is_err());
        assert_eq!(steamapps_of(&text(&theirs), uid), Ok(home));
        if root {
            lchown(theirs.join("steamapps"), Some(uid), None).unwrap();
        }
        let refused = steamapps_of(&text(&theirs), uid + 1);
        assert!(refused.is_err(), "another user's link");
    }

    #[test]
    fn a_library_listed_twice_is_shown_once() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        std::fs::create_dir_all(root.join("drive/steamapps")).unwrap();
        std::os::unix::fs::symlink(root.join("drive"), root.join("alias")).unwrap();
        let uid = std::fs::metadata(&root).unwrap().uid();
        let paths = ["drive", "alias", "gone"].map(|p| root.join(p).to_string_lossy().into_owned());
        let found = find(&paths, uid, btrfs);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].steamapps, root.join("drive/steamapps"));
    }

    /// How a drop-in line starts the [`super::super::mount_share`] helper.
    const STAGE: &str = "ExecStartPre=-+/usr/bin/nsenter -t 1 -m -- \
                         \"/usr/libexec/punktfunk/punktfunk-seats\" mount-share";

    fn shares(read_only: bool, spots: Vec<Spot>) -> Shares {
        Shares {
            nsenter: PathBuf::from("/usr/bin/nsenter"),
            seats: PathBuf::from("/usr/libexec/punktfunk/punktfunk-seats"),
            mount: PathBuf::from("/usr/bin/mount"),
            umount: PathBuf::from("/usr/bin/umount"),
            steam_owner: 1000,
            idmap: "u:1000:987:1 g:1000:956:1".into(),
            read_only,
            games: true,
            libraries: vec![Library {
                steamapps: PathBuf::from("/run/media/bazzite/QEMU HARDDISK/steamapps"),
                key: "00aa".into(),
                spots,
                anchor: None,
            }],
            folders: vec![Folder {
                path: PathBuf::from("/run/media/bazzite/QEMU HARDDISK"),
                steamapps: PathBuf::from("/run/media/bazzite/QEMU HARDDISK/steamapps"),
                denied: true,
                view: false,
            }],
            roms: Vec::new(),
            reader: Some("enrico".into()),
            home: None,
            overlays: Vec::new(),
        }
    }

    /// Each overlay is staged for its owner with the seat's upper folder, unmounted in two
    /// steps, and bound at its view; a path may hold a space.
    #[test]
    fn the_drop_in_shows_each_overlay_at_its_view() {
        let shown = Shares {
            libraries: Vec::new(),
            folders: Vec::new(),
            overlays: vec![Overlay {
                root: PathBuf::from("/home/enrico/Games/My Game"),
                key: "33dd".into(),
                view: PathBuf::from("/run/media/punktfunk/shortcuts/33dd"),
                owner: 1000,
                idmap: "u:1000:987:1 g:1000:956:1".into(),
                prefix: false,
            }],
            ..shares(false, Vec::new())
        };
        let text = unit_lines(Path::new("/b"), &id(), &shown);
        let stage = "/run/punktfunk/libraries/0123456789abcdef0123456789abcdef/33dd";
        let upper = "/b/seats/0123456789abcdef0123456789abcdef/overlays/33dd";
        let umount = "ExecStopPost=-+/usr/bin/nsenter -t 1 -m -- /usr/bin/umount -l";
        assert_eq!(
            text,
            format!(
                "{STAGE} owner=1000 /usr/bin/mount \
                 \"ro,nosuid,nodev,X-mount.idmap=u:1000:987:1 g:1000:956:1\" \
                 \"/home/enrico/Games/My Game\" {stage} {upper}\n\
                 {umount} {stage}\n\
                 {umount} {stage}.lower\n\
                 ExecStopPost=-+/usr/bin/nsenter -t 1 -m -- \
                 \"/usr/libexec/punktfunk/punktfunk-seats\" drop-copy {upper}\n\
                 BindPaths={stage}:/run/media/punktfunk/shortcuts/33dd\n"
            )
        );
    }

    /// Both shapes of the grants file give their paths, write grants and `~/` ones included;
    /// a denial, a relative path and what isn't a grant give none.
    #[test]
    fn every_plugin_s_granted_paths_are_read() {
        let text = r#"{
            "romm": {"grants": [
                {"path": "/mnt/roms", "write": false, "at": "", "by": "cli"},
                {"path": "~/ROMs", "write": true, "at": "", "by": "form"}
            ], "denied": ["/etc"]},
            "old": ["/srv/psx", "relative/x"],
            "odd": 7
        }"#;
        let mut paths = granted(text, Path::new("/home/enrico"));
        paths.sort();
        assert_eq!(
            paths,
            ["/home/enrico/ROMs", "/mnt/roms", "/srv/psx"].map(PathBuf::from)
        );
        assert!(granted("[]", Path::new("/h")).is_empty());
        assert!(granted("{", Path::new("/h")).is_empty());
    }

    /// Each Steam folder and its sign-in count once, however many of Steam's paths lead there.
    /// One not made yet counts where it would be, through the links that exist, and the Steam
    /// the supervisor reads counts wherever it is.
    #[test]
    fn the_owner_s_steam_folders_are_found_through_their_links() {
        let temp = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(temp.path()).unwrap();
        let home = base.join("home/u");
        let steam = home.join(".local/share/Steam");
        std::fs::create_dir_all(steam.join("config")).unwrap();
        std::fs::create_dir_all(home.join(".steam")).unwrap();
        std::os::unix::fs::symlink(&steam, home.join(".steam/steam")).unwrap();
        let flatpak = home.join(".var/app/com.valvesoftware.Steam");
        std::fs::create_dir_all(&flatpak).unwrap();
        std::fs::create_dir_all(base.join("ssd/flatpak")).unwrap();
        std::os::unix::fs::symlink(base.join("ssd/flatpak"), flatpak.join("data")).unwrap();
        let source = base.join("srv/steam");

        let found = SteamFolders::of(&home, Some(&source));
        assert!(
            found.steams.contains(&steam) && !found.steams.contains(&home.join(".steam/steam"))
        );
        assert!(found.sign_in.contains(&steam.join("config")));
        assert!(found.sign_in.contains(&steam.join("userdata")));
        assert!(found
            .sign_in
            .contains(&base.join("ssd/flatpak/Steam/userdata")));
        assert!(found.steams.contains(&source) && found.sign_in.contains(&source.join("config")));
        assert_eq!(found.steams.len(), steam_home::STEAM_ROOTS.len());
        assert!(found.reached_from(&base.join("ssd")));
        assert!(found.reached_from(&base.join("srv")));
        assert!(found.reached_from(&steam.join("userdata/42")));
        assert!(!found.reached_from(&steam.join("compatibilitytools.d/GE-Proton")));
        assert!(!found.reached_from(&home.join("Games")));
    }

    /// [`shareable`] builds the owner's limits from their home and Steam: a folder holding the
    /// owner's Steam is refused before anything is run as the owner.
    #[test]
    fn a_folder_holding_the_owner_s_steam_is_not_shareable() {
        let temp = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(temp.path()).unwrap().join("u");
        let steam = home.join(".local/share/Steam");
        std::fs::create_dir_all(steam.join("config")).unwrap();
        let owner = Passwd {
            name: "u".into(),
            uid: 1000,
            gid: 1000,
            gecos: String::new(),
            home: home.clone(),
        };
        let state = temp.path().join("state");
        let shared = |path: &Path| shareable(path, &state, &owner, &[], &steam, None);
        assert_eq!(
            shared(&home.join(".local/share")),
            Err(Refused::SteamSignIn)
        );
        assert_eq!(shared(&steam), Err(Refused::SteamSignIn));
        assert_eq!(shared(&steam.join("config")), Err(Refused::SteamSignIn));
    }

    /// What [`shortcut_root`] gives a seat: the game's folder, the whole prefix, or the refusal.
    /// `base` holds the box's one library at `drive/steamapps`.
    fn shown_to_a_seat(
        base: &Path,
        folder: &str,
        shortcut: Shortcut<'_>,
    ) -> Result<Shown, Refused> {
        let dir = |rel: &str| {
            let path = base.join(rel);
            std::fs::create_dir_all(&path).unwrap();
            path
        };
        let libraries = [Library {
            steamapps: dir("drive/steamapps"),
            key: "00aa".into(),
            spots: Vec::new(),
            anchor: None,
        }];
        let off_limits = OffLimits {
            home: dir("home/u"),
            state: dir("state"),
            libraries: &libraries,
            steam: SteamFolders::default(),
        };
        rom_root(&dir(folder), &off_limits, &|_| true, Some(shortcut))
    }

    fn runs(appid: u32) -> Shortcut<'static> {
        Shortcut {
            appid,
            pinned: None,
        }
    }

    const PFX: &str = "drive/steamapps/compatdata/111/pfx/drive_c";

    /// A game's own folder reaches a seat wherever it lies, with the prefix the owner's Steam runs
    /// the game in, wherever that is. A folder that holds more than one game is shown as its whole
    /// prefix, as the folder alone would show the owner's profile.
    #[test]
    fn a_seat_gets_a_game_wherever_its_folder_lies() {
        let temp = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(temp.path()).unwrap();
        let folder = |rel: &str| Ok(Shown::folder(base.join(rel)));
        let runs_in = |rel: &str, prefix: &str| {
            Ok(Shown {
                run_in: Some(base.join(prefix)),
                ..Shown::folder(base.join(rel))
            })
        };
        let held = "drive/steamapps/compatdata/111";
        for game in [
            "Program Files (x86)/Game",
            "Games/G",
            "ProgramData/G",
            "Program Files (x86)/Steam/steamapps/common/G",
            "users/steamuser/Downloads/G",
            "users/steamuser/AppData/Local/Programs/G/bin",
        ] {
            let game = format!("{PFX}/{game}");
            assert_eq!(shown_to_a_seat(&base, &game, runs(222)), folder(&game));
            let own = shown_to_a_seat(&base, &game, runs(111));
            assert_eq!(own, runs_in(&game, held), "{game}");
        }
        for wide in ["", "/Program Files", "/ProgramData"] {
            let wide = format!("{PFX}{wide}");
            for (appid, run_in) in [(222, None), (111, Some(base.join(held)))] {
                let whole = Shown {
                    folder: base.join(&wide),
                    prefix: Some(base.join(held)),
                    run_in,
                };
                assert_eq!(shown_to_a_seat(&base, &wide, runs(appid)), Ok(whole));
            }
        }
        for plain in [
            "drive/steamapps/common/G",
            "drive/steamapps/compatdata/Game1",
            "other/steamapps/common/G",
            "linked/5/pfx/drive_c/Games/G",
        ] {
            assert_eq!(shown_to_a_seat(&base, plain, runs(222)), folder(plain));
            let apart = shown_to_a_seat(&base, plain, runs(111));
            assert_eq!(apart, runs_in(plain, held), "{plain}");
        }
        let own = "linked/222/pfx/drive_c/Games/G";
        let shown = shown_to_a_seat(&base, own, runs(222));
        assert_eq!(shown, runs_in(own, "linked/222"));
        let compatdata = base.join("drive/steamapps/compatdata");
        std::os::unix::fs::symlink(compatdata.join("111"), compatdata.join("333")).unwrap();
        let game = format!("{PFX}/Games/G");
        let linked = shown_to_a_seat(&base, &game, runs(333));
        assert_eq!(linked, runs_in(&game, held));
    }

    /// What stays off seats would hand over saves or sign-ins: the profile outside a game's own
    /// folder, every prefix at once, and a prefix whose `users` a mask can't hide.
    #[test]
    fn a_seat_never_gets_the_owner_s_profile() {
        let temp = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(temp.path()).unwrap();
        for profile in [
            "",
            "/steamuser",
            "/steamuser/Downloads",
            "/steamuser/Documents/My Games",
            "/steamuser/AppData/Local/G",
            "/steamuser/AppData/Local/Programs",
            "/steamuser/Local Settings/Application Data/G",
        ] {
            let profile = format!("{PFX}/users{profile}");
            for appid in [111, 222] {
                let shown = shown_to_a_seat(&base, &profile, runs(appid));
                assert_eq!(shown, Err(Refused::UserFolder), "{profile}");
            }
        }
        for all in ["drive/steamapps", "other/steamapps/compatdata"] {
            let shown = shown_to_a_seat(&base, all, runs(222));
            assert_eq!(shown, Err(Refused::InLibrary), "{all}");
        }
        let link = base.join("drive/steamapps/compatdata/umu/pfx");
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(".", &link).unwrap();
        let umu = "drive/steamapps/compatdata/umu/drive_c";
        let game = format!("{umu}/Games/G");
        assert_eq!(
            shown_to_a_seat(&base, &game, runs(222)),
            Ok(Shown::folder(base.join(&game)))
        );
        assert_eq!(
            shown_to_a_seat(&base, umu, runs(222)),
            Err(Refused::InLibrary)
        );
        let users = format!("{umu}/users/steamuser");
        assert_eq!(
            shown_to_a_seat(&base, &users, runs(222)),
            Err(Refused::UserFolder)
        );
    }

    /// A Windows Steam someone signed in to keeps its prefix from being shown whole: a game there
    /// reaches a seat as its folder alone, also from that Steam's library, and the Steam itself
    /// never does. The `Steam` folder Proton makes changes nothing.
    #[test]
    fn a_windows_steam_sign_in_keeps_the_prefix_not_the_game() {
        let temp = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(temp.path()).unwrap();
        let steam = format!("{PFX}/Program Files (x86)/Steam");
        let (game, inside) = (
            format!("{PFX}/Games/G"),
            format!("{steam}/steamapps/common/G"),
        );
        std::fs::create_dir_all(base.join(&steam).join("config")).unwrap();
        std::fs::write(base.join(&steam).join("steam.exe"), "").unwrap();
        let own = shown_to_a_seat(&base, &game, runs(111)).unwrap();
        assert!(own.run_in.is_some());
        std::fs::write(base.join(&steam).join("config/loginusers.vdf"), "").unwrap();
        for game in [&game, &inside] {
            for appid in [111, 222] {
                let shown = shown_to_a_seat(&base, game, runs(appid));
                assert_eq!(shown, Ok(Shown::folder(base.join(game))), "{game}");
            }
        }
        let launcher = format!("{PFX}/Launcher");
        std::fs::create_dir_all(base.join(&launcher).join("Valve/Steam")).unwrap();
        std::fs::write(base.join(&launcher).join("Valve/Steam/ssfn123"), "").unwrap();
        for kept in [
            PFX.to_owned(),
            steam.clone(),
            format!("{steam}/userdata/1"),
            format!("{steam}/steamapps/common"),
            launcher,
        ] {
            let shown = shown_to_a_seat(&base, &kept, runs(222));
            assert_eq!(shown, Err(Refused::WindowsSteam), "{kept}");
        }
    }

    /// Steam runs a game in the prefix its launch options name, so the seat does too, wherever the
    /// game lies. A path that is no prefix leaves the seat to make its own.
    #[test]
    fn a_seat_runs_a_game_in_the_prefix_its_launch_options_name() {
        let temp = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(temp.path()).unwrap();
        let compatdata = base.join("drive/steamapps/compatdata");
        let game = format!("{PFX}/Games/G");
        for dir in [
            "999",
            "555/pfx",
            "222/pfx",
            "pfx",
            "666/pfx",
            "666/steamapps",
        ] {
            std::fs::create_dir_all(compatdata.join(dir)).unwrap();
        }
        for (pinned, counts) in [
            (compatdata.join("111"), true),
            (compatdata.join("555"), true),
            (compatdata.join("999"), false),
            (compatdata.join("666"), false),
            (compatdata.join("gone"), false),
            (compatdata.clone(), false),
            (base.clone(), false),
        ] {
            let shortcut = Shortcut {
                appid: 222,
                pinned: pinned.to_str(),
            };
            for folder in [game.as_str(), "other/Games/G"] {
                let shown = shown_to_a_seat(&base, folder, shortcut).unwrap();
                assert_eq!(shown.root(), base.join(folder));
                assert_eq!(shown.run_in, counts.then(|| pinned.clone()), "{folder}");
            }
        }
    }

    /// A granted root is shown once, outermost, only where a seat may see it, and idmapped only
    /// on a filesystem that takes it. Each reason to skip one is named.
    #[test]
    fn a_granted_root_is_shown_only_where_a_seat_may_see_it() {
        let temp = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(temp.path()).unwrap();
        let dir = |rel: &str| {
            let path = base.join(rel);
            std::fs::create_dir_all(&path).unwrap();
            path
        };
        let (home, state) = (dir("home/enrico"), dir("state"));
        let steamapps = dir("drive/steamapps");
        let libraries = [Library {
            steamapps: steamapps.clone(),
            key: "00aa".into(),
            spots: Vec::new(),
            anchor: None,
        }];
        let steam = dir("home/enrico/.local/share/Steam");
        dir("home/enrico/.local/share/Steam/userdata");
        let off_limits = OffLimits {
            home: home.clone(),
            state: state.clone(),
            libraries: &libraries,
            steam: SteamFolders::of(&home, Some(&dir("srv/steam"))),
        };
        let closed = dir("closed");
        let reads = |root: &Path| root != closed;
        let reason = |path: &Path| rom_root(path, &off_limits, &reads, None).map(|s| s.folder);

        assert_eq!(reason(&dir("home/enrico/ROMs")), Ok(home.join("ROMs")));
        assert_eq!(
            reason(&dir("drive/Emulation/roms")),
            Ok(base.join("drive/Emulation/roms"))
        );
        assert_eq!(reason(&base.join("gone")), Err(Refused::NotFound));
        std::fs::write(base.join("file"), "x").unwrap();
        assert_eq!(reason(&base.join("file")), Err(Refused::NotAFolder));
        assert_eq!(reason(&dir("a:b")), Err(Refused::UnitUnsafe));
        for holds in [
            home.clone(),
            base.join("home"),
            base.clone(),
            state.clone(),
            dir("state/games"),
        ] {
            assert_eq!(
                reason(&holds),
                Err(Refused::HoldsHome),
                "{}",
                holds.display()
            );
        }
        assert_eq!(
            reason(&dir("drive/steamapps/common/roms")),
            Err(Refused::InLibrary)
        );
        for holds in [
            steam.clone(),
            home.join(".local/share"),
            dir("home/enrico/.local/share/Steam/userdata/42/config"),
            base.join("srv"),
        ] {
            let path = holds.display();
            assert_eq!(reason(&holds), Err(Refused::SteamSignIn), "{path}");
        }
        let tool = dir("home/enrico/.local/share/Steam/compatibilitytools.d/GE-Proton");
        assert_eq!(reason(&tool), Ok(tool.clone()));
        assert_eq!(reason(&closed), Err(Refused::Unreadable));

        let card = dir("card/roms");
        let paths = [
            dir("mnt/roms/psx"),
            dir("mnt/roms"),
            home.join("ROMs"),
            card.clone(),
            closed.clone(),
            base.join("mnt/roms/../roms"),
        ];
        let fstype = |path: &Path| Some(if path == card { "exfat" } else { "ext4" }.to_owned());
        let shown = roms(
            &paths,
            &off_limits,
            reads,
            fstype,
            "u:1000:987:1 g:1000:956:1",
        );
        let idmap = Some("u:1000:987:1 g:1000:956:1".to_owned());
        let rom = |root: PathBuf, idmap: Option<String>| Rom {
            key: key(&root),
            root,
            idmap,
        };
        assert_eq!(
            shown,
            [
                rom(card, None),
                rom(home.join("ROMs"), idmap.clone()),
                rom(base.join("mnt/roms"), idmap),
            ]
        );
    }

    /// Each root is staged read-only for the owner to read, idmapped where its filesystem takes
    /// it, and bound at its own path; none is bound by its path alone. An empty folder covers the
    /// owner's home a root lies in. Paths may hold a space.
    #[test]
    fn the_drop_in_shows_each_granted_root_at_its_own_path() {
        let shown = Shares {
            libraries: Vec::new(),
            folders: Vec::new(),
            roms: vec![
                Rom {
                    root: PathBuf::from("/home/enrico/My ROMs"),
                    key: "11bb".into(),
                    idmap: Some("u:1000:987:1 g:1000:956:1".into()),
                },
                Rom {
                    root: PathBuf::from("/run/media/enrico/SD Card/roms"),
                    key: "22cc".into(),
                    idmap: None,
                },
            ],
            home: Some(PathBuf::from("/home/enrico")),
            ..shares(false, Vec::new())
        };
        let text = unit_lines(Path::new("/b"), &id(), &shown);
        let stage = "/run/punktfunk/libraries/0123456789abcdef0123456789abcdef/11bb";
        let card = "/run/punktfunk/libraries/0123456789abcdef0123456789abcdef/22cc";
        assert_eq!(
            text,
            format!(
                "TemporaryFileSystem=\"/home/enrico:ro\"\n\
                 {STAGE} reader=enrico /usr/bin/mount \
                 \"ro,nosuid,nodev,X-mount.idmap=u:1000:987:1 g:1000:956:1\" \
                 \"/home/enrico/My ROMs\" {stage}\n\
                 ExecStopPost=-+/usr/bin/nsenter -t 1 -m -- /usr/bin/umount -l {stage}\n\
                 BindReadOnlyPaths={stage}:\"/home/enrico/My ROMs\"\n\
                 {STAGE} reader=enrico /usr/bin/mount \"ro,nosuid,nodev\" \
                 \"/run/media/enrico/SD Card/roms\" {card}\n\
                 ExecStopPost=-+/usr/bin/nsenter -t 1 -m -- /usr/bin/umount -l {card}\n\
                 BindReadOnlyPaths={card}:\"/run/media/enrico/SD Card/roms\"\n"
            )
        );
        let without = Shares {
            roms: Vec::new(),
            home: None,
            ..shown
        };
        assert!(unit_lines(Path::new("/b"), &id(), &without).is_empty());
    }

    /// What the unit does with each library. It stages the library idmapped for the owner of that
    /// Steam, hides the owner's own path, and binds the stage, the seat's prefixes and the seat's
    /// caches into the seat. The staging folders stay the owner's, and the owner's library list
    /// stays read-only. `/run/media` stays hidden.
    #[test]
    fn the_drop_in_binds_each_library_with_private_folders() {
        let text = super::super::session::render_binds(
            Path::new("/b"),
            &id(),
            "pf-seat-1",
            Some(&shares(false, Vec::new())),
        );
        let seat = "/b/seats/0123456789abcdef0123456789abcdef";
        let stage = "/run/punktfunk/libraries/0123456789abcdef0123456789abcdef/00aa";
        let owner = "/run/media/bazzite/QEMU HARDDISK/steamapps";
        let (games, view) = ("/run/media/punktfunk/games", "/run/media/punktfunk/00aa");
        let mut expected = format!(
            "[Service]\n\
             TemporaryFileSystem=/run/media:ro\n\
             BindPaths=/b/games:{games}\n"
        );
        for steamapps in ["/b/games/steamapps", &format!("{games}/steamapps")] {
            for name in ["compatdata", "shadercache", "downloading"] {
                expected.push_str(&format!("BindPaths={seat}/{name}:{steamapps}/{name}\n"));
            }
        }
        expected.push_str(&format!(
            "BindPaths={seat}/libraries/00aa:{view}\n\
             {STAGE} owner=1000 /usr/bin/mount \
             \"nosuid,nodev,X-mount.idmap=u:1000:987:1 g:1000:956:1\" \"{owner}\" {stage}\n\
             ExecStopPost=-+/usr/bin/nsenter -t 1 -m -- /usr/bin/umount -l {stage}\n\
             BindPaths={stage}:{view}/steamapps\n"
        ));
        for name in ["compatdata", "shadercache"] {
            expected.push_str(&format!(
                "BindPaths={seat}/private/00aa/{name}:{view}/steamapps/{name}\n"
            ));
        }
        expected.push_str(&format!(
            "BindReadOnlyPaths=-{stage}/libraryfolders.vdf:{view}/steamapps/libraryfolders.vdf\n\
             InaccessiblePaths=\"-{owner}\"\n\
             BindPaths=-/dev/punktfunk/uinput-pf-seat-1:/dev/uinput\n"
        ));
        assert_eq!(text, expected);
    }

    /// A library the seat is refused stays hidden at its own path: the seat can bring the refusal
    /// about, by a file in the place of `downloading`. A folder with a view has it staged for the
    /// Steam's owner and bound at the folder's own path.
    #[test]
    fn a_refused_library_stays_hidden_and_its_folder_is_seen_through_a_view() {
        let steamapps = PathBuf::from("/mnt/My Games/steamapps");
        let folder = Folder {
            path: PathBuf::from("/mnt/My Games"),
            steamapps: steamapps.clone(),
            denied: true,
            view: true,
        };
        let stage = format!(
            "/run/punktfunk/libraries/0123456789abcdef0123456789abcdef/{}.beside",
            key(&steamapps)
        );
        let shown = Shares {
            libraries: Vec::new(),
            folders: vec![folder],
            ..shares(false, Vec::new())
        };
        assert_eq!(
            unit_lines(Path::new("/b"), &id(), &shown),
            format!(
                "ExecStartPre=-+/usr/bin/nsenter -t 1 -m -- \
                 \"/usr/libexec/punktfunk/punktfunk-seats\" mount-beside owner=1000 \
                 \"/mnt/My Games/steamapps\" {stage}\n\
                 ExecStopPost=-+/usr/bin/nsenter -t 1 -m -- /usr/bin/umount -l {stage}\n\
                 BindPaths={stage}:\"/mnt/My Games\"\n\
                 InaccessiblePaths=\"-/mnt/My Games/steamapps\"\n"
            )
        );
    }

    /// A view is for a folder the seat saw before the folder was closed to it, and for the way to
    /// a granted root.
    #[test]
    fn a_view_stands_in_only_where_the_seat_could_look() {
        let rom = |root: &str| Rom {
            root: PathBuf::from(root),
            key: String::new(),
            idmap: None,
        };
        let needs = |path: &str, steam: &str, home: Option<&str>, roms: &[Rom]| {
            needs_view(
                Path::new(path),
                Some(Path::new(steam)),
                home.map(Path::new),
                roms,
            )
        };
        let steam = "/home/enrico/.local/share/Steam";
        let home = Some("/home/enrico");
        assert!(needs("/mnt/games", steam, None, &[]));
        assert!(needs("/mnt/games", steam, home, &[rom("/mnt/games/roms")]));
        assert!(needs("/home/enrico/Games", steam, None, &[]));
        assert!(!needs("/home/enrico/Games", steam, home, &[]));
        assert!(!needs("/run/media/enrico/SD", steam, None, &[]));
        assert!(!needs("/mnt/games", steam, None, &[rom("/mnt")]));
        assert!(!needs(steam, steam, None, &[]));
        assert!(needs(
            "/mnt/steam",
            "/mnt/steam",
            None,
            &[rom("/mnt/steam/roms")]
        ));
    }

    /// Without the shared games folder the drop-in binds nothing at its view, since Steam lists
    /// any mount there. Everything else stays.
    #[test]
    fn a_games_folder_left_out_is_not_bound_at_its_view() {
        let render = |games: bool| {
            let shown = Shares {
                games,
                ..shares(false, Vec::new())
            };
            super::super::session::render_binds(Path::new("/b"), &id(), "pf-seat-1", Some(&shown))
        };
        let view = "/run/media/punktfunk/games";
        let expected: String = (render(true).lines())
            .filter(|line| !line.contains(view))
            .map(|line| format!("{line}\n"))
            .collect();
        assert_eq!(render(false), expected);
        assert!(render(true).contains(view) && expected.contains("/b/games/steamapps/compatdata"));
    }

    /// Read-only, the mount gains `ro`, the staging folders are the seat's own and each spot gets
    /// the seat's copy; nothing else moves.
    #[test]
    fn a_read_only_library_mounts_ro_and_binds_each_spot() {
        let spots = [
            "common/Proton 10.0/dist.lock",
            "common/SteamLinuxRuntime_sniper/var",
        ];
        let shares_spots = spots
            .iter()
            .map(|path| Spot {
                path: PathBuf::from(path),
                dir: path.ends_with("var"),
            })
            .collect();
        let state = Path::new("/b");
        let writable = unit_lines(state, &id(), &shares(false, Vec::new()));
        let read_only = unit_lines(state, &id(), &shares(true, shares_spots));
        let seat = "/b/seats/0123456789abcdef0123456789abcdef";
        let steamapps = "/run/media/punktfunk/00aa/steamapps";
        let mut binds = String::new();
        for name in STAGING {
            binds.push_str(&format!(
                "BindPaths={seat}/private/00aa/{name}:{steamapps}/{name}\n"
            ));
        }
        for spot in spots {
            binds.push_str(&format!(
                "BindPaths=\"{seat}/private/00aa/{spot}\":\"{steamapps}/{spot}\"\n"
            ));
        }
        let expected = writable
            .replace("mount \"nosuid,", "mount \"ro,nosuid,")
            .replace("BindReadOnlyPaths=", &format!("{binds}BindReadOnlyPaths="));
        assert_eq!(read_only, expected);
    }

    /// When the seat has a folder on the library's drive: that folder is staged idmapped for the
    /// owner of that Steam, never read-only, and bound at the library's view path in place of the
    /// seat's folder under `seats/<id>`. Everything else is as it is without such a folder.
    #[test]
    fn a_seat_folder_on_the_drive_is_the_library_s_folder() {
        let state = Path::new("/b");
        let without = shares(true, Vec::new());
        let mut with = without.clone();
        let anchor =
            "/run/media/bazzite/QEMU HARDDISK/.punktfunk-seats/0123456789abcdef0123456789abcdef";
        with.libraries[0].anchor = Some(PathBuf::from(anchor));
        let stage = "/run/punktfunk/libraries/0123456789abcdef0123456789abcdef/00aa.root";
        let root = "BindPaths=/b/seats/0123456789abcdef0123456789abcdef/libraries/00aa:\
                    /run/media/punktfunk/00aa\n";
        let rest = unit_lines(state, &id(), &without);
        assert!(rest.starts_with(root), "{rest}");
        let expected = format!(
            "{STAGE} owner=1000 /usr/bin/mount \
             \"nosuid,nodev,X-mount.idmap=u:1000:987:1 g:1000:956:1\" \"{anchor}\" {stage}\n\
             ExecStopPost=-+/usr/bin/nsenter -t 1 -m -- /usr/bin/umount -l {stage}\n\
             BindPaths={stage}:/run/media/punktfunk/00aa\n{}",
            &rest[root.len()..]
        );
        assert_eq!(unit_lines(state, &id(), &with), expected);
    }

    /// Each runtime's `var` and platform `.ref`, and each Proton's `dist.lock`, as they exist;
    /// no link is followed and `var` is no platform. The seat's copies are its own and keep what
    /// it wrote.
    #[test]
    fn the_spots_are_what_a_game_writes_in_a_library() {
        let temp = tempfile::tempdir().unwrap();
        let steamapps = temp.path().join("steamapps");
        let common = steamapps.join("common");
        for dir in [
            "SteamLinuxRuntime_sniper/var/files",
            "SteamLinuxRuntime_sniper/sniper_platform_1/files",
            "SteamLinuxRuntime_sniper/sniper_platform_2/files",
            "SteamLinuxRuntime_soldier/soldier_platform_1/files",
            "SteamLinuxRuntime_linkedfiles/linked_platform_1",
            "Proton 10.0",
            "Proton - Experimental",
            "Proton linked lock",
            "Some Game/var",
        ] {
            std::fs::create_dir_all(common.join(dir)).unwrap();
        }
        for file in [
            "SteamLinuxRuntime_sniper/var/files/.ref",
            "SteamLinuxRuntime_sniper/sniper_platform_1/files/.ref",
            "SteamLinuxRuntime_soldier/soldier_platform_1/files/.ref",
            "Proton 10.0/dist.lock",
        ] {
            std::fs::write(common.join(file), "").unwrap();
        }
        let link = |target: &str, at: &str| {
            std::os::unix::fs::symlink(common.join(target), common.join(at)).unwrap()
        };
        link("SteamLinuxRuntime_sniper", "SteamLinuxRuntime_linked");
        link("Proton 10.0", "Proton linked");
        link(
            "SteamLinuxRuntime_sniper/sniper_platform_1/files",
            "SteamLinuxRuntime_linkedfiles/linked_platform_1/files",
        );
        link("Proton 10.0/dist.lock", "Proton linked lock/dist.lock");

        let found = spots(&steamapps);
        let want = [
            ("common/Proton 10.0/dist.lock", false),
            ("common/SteamLinuxRuntime_sniper/var", true),
            (
                "common/SteamLinuxRuntime_sniper/sniper_platform_1/files/.ref",
                false,
            ),
            (
                "common/SteamLinuxRuntime_soldier/soldier_platform_1/files/.ref",
                false,
            ),
        ]
        .map(|(path, dir)| Spot {
            path: PathBuf::from(path),
            dir,
        });
        assert_eq!(found, want);

        let private = temp.path().join("private");
        std::fs::create_dir(&private).unwrap();
        let seat = me(temp.path());
        make_spots(&private, &found, &seat).unwrap();
        let lock = private.join("common/Proton 10.0/dist.lock");
        assert!(private.join("common/SteamLinuxRuntime_sniper/var").is_dir());
        assert_eq!(std::fs::metadata(&lock).unwrap().uid(), seat.uid);
        std::fs::write(&lock, "held").unwrap();
        make_spots(&private, &found, &seat).unwrap();
        assert_eq!(std::fs::read_to_string(&lock).unwrap(), "held");
    }

    /// A link where a spot's folder belongs is replaced, not followed, and a FIFO where its file
    /// belongs fails at once.
    #[test]
    fn a_spot_s_copy_is_made_through_handles() {
        use super::super::safe_open::tests::{fifo, within};
        let temp = tempfile::tempdir().unwrap();
        let (private, elsewhere) = (temp.path().join("private"), temp.path().join("elsewhere"));
        let platform = private.join("common/SteamLinuxRuntime_sniper/sniper_platform_1");
        std::fs::create_dir_all(&platform).unwrap();
        std::fs::create_dir(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, platform.join("files")).unwrap();
        let seat = me(temp.path());
        let file = |path: &str| Spot {
            path: PathBuf::from(path),
            dir: false,
        };
        let spots = [file(
            "common/SteamLinuxRuntime_sniper/sniper_platform_1/files/.ref",
        )];
        make_spots(&private, &spots, &seat).unwrap();
        assert!(!elsewhere.join(".ref").exists());
        assert!(platform.join("files").is_dir() && !platform.join("files").is_symlink());
        assert!(platform.join("files/.ref").is_file());

        fifo(&private.join("dist.lock"));
        let p = private.clone();
        let made = within(move || make_spots(&p, &[file("dist.lock")], &seat).is_ok());
        assert_eq!(made, Some(false), "a FIFO is refused at once");
    }

    /// The box's Seat default decides; without one the libraries stay writable, and a file that
    /// can't be read as the setting turns them read-only.
    #[test]
    fn the_box_s_seat_default_makes_the_libraries_read_only() {
        let temp = tempfile::tempdir().unwrap();
        assert!(writable(temp.path()));
        let path = temp.path().join(pf_host_config::seat_defaults::FILE);
        for library_writable in [false, true] {
            let defaults = pf_host_config::seat_defaults::SeatDefaults {
                end_on_game_exit: true,
                max_mode: None,
                takeover: true,
                library_writable,
                dualsense_usbip: false,
                mouse_speed: 100,
                browser: false,
                browser_origins: Vec::new(),
                background_input: false,
                ipv6: false,
                ipv6_public: false,
                clipboard: None,
                seat_limit: 6,
            };
            std::fs::write(&path, defaults.to_json().to_string()).unwrap();
            assert_eq!(writable(temp.path()), library_writable);
        }
        std::fs::write(&path, "{}").unwrap();
        assert!(writable(temp.path()), "no setting named");
        for unreadable in ["", "{", "[]", r#"{"library_writable":"yes"}"#, "null"] {
            std::fs::write(&path, unreadable).unwrap();
            assert!(!writable(temp.path()), "{unreadable:?}");
        }
        std::fs::write(&path, r#"{"library_writable":null}"#).unwrap();
        assert!(!writable(temp.path()), "a value that isn't a bool");
    }

    fn steam_file(home: &Path, dir: &str) -> PathBuf {
        home.join(".local/share/Steam").join(dir).join(LIST)
    }

    /// Both of the seat's library lists gain the shared games folder and the box's libraries, at
    /// their view paths, after Steam's own entry. Both lose a stale drive and the host paths of
    /// those folders. A copy of the list that isn't there stays absent.
    #[test]
    fn the_seat_s_lists_name_the_box_s_libraries() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().to_path_buf();
        let own = home
            .join(".local/share/Steam")
            .to_string_lossy()
            .into_owned();
        let before = steam::library_folders_vdf(&[
            own.clone(),
            "/run/media/system/QEMU_HARDDISK".to_owned(),
            "/b/games".to_owned(),
            "/b/seats/0123456789abcdef0123456789abcdef/libraries/00aa".to_owned(),
        ]);
        for dir in ["steamapps", "config"] {
            std::fs::create_dir_all(steam_file(&home, dir).parent().unwrap()).unwrap();
            std::fs::write(steam_file(&home, dir), &before).unwrap();
        }
        let seat = me(&home);
        let shown = shares(false, Vec::new());
        register(Path::new("/b"), &id(), &seat, Some(&shown), None);
        let (games, library) = ("/run/media/punktfunk/games", "/run/media/punktfunk/00aa");
        let after = format!(
            "\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{own}\"\n\t}}\n\
             \t\"1\"\n\t{{\n\t\t\"path\"\t\t\"{games}\"\n\t\t\"label\"\t\t\"Shared games\"\n\t}}\n\
             \t\"2\"\n\t{{\n\t\t\"path\"\t\t\"{library}\"\n\t}}\n}}\n"
        );
        for dir in ["steamapps", "config"] {
            assert_eq!(
                std::fs::read_to_string(steam_file(&home, dir)).unwrap(),
                after
            );
        }
        let without = Shares {
            games: false,
            ..shares(false, Vec::new())
        };
        register(Path::new("/b"), &id(), &seat, Some(&without), None);
        let text = std::fs::read_to_string(steam_file(&home, "config")).unwrap();
        assert_eq!(steam::library_paths(&text), [own.as_str(), library]);

        std::fs::remove_file(steam_file(&home, "config")).unwrap();
        register(Path::new("/b"), &id(), &seat, None, None);
        assert!(!steam_file(&home, "config").exists());
        let text = std::fs::read_to_string(steam_file(&home, "steamapps")).unwrap();
        assert_eq!(steam::library_paths(&text), [own.as_str(), games]);

        // Steam wrote its own list back without the games folder, which it drops at entry 0.
        std::fs::write(
            steam_file(&home, "steamapps"),
            steam::library_folders_vdf(std::slice::from_ref(&own)),
        )
        .unwrap();
        register(Path::new("/b"), &id(), &seat, None, None);
        let text = std::fs::read_to_string(steam_file(&home, "steamapps")).unwrap();
        assert_eq!(steam::library_paths(&text), [own.as_str(), games]);
    }

    /// The library in the owner's Steam folder is listed as the host's, the owner's other
    /// libraries without a label. The empty label Steam kept at its root goes, on the drive or
    /// under the seat's folder; one the player set stays there.
    #[test]
    fn the_owner_s_main_library_is_listed_as_the_host_s() {
        let temp = tempfile::tempdir().unwrap();
        let (home, state) = (temp.path().join("home"), temp.path().join("state"));
        let steam_root = temp.path().join("owner/Steam");
        let steamapps = steam_root.join("steamapps");
        std::fs::create_dir_all(&steamapps).unwrap();
        let mut shown = shares(false, Vec::new());
        shown.games = false;
        let main = key(&std::fs::canonicalize(&steamapps).unwrap());
        shown.libraries.push(Library {
            steamapps,
            key: main.clone(),
            spots: Vec::new(),
            anchor: None,
        });
        let list = steam_file(&home, "config");
        std::fs::create_dir_all(list.parent().unwrap()).unwrap();
        let seat = me(&home);
        let root_file = root_dir(&state, &id(), &main).join(ROOT_FILE);
        std::fs::create_dir_all(root_file.parent().unwrap()).unwrap();
        let named = |label: &str| {
            format!(
                "\"libraryfolder\"\n{{\n\t\"contentid\"\t\t\"7\"\n\t\"label\"\t\t\"{label}\"\n}}\n"
            )
        };

        for (label, stays) in [("", false), ("Mine", true)] {
            std::fs::write(&list, steam::library_folders_vdf(&["/own".to_owned()])).unwrap();
            std::fs::write(&root_file, named(label)).unwrap();
            register(&state, &id(), &seat, Some(&shown), Some(&steam_root));
            assert_eq!(root_file.exists(), stays, "{label:?}");
            let text = std::fs::read_to_string(&list).unwrap();
            let entry = |key: &str, label: &str| {
                format!("\"path\"\t\t\"/run/media/punktfunk/{key}\"\n{label}\t}}")
            };
            assert!(text.contains(&entry("00aa", "")), "{text}");
            let host = entry(&main, "\t\t\"label\"\t\t\"Host library\"\n");
            assert!(text.contains(&host), "{text}");
        }
    }

    /// On the owner's drive an empty label goes as the owner: one in their own folder is removed,
    /// one behind a link to a folder that is root's stays.
    #[test]
    #[ignore = "root only: acts as another user"]
    fn an_empty_label_on_the_owner_s_drive_goes_as_the_owner() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        let (owners, roots) = (temp.path().join("owner"), temp.path().join("root"));
        for dir in [&owners, &roots] {
            std::fs::create_dir(dir).unwrap();
            std::fs::write(dir.join(ROOT_FILE), "\"libraryfolder\"\n{\n}\n").unwrap();
        }
        std::os::unix::fs::chown(&owners, Some(65534), Some(65534)).unwrap();
        let link = owners.join("anchor");
        std::os::unix::fs::symlink(&roots, &link).unwrap();
        drop_empty_label(&link, Some(&owners));
        assert!(roots.join(ROOT_FILE).exists(), "behind the owner's link");
        drop_empty_label(&owners, Some(&owners));
        assert!(!owners.join(ROOT_FILE).exists(), "the owner's own");
        drop_empty_label(&roots, Some(&roots));
        assert!(roots.join(ROOT_FILE).exists(), "never as root");
    }

    /// A seat needs the shared games folder for a game in it, whole or on its way, and for a file
    /// of the players' own. Steam's own files in an empty library don't count.
    #[test]
    fn the_games_folder_is_needed_only_with_something_in_it() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path();
        assert!(!needs_games(state), "no folder yet");
        let games = layout::games_dir(state);
        let common = games.join("steamapps/common");
        std::fs::create_dir_all(&common).unwrap();
        std::fs::create_dir(games.join("steamapps/compatdata")).unwrap();
        std::fs::write(games.join(ROOT_FILE), "").unwrap();
        std::fs::write(games.join(".temp_write_0"), "").unwrap();
        assert!(!needs_games(state), "Steam's own files");
        for held in [
            games.join("steamapps/appmanifest_730.acf"),
            common.join("Some Game"),
            games.join("roms"),
        ] {
            std::fs::write(&held, "").unwrap();
            assert!(needs_games(state), "{}", held.display());
            std::fs::remove_file(&held).unwrap();
        }
        std::fs::remove_dir_all(&games).unwrap();
        std::fs::write(&games, "").unwrap();
        assert!(needs_games(state), "a folder that can't be read");
    }

    /// A list past the cap is left as it is, and the seat's other list still follows.
    #[test]
    fn an_oversized_seat_list_is_skipped() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().to_path_buf();
        let own = home
            .join(".local/share/Steam")
            .to_string_lossy()
            .into_owned();
        let list = steam::library_folders_vdf(std::slice::from_ref(&own));
        let padded = format!("{list}{}", " ".repeat(1024 * 1024));
        for (dir, text) in [("steamapps", &padded), ("config", &list)] {
            std::fs::create_dir_all(steam_file(&home, dir).parent().unwrap()).unwrap();
            std::fs::write(steam_file(&home, dir), text).unwrap();
        }
        register(Path::new("/b"), &id(), &me(&home), None, None);
        let read = |dir: &str| std::fs::read_to_string(steam_file(&home, dir)).unwrap();
        assert_eq!(read("steamapps"), padded);
        let games = "/run/media/punktfunk/games";
        assert_eq!(steam::library_paths(&read("config")), [own.as_str(), games]);
    }

    /// Root never follows a link the seat planted on the way to its lists.
    #[test]
    fn a_link_in_the_seat_s_tree_is_not_followed() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let elsewhere = temp.path().join("elsewhere");
        let target = elsewhere.join("steamapps").join(LIST);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, "\"libraryfolders\"\n{\n}\n").unwrap();
        std::fs::create_dir_all(home.join(".local/share")).unwrap();
        std::os::unix::fs::symlink(&elsewhere, home.join(".local/share/Steam")).unwrap();
        let seat = me(temp.path());
        let merge = |_: &str| Some("changed".to_owned());
        assert!(merge_list(&home, ".local/share/Steam", "steamapps", &seat, merge).is_err());

        std::fs::remove_file(home.join(".local/share/Steam")).unwrap();
        std::fs::create_dir_all(home.join(".local/share/Steam/steamapps")).unwrap();
        std::os::unix::fs::symlink(&target, steam_file(&home, "steamapps")).unwrap();
        assert!(merge_list(&home, ".local/share/Steam", "steamapps", &seat, merge).is_err());
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "\"libraryfolders\"\n{\n}\n"
        );
    }

    /// A prefix's two layers need no right beyond the supervisor's own: no extended attribute and
    /// no real device node. A later start finds them made.
    #[test]
    fn a_prefix_s_mask_is_made_of_plain_files() {
        use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _};
        // A container's own root is an overlay, which refuses the markers of another.
        let temp = tempfile::tempdir_in("/dev/shm").unwrap();
        let dir = temp.path();
        let seat = Passwd {
            name: "s".into(),
            uid: rustix::process::getuid().as_raw(),
            gid: rustix::process::getgid().as_raw(),
            gecos: String::new(),
            home: dir.into(),
        };
        for _ in 0..2 {
            make_mask(dir, &seat, &dir.join("prefix"), seat.uid).unwrap();
        }
        let pfx = dir.join(MASK).join("pfx");
        let users = dir.join(HIDE).join("pfx/drive_c/users");
        for hidden in [users, pfx.join(".update-timestamp")] {
            let meta = std::fs::symlink_metadata(hidden).unwrap();
            assert!(meta.file_type().is_char_device() && meta.rdev() == 0);
        }
        let users = std::fs::read_dir(pfx.join("drive_c/users")).unwrap();
        assert_eq!(users.count(), 0);
    }

    /// A FIFO for a seat's library list or the box's Seat defaults answers at once.
    #[test]
    fn a_fifo_in_a_tree_root_reads_does_not_block() {
        use super::super::safe_open::tests::{fifo, within};
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        std::fs::create_dir_all(steam_file(&home, "steamapps").parent().unwrap()).unwrap();
        fifo(&steam_file(&home, "steamapps"));
        let seat = me(temp.path());
        let h = home.clone();
        let merge = |_: &str| Some("changed".to_owned());
        let merged =
            within(move || merge_list(&h, ".local/share/Steam", "steamapps", &seat, merge).is_ok());
        assert_eq!(
            merged,
            Some(false),
            "a library list FIFO is refused at once"
        );
        fifo(&temp.path().join(DEFAULTS));
        let b = temp.path().to_path_buf();
        assert_eq!(
            within(move || writable(&b)),
            Some(false),
            "unreadable reads as read-only"
        );
    }
}
