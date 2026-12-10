//! What the OS says about an open file, and about the volume that holds a path.

use std::fs::File;
use std::path::{Path, PathBuf};

/// Link-resolved path of the object `f` is open on. Confinement is re-run on that object, not
/// on a path that a rename after the open could retarget.
#[cfg(target_os = "linux")]
pub(crate) fn final_path_of(f: &File) -> Option<PathBuf> {
    use std::os::fd::AsRawFd as _;
    std::fs::read_link(format!("/proc/self/fd/{}", f.as_raw_fd())).ok()
}

/// The macOS form of the Linux [`final_path_of`]: `F_GETPATH`.
#[cfg(all(unix, not(target_os = "linux")))]
pub(crate) fn final_path_of(f: &File) -> Option<PathBuf> {
    use std::os::fd::AsRawFd as _;
    use std::os::unix::ffi::OsStrExt as _;
    let mut buf = [0u8; libc::PATH_MAX as usize];
    // SAFETY: the fd is a live open File and `buf` is the PATH_MAX-sized buffer F_GETPATH
    // requires; the kernel NUL-terminates what it writes.
    if unsafe { libc::fcntl(f.as_raw_fd(), libc::F_GETPATH, buf.as_mut_ptr()) } == -1 {
        return None;
    }
    let len = buf.iter().position(|&b| b == 0)?;
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(&buf[..len])))
}

/// The Windows form of the Linux [`final_path_of`]: `GetFinalPathNameByHandleW` in normalized
/// DOS form, which carries the same `\\?\` prefix `canonicalize` produces, so `starts_with`
/// matches.
#[cfg(windows)]
pub(crate) fn final_path_of(f: &File) -> Option<PathBuf> {
    use ::windows::Win32::Foundation::HANDLE;
    use ::windows::Win32::Storage::FileSystem::{
        GetFinalPathNameByHandleW, GETFINALPATHNAMEBYHANDLE_FLAGS,
    };
    use std::os::windows::ffi::OsStringExt as _;
    use std::os::windows::io::AsRawHandle as _;
    let mut buf = vec![0u16; 512];
    loop {
        // SAFETY: the handle is a live open File for the whole call, and `buf` is a valid
        // mutable u16 buffer of the length the API is told about.
        let n = unsafe {
            GetFinalPathNameByHandleW(
                HANDLE(f.as_raw_handle()),
                &mut buf,
                GETFINALPATHNAMEBYHANDLE_FLAGS(0), // FILE_NAME_NORMALIZED | VOLUME_NAME_DOS
            )
        } as usize;
        if n == 0 {
            return None;
        }
        if n < buf.len() {
            return Some(std::ffi::OsString::from_wide(&buf[..n]).into());
        }
        buf.resize(n + 1, 0); // n = required length (incl. NUL) when the buffer was too small
    }
}

/// Windows path spelling without the extended prefix, folded for comparison.
#[cfg(windows)]
pub(crate) fn windows_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    text.strip_prefix(r"\\?\")
        .unwrap_or(&text)
        .replace('/', "\\")
        .to_ascii_lowercase()
}

/// Path comparisons are case-insensitive on Windows only; elsewhere bytes rule.
#[cfg(windows)]
pub(crate) fn path_eq(a: &Path, b: &Path) -> bool {
    windows_path(a) == windows_path(b)
}

#[cfg(not(windows))]
pub(crate) fn path_eq(a: &Path, b: &Path) -> bool {
    a == b
}

/// `path` spelled as it resolves when that is another spelling (a junction, a subst drive, an
/// 8.3 name), else as given: a plain spelling keeps the key it was recorded under.
#[cfg(any(windows, test))]
pub(crate) fn real(path: &Path) -> PathBuf {
    match path.canonicalize() {
        Ok(canonical) if !path_eq(&canonical, path) => canonical,
        _ => path.to_path_buf(),
    }
}

/// Bytes the calling account may still write on the volume that holds `path`, when the OS
/// tells.
#[cfg(unix)]
pub(crate) fn free_bytes(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut s = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `c` is a NUL-terminated path that outlives the call, and `s` is writable storage
    // for one `statvfs`, which the call fills completely when it returns 0.
    if unsafe { libc::statvfs(c.as_ptr(), s.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: the call returned 0, so it initialised `s`.
    let s = unsafe { s.assume_init() };
    // The field widths differ by platform: a cast one needs is a no-op on another.
    #[allow(clippy::unnecessary_cast)]
    Some((s.f_bavail as u64).saturating_mul(s.f_frsize as u64))
}

/// The Windows form of the POSIX [`free_bytes`]: `GetDiskFreeSpaceExW`.
#[cfg(windows)]
pub(crate) fn free_bytes(path: &Path) -> Option<u64> {
    use ::windows::core::HSTRING;
    use ::windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let mut free: u64 = 0;
    // SAFETY: `HSTRING` is a valid path that outlives the call; `free` is a live local.
    // The API retains neither.
    unsafe {
        GetDiskFreeSpaceExW(
            &HSTRING::from(path.as_os_str()),
            Some(&mut free),
            None,
            None,
        )
    }
    .ok()?;
    Some(free)
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn free_bytes(_path: &Path) -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    /// A spelling that is already real stays as given; one through a link takes the real path.
    #[cfg(unix)]
    #[test]
    fn a_real_spelling_stays_and_a_linked_one_resolves() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().canonicalize().unwrap().join("t");
        std::fs::create_dir(&target).unwrap();
        assert_eq!(super::real(&target), target);
        let link = tmp.path().join("l");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert_eq!(super::real(&link), target);
        let gone = tmp.path().join("gone");
        assert_eq!(super::real(&gone), gone);
    }
}
