//! Where a file a device sends lands on this host: the Downloads folder of the person whose
//! desktop is streamed, written as that person.
//!
//! A Linux or Mac host already runs as them, a seat's host as the seat's account. A Windows
//! host is SYSTEM, so it asks for the folder with the token of the user signed in on its own
//! session and writes on a thread that impersonates them. With nobody signed in there is no
//! folder, and a send is refused.

use std::path::PathBuf;

/// How a sent file reaches that person. The folder and the user are looked up for each file,
/// so the account that signs in during a session gets its own.
pub(super) fn desk() -> pf_clipboard::receive::Desk {
    pf_clipboard::receive::Desk::new(|job| {
        let Some(dir) = downloads() else {
            return false;
        };
        crate::plugin_host::plugins::as_desk_user(|| job(&dir)).is_ok()
    })
}

/// The Downloads folder of the desktop's user, wherever they keep it.
#[cfg(windows)]
fn downloads() -> Option<PathBuf> {
    crate::windows::interactive::session_user_downloads()
}

/// `~/Downloads`, or on Linux the folder `user-dirs.dirs` names.
#[cfg(not(windows))]
fn downloads() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    #[cfg(target_os = "linux")]
    {
        let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
        let config = config.filter(|c| c.is_absolute());
        let config = config.unwrap_or_else(|| home.join(".config"));
        let listed = std::fs::read_to_string(config.join("user-dirs.dirs")).ok();
        if let Some(dir) = listed.and_then(|text| xdg_download_dir(&text, &home)) {
            return Some(dir);
        }
    }
    Some(home.join("Downloads"))
}

/// `XDG_DOWNLOAD_DIR` in the text of a `user-dirs.dirs`, for a user whose home is `home`.
/// `None` when the file sets none, a relative one, or the home folder itself, which is how a
/// person turns the folder off.
#[cfg(any(target_os = "linux", all(test, unix)))]
fn xdg_download_dir(user_dirs: &str, home: &std::path::Path) -> Option<PathBuf> {
    let set = |line: &str| {
        line.trim()
            .strip_prefix("XDG_DOWNLOAD_DIR=")
            .map(str::to_owned)
    };
    let value = user_dirs.lines().filter_map(set).next_back()?;
    let value = value.trim().trim_matches('"');
    let dir = match value.strip_prefix("$HOME") {
        Some(below) => home.join(below.trim_start_matches('/')),
        None => PathBuf::from(value),
    };
    (dir.is_absolute() && dir != home).then_some(dir)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn the_download_folder_is_read_from_user_dirs() {
        let home = Path::new("/home/ada");
        let dir = |text: &str| xdg_download_dir(text, home);
        let german = "# comment\nXDG_DESKTOP_DIR=\"$HOME/Schreibtisch\"\nXDG_DOWNLOAD_DIR=\"$HOME/Downloads neu\"\n";
        assert_eq!(dir(german), Some(home.join("Downloads neu")));
        assert_eq!(
            dir("XDG_DOWNLOAD_DIR=\"/data/in\""),
            Some("/data/in".into())
        );
        assert_eq!(
            dir("  XDG_DOWNLOAD_DIR=\"$HOME/a\"\nXDG_DOWNLOAD_DIR=\"$HOME/b\""),
            Some(home.join("b"))
        );
        // Turned off, unset, commented out or relative: the caller falls back to `~/Downloads`.
        for none in [
            "XDG_DOWNLOAD_DIR=\"$HOME/\"",
            "XDG_DOWNLOAD_DIR=\"$HOME\"",
            "XDG_MUSIC_DIR=\"$HOME/Music\"",
            "#XDG_DOWNLOAD_DIR=\"$HOME/x\"",
            "XDG_DOWNLOAD_DIR=\"relative\"",
            "",
        ] {
            assert_eq!(dir(none), None, "{none:?}");
        }
    }
}
