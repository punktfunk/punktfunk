//! `punktfunk-seats mount-share <check> <mount> <options> <source> <stage>`: mounts one of the
//! owner's folders for a seat, and checks the folder at the moment it mounts it.
//!
//! The mount lands on a stage: a root-only directory where a folder is mounted first. The seat's
//! unit then carries the stage into the seat with `BindPaths=`. The unit runs this helper as root
//! in PID 1's mount namespace before each start (`ExecStartPre=`,
//! [`super::libraries::unit_lines`]).
//!
//! The supervisor checks each folder by path when it writes the unit. A link or a rename on that
//! path afterwards would decide what the seat gets. So the helper opens `source` without
//! following a link on any part of the path, checks the folder it then holds ([`refusal`]),
//! clones it to a scratch mount point beside the stage, which only root can name, and runs
//! `mount --bind -o <options>` from there. The options carry the id mapping.
//!
//! - `owner=<uid>`: root opens the folder, and it must belong to that uid.
//! - `reader=<account>`: the account opens it with its own groups, so the account must be able to
//!   walk to the folder, read it and enter it.
//! - A seventh word, `<upper>`, makes the folder the lower layer of an overlay at `<stage>` that
//!   writes into `<upper>/upper`, or read-only where the kernel refuses that. A mounted stage stays.
//! - A Proton prefix has two layers in between, `<upper>/mask` above `<upper>/hide`
//!   ([`libraries::make_mask`]). Where the kernel refuses that overlay, the stage stays empty:
//!   the prefix is never shown without them.
//! - A case-folded folder is mounted from its copy ([`super::unfolded`]), or else read-only.

use super::libraries::IDMAP_FS;
use std::path::{Component, Path};

/// The verb of `punktfunk-seats` that runs the helper.
pub const VERB: &str = "mount-share";
/// Every name the verb answers to. `stage` was its first name: a drop-in that an earlier
/// version wrote calls it until that seat next starts.
pub const VERBS: [&str; 2] = [VERB, "stage"];
/// The verb that removes the copy [`super::unfolded`] made in an overlay's folder.
pub const DROP_COPY: &str = "drop-copy";
/// The verb that stages what lies beside a library's `steamapps` ([`super::library_folder`]):
/// `mount-beside owner=<uid> <steamapps> <stage>`.
pub const BESIDE: &str = "mount-beside";

/// Whom the folder answers to.
#[derive(Debug, PartialEq, Eq)]
enum Check {
    /// `owner=<uid>`: root opens it; it is that uid's.
    Owner(u32),
    /// `reader=<account>`: that account opens it.
    Reader(String),
}

fn parse(check: &str) -> Option<Check> {
    match check.split_once('=')? {
        ("owner", uid) => uid.parse().ok().map(Check::Owner),
        ("reader", account) if !account.is_empty() => Some(Check::Reader(account.to_owned())),
        _ => None,
    }
}

/// Why the folder the helper opened, owned by `uid` on a filesystem of `fstype`, may not be
/// mounted with `options` for `check`; `None` when it may.
fn refusal(check: &Check, options: &str, uid: u32, fstype: Option<&str>) -> Option<&'static str> {
    if matches!(check, Check::Owner(owner) if *owner != uid) {
        return Some("it isn't the owner's");
    }
    let idmapped = options.contains("X-mount.idmap=");
    if idmapped && !fstype.is_some_and(|t| IDMAP_FS.contains(&t)) {
        return Some("its filesystem can't take an idmapped mount");
    }
    None
}

/// Whether `upper` may hold an overlay's upper layer: a plain path in the seats' own folders,
/// with nothing overlayfs reads as a separator in its options.
pub(super) fn upper_ok(upper: &str) -> bool {
    let path = Path::new(upper);
    path.starts_with(Path::new(super::STATE_DIR).join("seats"))
        && path
            .components()
            .all(|c| matches!(c, Component::RootDir | Component::Normal(_)))
        && !upper.contains([',', ':', '\\'])
        && !upper.chars().any(char::is_whitespace)
}

/// The helper. The unit ignores its exit code: a folder not mounted leaves the seat an empty one.
#[cfg(target_os = "linux")]
pub fn run(
    check: &str,
    mount: &str,
    options: &str,
    source: &str,
    stage: &str,
    upper: Option<&str>,
) -> u8 {
    match linux::mount_checked(check, mount, options, source, stage, upper) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("seat stage: {source} not mounted: {error}");
            1
        }
    }
}

/// The helper of [`BESIDE`]. The unit ignores its exit code: a view not made is an empty folder.
#[cfg(target_os = "linux")]
pub fn run_beside(check: &str, steamapps: &str, stage: &str) -> u8 {
    match linux::mount_beside(check, Path::new(steamapps), stage) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("seat stage: what lies beside {steamapps} not mounted: {error}");
            1
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::super::{accounts, libraries, library_copy, safe_open, unfolded};
    use super::{parse, refusal, upper_ok, Check};
    use rustix::mount::UnmountFlags;
    use rustix::process::{Gid, Uid};
    use std::os::fd::OwnedFd;
    use std::path::Path;

    /// The folder at `source` mounted at `stage`, below an overlay into `upper` when given, or
    /// why not. The scratch goes either way.
    pub(super) fn mount_checked(
        check: &str,
        mount: &str,
        options: &str,
        source: &str,
        stage: &str,
        upper: Option<&str>,
    ) -> Result<(), String> {
        let check = parse(check).ok_or_else(|| format!("unknown check {check}"))?;
        if !Path::new(stage).starts_with(libraries::STAGE_ROOT) {
            return Err(format!("the stage lies outside {}", libraries::STAGE_ROOT));
        }
        let lower = format!("{stage}.lower");
        let target = match upper {
            None => stage,
            Some(upper) if upper_ok(upper) && upper_ok_stage(stage) => lower.as_str(),
            Some(upper) => return Err(format!("{upper} can't hold an overlay for {stage}")),
        };
        if upper.is_some() && mounted(stage) {
            return Ok(());
        }
        let mut folder = match &check {
            Check::Owner(_) => open_dir(Path::new(source)),
            Check::Reader(account) => open_as(&reader(account)?, Path::new(source)),
        }
        .map_err(|e| format!("open: {e}"))?;
        let uid = rustix::fs::fstat(&folder)
            .map_err(|e| format!("read its owner: {e}"))?
            .st_uid;
        // An overlay over a case-folded folder mounts and then can't read it, so without a copy the
        // folder is shown as it is.
        let mut layered = true;
        if let Some(upper) = upper
            && unfolded::folds(&folder).map_err(|e| format!("look for folded case: {e}"))?
        {
            let masked = Path::new(&format!("{upper}/{}", libraries::MASK)).is_dir();
            match unfolded::copy(Path::new(source), &folder, Path::new(upper), masked) {
                Ok(copy) => {
                    folder = open_dir(&copy).map_err(|e| format!("open its copy: {e}"))?;
                }
                Err(e) if masked => return Err(format!("copy it without folded case: {e}")),
                Err(e) => {
                    eprintln!("seat stage: {source} not copied without folded case: {e}");
                    layered = false;
                }
            }
        }
        let scratch = format!("{stage}.src");
        let mounted = clone_to(&folder, &scratch)
            .map_err(|e| format!("clone it: {e}"))
            .and_then(|()| {
                let fstype = libraries::fstype(Path::new(&scratch));
                if let Some(reason) = refusal(&check, options, uid, fstype.as_deref()) {
                    return Err(reason.to_owned());
                }
                let args = ["--bind", "-o", options, &scratch, target];
                super::super::run("mount", mount, &args)
                    .map(drop)
                    .map_err(|e| e.message)
            });
        let _ = rustix::mount::unmount(scratch.as_str(), UnmountFlags::DETACH);
        let _ = std::fs::remove_dir(&scratch);
        mounted?;
        match upper {
            Some(upper) if layered => overlay(mount, &lower, upper, stage),
            Some(_) => read_only(mount, &lower, stage),
            None => Ok(()),
        }
    }

    /// Runs [`super::BESIDE`]: [`fill_view`] for a stage that lies where stages do.
    pub(super) fn mount_beside(check: &str, steamapps: &Path, stage: &str) -> Result<(), String> {
        let Some(Check::Owner(owner)) = parse(check) else {
            return Err(format!("unknown check {check}"));
        };
        if !Path::new(stage).starts_with(libraries::STAGE_ROOT) {
            return Err(format!("the stage lies outside {}", libraries::STAGE_ROOT));
        }
        fill_view(owner, steamapps, stage)
    }

    /// A tmpfs at `stage` with each file and folder that lies beside `steamapps`, as the drive has
    /// it, and each link as it reads. A seat can't walk to the library folder itself, whose owner
    /// and mode the tmpfs takes. `steamapps` and the seats' folders stay out.
    ///
    /// Each is mounted on a name in the tmpfs, never on the drive: the owner couldn't rename or
    /// delete a folder that is a mount point in their own namespace.
    fn fill_view(owner: u32, steamapps: &Path, stage: &str) -> Result<(), String> {
        use rustix::fs::{fstat, openat, readlinkat, FileType, Mode, OFlags, CWD};
        use rustix::mount::{mount, mount_change, MountFlags, MountPropagationFlags};
        let (Some(library), Some(hidden)) = (steamapps.parent(), steamapps.file_name()) else {
            return Err("it lies in no folder".to_owned());
        };
        let folder = open_dir(library).map_err(|e| format!("open {}: {e}", library.display()))?;
        let hidden = hidden.to_string_lossy();
        let theirs = safe_open::dir_at(&folder, &hidden)
            .ok()
            .flatten()
            .and_then(|dir| fstat(&dir).ok())
            .is_some_and(|meta| meta.st_uid == owner);
        if !theirs {
            return Err("it isn't the owner's".to_owned());
        }
        let step = |what: &str, e: rustix::io::Errno| format!("{what}: {e}");
        let meta = fstat(&folder).map_err(|e| step("read the library folder", e))?;
        let options = format!(
            "mode={:o},uid={},gid={}",
            meta.st_mode & 0o777,
            meta.st_uid,
            meta.st_gid
        );
        let options = std::ffi::CString::new(options).map_err(|e| e.to_string())?;
        let flags = MountFlags::NOSUID | MountFlags::NODEV;
        mount("tmpfs", stage, "tmpfs", flags, options.as_c_str())
            .map_err(|e| step("mount a tmpfs", e))?;
        // What is mounted in it stays out of the namespaces that follow this one.
        mount_change(stage, MountPropagationFlags::PRIVATE)
            .map_err(|e| step("make the tmpfs private", e))?;
        let names = library_copy::names(&folder).map_err(|e| format!("list it: {e}"))?;
        for name in names {
            if name == hidden || name == crate::steam::SEAT_ROOTS {
                continue;
            }
            let at = format!("{stage}/{name}");
            let show = || -> std::io::Result<()> {
                let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
                let entry = openat(&folder, name.as_str(), flags, Mode::empty())?;
                match FileType::from_raw_mode(fstat(&entry)?.st_mode) {
                    FileType::Directory => std::fs::create_dir(&at)?,
                    FileType::RegularFile => std::fs::File::create(&at).map(drop)?,
                    FileType::Symlink => {
                        let target = readlinkat(&entry, "", Vec::new())?;
                        return Ok(rustix::fs::symlinkat(&target, CWD, &at)?);
                    }
                    _ => return Ok(()),
                }
                attach(&entry, &at)
            };
            if let Err(e) = show() {
                eprintln!("seat stage: {}/{name} not shown: {e}", library.display());
            }
        }
        Ok(())
    }

    /// An overlay at `stage`: `lower`, the layers of a prefix's mask above it where there is one,
    /// and `<upper>/upper` on top. Else `lower` itself, read-only, unless a mask must hide part of it.
    /// The last run's overlay lives on in the seat user's manager until it stops, up to logind's
    /// 10 s delay later; the kernel refuses the upper folder with `EBUSY` till then.
    fn overlay(mount: &str, lower: &str, upper: &str, stage: &str) -> Result<(), String> {
        let mask = format!("{upper}/{}", libraries::MASK);
        let masked = Path::new(&mask).is_dir();
        let hide = format!("{upper}/{}", libraries::HIDE);
        let lowers: &[&str] = if masked {
            &[&mask, &hide, lower]
        } else {
            &[lower]
        };
        let mut refused = rustix::io::Errno::BUSY;
        for _ in 0..30 {
            match overlay_once(lowers, upper, stage) {
                Ok(()) => return Ok(()),
                Err(e) if e == rustix::io::Errno::BUSY => refused = e,
                Err(e) => {
                    refused = e;
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        if masked {
            return Err(format!(
                "overlay refused, so the prefix stays hidden: {refused}"
            ));
        }
        eprintln!("seat stage: {stage} read-only, overlay refused: {refused}");
        read_only(mount, lower, stage)
    }

    /// `lower`, which is mounted read-only, at `stage`.
    fn read_only(mount: &str, lower: &str, stage: &str) -> Result<(), String> {
        let args = ["--bind", lower, stage];
        super::super::run("mount", mount, &args)
            .map(drop)
            .map_err(|e| e.message)
    }

    /// The overlay of `lowers`, the topmost first, and `<upper>/upper` at `stage`. The kernel takes
    /// 256 bytes for one option, less than three of these paths need, so each lower layer is named
    /// by its open handle.
    fn overlay_once(lowers: &[&str], upper: &str, stage: &str) -> rustix::io::Result<()> {
        use rustix::fs::{Mode, OFlags};
        use rustix::mount::{
            fsconfig_create, fsconfig_set_string, fsmount, fsopen, move_mount, FsMountFlags,
            FsOpenFlags, MountAttrFlags, MoveMountFlags,
        };
        use std::os::fd::AsRawFd as _;
        let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let layers = (lowers.iter())
            .map(|path| rustix::fs::open(*path, flags, Mode::empty()))
            .collect::<Result<Vec<_>, _>>()?;
        let names: Vec<String> = (layers.iter())
            .map(|layer| format!("/proc/self/fd/{}", layer.as_raw_fd()))
            .collect();
        let fs = fsopen("overlay", FsOpenFlags::FSOPEN_CLOEXEC)?;
        fsconfig_set_string(&fs, "lowerdir", names.join(":").as_str())?;
        fsconfig_set_string(&fs, "upperdir", format!("{upper}/upper").as_str())?;
        fsconfig_set_string(&fs, "workdir", format!("{upper}/work").as_str())?;
        fsconfig_create(&fs)?;
        let attrs = MountAttrFlags::MOUNT_ATTR_NOSUID | MountAttrFlags::MOUNT_ATTR_NODEV;
        let made = fsmount(&fs, FsMountFlags::FSMOUNT_CLOEXEC, attrs)?;
        let flags = MoveMountFlags::MOVE_MOUNT_F_EMPTY_PATH;
        move_mount(&made, "", rustix::fs::CWD, stage, flags)
    }

    /// Whether something is mounted at `path`: its device differs from its folder's.
    fn mounted(path: &str) -> bool {
        use std::os::unix::fs::MetadataExt as _;
        let dev = |p: &Path| std::fs::metadata(p).map(|m| m.dev()).ok();
        let path = Path::new(path);
        path.parent().is_some_and(|parent| dev(path) != dev(parent))
    }

    /// A stage whose name overlayfs can take in its options.
    fn upper_ok_stage(stage: &str) -> bool {
        !stage.contains([',', ':', '\\']) && !stage.chars().any(char::is_whitespace)
    }

    /// The folder at `path`, refused when any part of the path is a link.
    fn open_dir(path: &Path) -> std::io::Result<OwnedFd> {
        use rustix::fs::{Mode, OFlags, ResolveFlags, CWD};
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let resolve = ResolveFlags::NO_SYMLINKS;
        Ok(rustix::fs::openat2(
            CWD,
            path,
            flags,
            Mode::empty(),
            resolve,
        )?)
    }

    /// An account's ids, with the groups its login gets.
    struct Reader {
        uid: Uid,
        gid: Gid,
        groups: Vec<Gid>,
    }

    fn reader(account: &str) -> Result<Reader, String> {
        let found = accounts::lookup(account)
            .map_err(|e| e.message)?
            .ok_or_else(|| format!("no account {account}"))?;
        let ids =
            super::super::run("id_failed", "id", &["-G", "--", account]).map_err(|e| e.message)?;
        let groups = ids
            .split_whitespace()
            .map(|gid| gid.parse().map(Gid::from_raw))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("read the groups of {account}: {e}"))?;
        Ok(Reader {
            uid: Uid::from_raw(found.uid),
            gid: Gid::from_raw(found.gid),
            groups,
        })
    }

    /// [`open_dir`] as `reader`, who must search every folder on the way and read and enter the
    /// last at the instant the handle is taken. Only this thread changes ids, and its saved uid
    /// stays root's, so it takes root back after.
    fn open_as(reader: &Reader, path: &Path) -> std::io::Result<OwnedFd> {
        use rustix::fs::{Access, AtFlags};
        use rustix::thread::{set_thread_groups, set_thread_res_gid, set_thread_res_uid};
        let (gid, groups) = (rustix::process::getgid(), rustix::process::getgroups()?);
        set_thread_groups(&reader.groups)?;
        set_thread_res_gid(reader.gid, reader.gid, None::<Gid>)?;
        set_thread_res_uid(reader.uid, reader.uid, None::<Uid>)?;
        let opened = open_dir(path).and_then(|dir| {
            rustix::fs::accessat(&dir, ".", Access::EXEC_OK, AtFlags::empty())?;
            Ok(dir)
        });
        set_thread_res_uid(Uid::ROOT, Uid::ROOT, None::<Uid>)?;
        set_thread_res_gid(gid, gid, None::<Gid>)?;
        set_thread_groups(&groups)?;
        opened
    }

    /// A clone of `folder`'s mount, rooted at `folder`, attached at `scratch`. A scratch a killed
    /// run left mounted is detached first.
    fn clone_to(folder: &OwnedFd, scratch: &str) -> std::io::Result<()> {
        let _ = rustix::mount::unmount(scratch, UnmountFlags::DETACH);
        if let Err(e) = std::fs::create_dir(scratch)
            && e.kind() != std::io::ErrorKind::AlreadyExists
        {
            return Err(e);
        }
        attach(folder, scratch)
    }

    /// A clone of `entry`'s mount, rooted at `entry`, attached at `at`. Mounts below `entry` stay
    /// out, now and later: as a peer of the drive's mount the clone would get what the owner mounts
    /// there, and its unmount would take that from the owner too.
    fn attach(entry: &OwnedFd, at: &str) -> std::io::Result<()> {
        use rustix::mount::{
            mount_change, move_mount, open_tree, MountPropagationFlags, MoveMountFlags,
            OpenTreeFlags,
        };
        let flags = OpenTreeFlags::OPEN_TREE_CLONE
            | OpenTreeFlags::OPEN_TREE_CLOEXEC
            | OpenTreeFlags::AT_EMPTY_PATH;
        let tree = open_tree(entry, "", flags)?;
        let attach = MoveMountFlags::MOVE_MOUNT_F_EMPTY_PATH;
        move_mount(&tree, "", rustix::fs::CWD, at, attach)?;
        Ok(mount_change(at, MountPropagationFlags::PRIVATE)?)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::os::unix::fs::{symlink, PermissionsExt as _};

        fn chmod(path: &Path, mode: u32) {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        }

        /// A seat's prefix shows the game without the owner's profile or sign-ins. What the seat
        /// writes there stays with the seat. `TMPDIR` must not lie on an overlay itself.
        #[test]
        #[ignore = "needs root with CAP_SYS_ADMIN: mounts an overlay"]
        fn a_mounted_prefix_hides_the_owner_s_profile() {
            let temp = tempfile::tempdir().unwrap();
            let base = std::fs::canonicalize(temp.path()).unwrap();
            let (prefix, stage) = (base.join("prefix"), base.join("stage"));
            // As long as a real seat's: three such paths don't fit one mount option.
            let dir = base.join("overlay".repeat(12));
            let saves = prefix.join("pfx/drive_c/users/steamuser");
            for made in [&saves, &prefix.join("pfx/drive_c/Game"), &stage] {
                std::fs::create_dir_all(made).unwrap();
            }
            for own in ["pfx/user.reg", "pfx/.update-timestamp", "pfx/system.reg"] {
                std::fs::write(prefix.join(own), "owner").unwrap();
            }
            std::fs::write(saves.join("save"), "owner").unwrap();
            for made in ["upper", "work"] {
                std::fs::create_dir_all(dir.join(made)).unwrap();
            }
            let seat = accounts::Passwd {
                name: "s".into(),
                uid: 4321,
                gid: 4321,
                gecos: String::new(),
                home: base.clone(),
            };
            for _ in 0..2 {
                libraries::make_mask(&dir, &seat, &prefix, 0).unwrap();
            }
            let at = |p: &Path| p.to_str().unwrap().to_owned();
            overlay("mount", &at(&prefix), &at(&dir), &at(&stage)).unwrap();
            let seen = |path: &str| stage.join("pfx").join(path).exists();
            let shown = ["system.reg", "drive_c/Game", "creation_sync_guard"].map(seen);
            let hidden = [".update-timestamp", "drive_c/users/steamuser"].map(seen);
            let registry = std::fs::read_to_string(stage.join("pfx/user.reg")).unwrap();
            std::fs::write(stage.join("pfx/user.reg"), "seat").unwrap();
            std::fs::create_dir(stage.join("pfx/drive_c/users/steamuser")).unwrap();
            rustix::mount::unmount(&stage, UnmountFlags::DETACH).unwrap();
            assert_eq!((shown, hidden), ([true; 3], [false; 2]));
            assert!(registry.starts_with("WINE REGISTRY"), "{registry}");
            let owner = |path: std::path::PathBuf| std::fs::read_to_string(path).unwrap();
            assert_eq!(owner(prefix.join("pfx/user.reg")), "owner");
            assert_eq!(owner(saves.join("save")), "owner");
            assert_eq!(owner(dir.join("upper/pfx/user.reg")), "seat");
        }

        /// A view shows what lies beside `steamapps`, never `steamapps` or the seats' folders. A
        /// drive the owner mounts there later stays mounted when the view goes.
        #[test]
        #[ignore = "needs root with CAP_SYS_ADMIN: mounts a tmpfs"]
        fn a_mounted_view_shows_what_lies_beside_steamapps() {
            use rustix::mount::{mount, mount_change, MountFlags, MountPropagationFlags};
            let temp = tempfile::tempdir().unwrap();
            let base = std::fs::canonicalize(temp.path()).unwrap();
            let (library, stage) = (base.join("library"), base.join("stage"));
            for made in [&library, &stage] {
                std::fs::create_dir(made).unwrap();
            }
            let tmpfs = |at: &Path| mount("t", at, "tmpfs", MountFlags::empty(), None).unwrap();
            tmpfs(&library);
            mount_change(&library, MountPropagationFlags::SHARED).unwrap();
            for made in ["steamapps", crate::steam::SEAT_ROOTS, "roms/usb"] {
                std::fs::create_dir_all(library.join(made)).unwrap();
            }
            std::fs::write(library.join("roms/a"), "rom").unwrap();
            std::fs::write(library.join("file"), "file").unwrap();
            std::os::unix::fs::symlink("roms", library.join("link")).unwrap();
            let (steamapps, at) = (library.join("steamapps"), stage.to_str().unwrap());
            let stranger = fill_view(4321, &steamapps, at);
            let shown = fill_view(0, &steamapps, at);
            let mut names: Vec<_> = std::fs::read_dir(&stage)
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            let read = |path: &str| std::fs::read_to_string(stage.join(path)).unwrap_or_default();
            let texts = ["roms/a", "link/a", "file"].map(read);
            let usb = library.join("roms/usb");
            tmpfs(&usb);
            std::fs::write(usb.join("late"), "").unwrap();
            rustix::mount::unmount(&stage, UnmountFlags::DETACH).unwrap();
            let kept = usb.join("late").exists();
            rustix::mount::unmount(&library, UnmountFlags::DETACH).unwrap();
            assert!(stranger.is_err());
            assert_eq!(shown, Ok(()));
            assert_eq!(names, ["file", "link", "roms"]);
            assert_eq!(texts, ["rom", "rom", "file"]);
            assert!(kept, "the owner's later mount went with the view");
        }

        /// A drive the owner mounts inside a folder that is staged stays mounted when the stage
        /// goes, and doesn't show in the stage.
        #[test]
        #[ignore = "needs root with CAP_SYS_ADMIN: mounts a tmpfs"]
        fn a_mounted_stage_leaves_the_owner_s_later_drive() {
            use rustix::mount::{mount, mount_change, MountFlags, MountPropagationFlags};
            let temp = tempfile::tempdir().unwrap();
            let base = std::fs::canonicalize(temp.path()).unwrap();
            let [drive, stage] = ["drive", "stage"].map(|name| base.join(name));
            let tmpfs = |at: &Path| mount("t", at, "tmpfs", MountFlags::empty(), None).unwrap();
            // The stage's parent is shared too, as `/run` is.
            tmpfs(&base);
            for made in [&drive, &stage] {
                std::fs::create_dir(made).unwrap();
            }
            mount_change(&base, MountPropagationFlags::SHARED).unwrap();
            tmpfs(&drive);
            let inside = drive.join("steamapps/common");
            std::fs::create_dir_all(&inside).unwrap();
            let scratch = format!("{}.src", stage.display());
            let folder = open_dir(&drive.join("steamapps")).unwrap();
            clone_to(&folder, &scratch).unwrap();
            let args = ["--bind", &scratch, stage.to_str().unwrap()];
            super::super::super::run("mount", "mount", &args).unwrap();
            rustix::mount::unmount(scratch.as_str(), UnmountFlags::DETACH).unwrap();
            tmpfs(&inside);
            std::fs::write(inside.join("late"), "").unwrap();
            let shown = stage.join("common/late").exists();
            rustix::mount::unmount(&stage, UnmountFlags::DETACH).unwrap();
            let kept = inside.join("late").exists();
            rustix::mount::unmount(&base, UnmountFlags::DETACH).unwrap();
            assert!(kept, "the owner's later mount went with the stage");
            assert!(!shown);
        }

        /// A link anywhere on the path refuses it, the last part too; the folder it names opens.
        #[test]
        fn a_link_on_the_way_is_refused() {
            let temp = tempfile::tempdir().unwrap();
            let base = std::fs::canonicalize(temp.path()).unwrap();
            std::fs::create_dir_all(base.join("real/roms")).unwrap();
            symlink(base.join("real"), base.join("link")).unwrap();
            symlink(base.join("real/roms"), base.join("last")).unwrap();
            assert!(open_dir(&base.join("real/roms")).is_ok());
            for linked in ["link/roms", "last"] {
                let refused = open_dir(&base.join(linked)).unwrap_err();
                assert_eq!(refused.raw_os_error(), Some(libc::ELOOP), "{linked}");
            }
        }

        /// A folder that was swapped in on the path is judged as it is at the moment it is
        /// opened. A reader is refused when a closed folder now lies on the way. Root sees who owns
        /// the folder now. After each open the thread is root's again.
        #[test]
        fn a_swapped_folder_is_judged_as_it_is_when_opened() {
            if !rustix::process::geteuid().is_root() {
                return;
            }
            let temp = tempfile::tempdir().unwrap();
            let base = std::fs::canonicalize(temp.path()).unwrap();
            chmod(&base, 0o755);
            for dir in ["open/roms", "closed/roms"] {
                std::fs::create_dir_all(base.join(dir)).unwrap();
                chmod(&base.join(dir), 0o755);
            }
            chmod(&base.join("open"), 0o755);
            chmod(&base.join("closed"), 0o700);
            let nobody = Reader {
                uid: Uid::from_raw(65534),
                gid: Gid::from_raw(65534),
                groups: vec![Gid::from_raw(65534)],
            };
            let roms = base.join("open/roms");
            assert!(open_as(&nobody, &roms).is_ok());
            assert!(rustix::process::geteuid().is_root());

            std::fs::rename(base.join("open"), base.join("was-open")).unwrap();
            std::fs::rename(base.join("closed"), base.join("open")).unwrap();
            let refused = open_as(&nobody, &roms).unwrap_err();
            assert_eq!(refused.raw_os_error(), Some(libc::EACCES));
            assert!(rustix::process::geteuid().is_root());
            assert_eq!(rustix::process::getegid(), rustix::process::getgid());

            let uid = rustix::fs::fstat(open_dir(&roms).unwrap()).unwrap().st_uid;
            let owner = Check::Owner(65534);
            assert_eq!(refusal(&owner, "", uid, None), Some("it isn't the owner's"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The verb still answers to its first name, which older drop-ins call.
    #[test]
    fn the_verb_keeps_its_first_name() {
        assert_eq!(VERBS, ["mount-share", "stage"]);
    }

    #[test]
    fn a_check_names_an_owner_uid_or_a_reader_account() {
        assert_eq!(parse("owner=1000"), Some(Check::Owner(1000)));
        assert_eq!(parse("reader=enrico"), Some(Check::Reader("enrico".into())));
        for bad in ["owner=", "owner=me", "reader=", "owner", "writer=1000", ""] {
            assert_eq!(parse(bad), None, "{bad:?}");
        }
    }

    /// An overlay writes only into the seats' own folders, by a path overlayfs reads whole.
    #[test]
    fn an_overlay_s_upper_lies_in_the_seats_own_folders() {
        let ok = "/var/lib/punktfunk-seats/seats/0123456789abcdef0123456789abcdef/overlays/00aa";
        assert!(upper_ok(ok));
        for bad in [
            "/home/enrico/upper",
            "/var/lib/punktfunk-seats/trust/x",
            "/var/lib/punktfunk-seats/seats/../../../etc",
            "/var/lib/punktfunk-seats/seats/x,lowerdir=/",
            "/var/lib/punktfunk-seats/seats/x y",
            "var/lib/punktfunk-seats/seats/x",
        ] {
            assert!(!upper_ok(bad), "{bad}");
        }
    }

    /// A folder the owner check names must be that uid's; an idmap needs a filesystem that
    /// takes one, whoever opened it; a plain bind needs neither.
    #[test]
    fn a_folder_is_refused_for_the_owner_or_the_filesystem() {
        let idmap = "ro,nosuid,nodev,X-mount.idmap=u:1000:987:1 g:1000:956:1";
        let (owner, reader) = (Check::Owner(1000), Check::Reader("enrico".into()));
        let not_owner = Some("it isn't the owner's");
        let no_idmap = Some("its filesystem can't take an idmapped mount");
        assert_eq!(refusal(&owner, idmap, 1000, Some("btrfs")), None);
        assert_eq!(refusal(&owner, idmap, 1000, Some("ext4")), None);
        assert_eq!(refusal(&owner, idmap, 1001, Some("btrfs")), not_owner);
        assert_eq!(refusal(&owner, idmap, 0, Some("btrfs")), not_owner);
        assert_eq!(refusal(&owner, idmap, 1000, Some("exfat")), no_idmap);
        assert_eq!(refusal(&owner, idmap, 1000, None), no_idmap);
        assert_eq!(refusal(&reader, idmap, 0, Some("xfs")), None);
        assert_eq!(refusal(&reader, idmap, 0, Some("fuseblk")), no_idmap);
        let plain = "ro,nosuid,nodev";
        assert_eq!(refusal(&reader, plain, 0, Some("exfat")), None);
    }
}
