//! Closes the folder around each of the owner's `steamapps` to a made seat.
//!
//! A seat writes in `steamapps`, and in its own folder beside it, through idmapped `nosuid`
//! mounts. What it makes there is the owner's on disk, and the drive's own mount is not `nosuid`:
//! a set-user-ID file run by its path on the drive runs as the owner. So a seat's user reaches
//! neither folder by a path on the drive, whichever mount shows it and whatever starts the
//! process:
//!
//! - The library folder's ACL denies the seat's user ([`deny`]). No mount shows a seat that folder
//!   as its own, so a seat can't take the entry back. `steamapps` can't hold the entry: there
//!   the seat counts as the owner.
//! - [`steam::SEAT_ROOTS`] is `0700` ([`close_seat_roots`]).
//! - What lies beside `steamapps` reaches the seat through a view ([`Folder::view`]).
//!
//! ZFS keeps no ACL until its `acltype` is set. There only the seat's units hide `steamapps`.

use super::libraries::{fstype, key, listed_in, unit_safe, IDMAP_FS};
use super::{accounts, run, safe_open, session, LinuxBackend, SeatAccount};
use crate::backend::BackendError;
use crate::model::{Ledger, Seat};
use crate::steam;
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

/// A library folder of the owner's that takes a seat's writes, or once took them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Folder {
    /// Canonical, as is `steamapps`.
    pub path: PathBuf,
    pub steamapps: PathBuf,
    /// The folder's ACL keeps the seat's user out.
    pub denied: bool,
    /// The seat sees what lies beside `steamapps` through a stage ([`Self::stage_key`]) that
    /// [`super::mount_share::BESIDE`] fills.
    pub view: bool,
}

impl Folder {
    /// The name of the view's stage.
    pub fn stage_key(&self) -> String {
        format!("{}.beside", key(&self.steamapps))
    }
}

/// The library folders at `paths`, each once. A library that a seat is refused is here too: a
/// seat can bring that about, and an earlier start may have shown it.
pub(super) fn folders(
    paths: &[String],
    owner: u32,
    fstype: impl Fn(&Path) -> Option<String>,
) -> Vec<Folder> {
    let mut out: Vec<Folder> = Vec::new();
    for path in paths {
        let Ok(steamapps) = std::fs::canonicalize(Path::new(path).join("steamapps")) else {
            continue;
        };
        let owned = std::fs::metadata(&steamapps).is_ok_and(|m| m.is_dir() && m.uid() == owner);
        let idmapped = || fstype(&steamapps).is_some_and(|t| IDMAP_FS.contains(&t.as_str()));
        let known = out.iter().any(|f| f.steamapps == steamapps);
        let Some(parent) = steamapps.parent().filter(|p| p.parent().is_some()) else {
            continue;
        };
        if known || !owned || !steamapps.to_str().is_some_and(unit_safe) || !idmapped() {
            continue;
        }
        out.push(Folder {
            path: parent.to_path_buf(),
            steamapps,
            denied: false,
            view: false,
        });
    }
    out
}

/// Closes each of `folders`, whose libraries are `owner`'s, to the seats' `users`.
pub(super) fn close(folders: &mut [Folder], owner: u32, users: &[u32]) {
    for folder in folders {
        let library = folder.path.display();
        if let Err(error) = close_seat_roots(&folder.path, owner) {
            tracing::warn!(%library, %error, "seats' folders on the library's drive not closed");
        }
        match users.iter().try_for_each(|uid| deny(&folder.path, *uid)) {
            Ok(()) => folder.denied = true,
            Err(error) => {
                tracing::warn!(%library, %error, "library folder not closed to seats")
            }
        }
    }
}

/// Makes [`steam::SEAT_ROOTS`] in `library` `0700`, so only the owner and root walk to the seats'
/// folders. `false` when it isn't there or isn't a folder of `owner`'s; a link is an error.
pub(super) fn close_seat_roots(library: &Path, owner: u32) -> std::io::Result<bool> {
    use rustix::fs::{fchmod, fstat, Mode};
    let Some(seats) = safe_open::dir_at(safe_open::dir(library)?, steam::SEAT_ROOTS)? else {
        return Ok(false);
    };
    if fstat(&seats)?.st_uid != owner {
        return Ok(false);
    }
    fchmod(&seats, Mode::RWXU)?;
    Ok(true)
}

/// Takes from `library`'s ACL what lets the user `uid` in. `-n` keeps the mask, which bounds
/// what the owner's own entries grant.
fn deny(library: &Path, uid: u32) -> Result<(), BackendError> {
    acl(library, "-m", &format!("u:{uid}:---"))
}

/// Takes the entry of [`deny`] back from each library the Steam at `steam_root` lists, once the
/// user `uid` is gone: the next account may get the same uid.
pub(super) fn forget_user(steam_root: &Path, uid: u32) {
    let Some((owner, paths)) = listed_in(steam_root) else {
        return;
    };
    for folder in folders(&paths, owner.0, fstype) {
        if let Err(error) = acl(&folder.path, "-x", &format!("u:{uid}")) {
            let library = folder.path.display();
            tracing::info!(%library, %error, "deleted seat's entry left on the library folder");
        }
    }
}

fn acl(library: &Path, change: &str, entry: &str) -> Result<(), BackendError> {
    let dir = safe_open::dir(library)
        .map_err(|e| super::err("library_acl", format!("open {}: {e}", library.display())))?;
    let at = format!("/proc/{}/fd/{}", std::process::id(), dir.as_raw_fd());
    run("library_acl", "setfacl", &["-n", change, entry, &at]).map(drop)
}

impl LinuxBackend {
    /// Closes the owner's libraries to every made seat that is down, at supervisor start. A seat
    /// that runs keeps its way to what lies beside `steamapps` until its next start, which gives
    /// it the view.
    pub fn close_libraries(&self, ledger: &Ledger) {
        let Some((owner, paths)) = self.steam_source().and_then(|s| listed_in(&s.root)) else {
            return;
        };
        let down = |seat: &&Seat| {
            SeatAccount::of(&seat.kind).made()
                && session::state(&seat.account).is_ok_and(|state| !state.live())
        };
        let users: Vec<u32> = (ledger.seats.iter().filter(down))
            .filter_map(|seat| Some(accounts::lookup(&seat.account).ok()??.uid))
            .collect();
        close(&mut folders(&paths, owner.0, fstype), owner.0, &users);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{chown, symlink, PermissionsExt as _};
    use std::process::Command;

    /// Below 65536, so the chown works where a container maps only those ids.
    const OWNER: u32 = 59_981;
    const SEAT: u32 = 59_982;

    fn btrfs(_: &Path) -> Option<String> {
        Some("btrfs".into())
    }

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    /// A library is listed once, and one whose `downloading` is a file is listed too.
    #[test]
    fn a_library_the_seat_is_refused_is_listed_too() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let uid = std::fs::metadata(&root).unwrap().uid();
        for library in ["one", "two"] {
            std::fs::create_dir_all(root.join(library).join("steamapps")).unwrap();
        }
        std::fs::write(root.join("two/steamapps/downloading"), "").unwrap();
        symlink(root.join("one"), root.join("alias")).unwrap();
        let paths =
            ["one", "alias", "two", "gone"].map(|p| root.join(p).to_string_lossy().into_owned());
        let found = folders(&paths, uid, btrfs);
        let at: Vec<_> = found.iter().map(|f| f.path.clone()).collect();
        assert_eq!(at, [root.join("one"), root.join("two")]);
        assert!(folders(&paths, uid + 1, btrfs).is_empty());
        assert!(folders(&paths, uid, |_| Some("exfat".into())).is_empty());
    }

    /// The seats' folder closes whatever mode it had. A link in its place is refused, and what it
    /// names keeps its mode.
    #[test]
    fn the_seats_folder_is_closed_and_a_link_there_is_not_followed() {
        let temp = tempfile::tempdir().unwrap();
        let library = temp.path();
        let uid = std::fs::metadata(library).unwrap().uid();
        assert!(!close_seat_roots(library, uid).unwrap());
        let seats = library.join(steam::SEAT_ROOTS);
        std::fs::create_dir(&seats).unwrap();
        std::fs::set_permissions(&seats, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(!close_seat_roots(library, uid + 1).unwrap());
        assert_eq!(mode(&seats), 0o755);
        assert!(close_seat_roots(library, uid).unwrap());
        assert_eq!(mode(&seats), 0o700);

        let (other, linked) = (library.join("other"), library.join("linked"));
        for dir in [&other, &linked] {
            std::fs::create_dir(dir).unwrap();
        }
        std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o755)).unwrap();
        symlink(&other, linked.join(steam::SEAT_ROOTS)).unwrap();
        assert!(close_seat_roots(&linked, uid).is_err());
        assert_eq!(mode(&other), 0o755);
    }

    /// The attack this module is for: a set-user-ID file of the owner's in either folder a seat
    /// writes. Once the folder is closed, the seat's user can't reach it by its path on the drive,
    /// so it can't run it either; the owner still can, and so can the seat's user after
    /// [`forget_user`]'s entry is gone. The check reads the file rather than running it: a CI
    /// temp directory is often `noexec`, and no access at all is the stronger claim.
    #[test]
    #[ignore = "needs root and setfacl: hands files to an owner, reads them as a seat's user"]
    fn a_closed_library_keeps_the_seat_s_user_from_the_owner_s_files() {
        let temp = tempfile::tempdir().unwrap();
        let library = std::fs::canonicalize(temp.path()).unwrap().join("library");
        let seats = library.join(steam::SEAT_ROOTS);
        let planted = [library.join("steamapps/x"), seats.join("id/x")];
        for file in &planted {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "owner's set-user-ID binary").unwrap();
        }
        for path in [
            &library,
            &library.join("steamapps"),
            &seats,
            &seats.join("id"),
        ] {
            chown(path, Some(OWNER), Some(OWNER)).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        for file in &planted {
            chown(file, Some(OWNER), Some(OWNER)).unwrap();
            std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o4755)).unwrap();
        }
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        // POSIX ACLs need a filesystem that keeps them. A CI temp directory can be a tmpfs that
        // doesn't, and the product falls back there too (a ZFS dataset with acltype=off). Skip,
        // rather than fail, where an ACL won't take.
        if acl(&library, "-m", &format!("u:{SEAT}:r-x")).is_err() {
            eprintln!("skipped: {} keeps no POSIX ACL", library.display());
            return;
        }
        acl(&library, "-x", &format!("u:{SEAT}")).expect("undo the probe");
        // Whether a process with `uid` can read the file by its path on the drive. No access at
        // all is a stronger claim than can't-run, and it needs no exec of a planted binary.
        let reaches = |uid: u32, file: &Path| {
            let uid = uid.to_string();
            let args = ["--reuid", &uid, "--regid", &uid, "--clear-groups", "cat"];
            Command::new("setpriv")
                .args(args)
                .arg(file)
                .output()
                .unwrap()
                .status
                .success()
        };
        assert!(
            planted.iter().all(|file| reaches(SEAT, file)),
            "readable to begin with"
        );

        let paths = [library.to_string_lossy().into_owned()];
        let mut found = folders(&paths, OWNER, btrfs);
        close(&mut found, OWNER, &[SEAT]);
        assert!(found[0].denied);
        assert_eq!(mode(&seats), 0o700);
        assert!(!planted.iter().any(|file| reaches(SEAT, file)));
        assert!(planted.iter().all(|file| reaches(OWNER, file)));
        assert!(
            reaches(SEAT + 1, &planted[0]),
            "another account keeps its access"
        );

        acl(&library, "-x", &format!("u:{SEAT}")).unwrap();
        assert!(reaches(SEAT, &planted[0]) && !reaches(SEAT, &planted[1]));
    }
}
