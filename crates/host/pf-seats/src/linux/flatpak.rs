//! Box-wide Flatpak apps: one `--system` install that every account on the box runs. Each
//! account has its own `~/.var/app/<id>`, so every seat keeps its own emulator config and saves.
//!
//! The id is checked before it gets here ([`crate::ipc::valid_flatpak_id`]).

use super::{output, run, run_named};
use crate::backend::BackendError;

const FLATHUB: &str = "https://dl.flathub.org/repo/flathub.flatpakrepo";
const CODE: &str = "flatpak_failed";

/// A Flatpak change in a unit of its own. Flatpak runs its triggers and an app's extra data in
/// `bwrap`, which as root needs `CAP_SYS_ADMIN`, and this daemon's unit has no such capability.
/// A failure names the `flatpak` command, whose words a person reads beside the emulator.
fn change(args: &[&str]) -> Result<String, BackendError> {
    let mut argv = vec!["--quiet", "--wait", "--pipe", "--collect", "flatpak"];
    argv.extend(args);
    let named = format!("flatpak {}", args.first().unwrap_or(&""));
    run_named(CODE, &named, "systemd-run", &argv)
}

/// Installs the app `id` from Flathub, or updates it when it is there, adding the remote first if
/// the box lacks it, and answers the version it reports. `--app` refuses an id that names a
/// runtime, as [`remove`] does.
pub(super) fn install(id: &str) -> Result<Option<String>, BackendError> {
    change(&[
        "remote-add",
        "--system",
        "--if-not-exists",
        "flathub",
        FLATHUB,
    ])?;
    change(&[
        "install",
        "--system",
        "--app",
        "--or-update",
        "-y",
        "--noninteractive",
        "flathub",
        id,
    ])?;
    let columns = "--columns=application,version";
    let list = run(CODE, "flatpak", &["list", "--system", "--app", columns]);
    Ok(list.ok().and_then(|list| version(&list, id)))
}

/// Uninstalls the app `id`; one that is already gone counts as removed, so the caller's record of
/// it goes too. `--app` leaves a runtime of that name installed: the owner's account can ask for
/// any id, and the other accounts' apps run on the runtimes. Every account's `~/.var/app/<id>`
/// stays. `--delete-data` would only touch root's, and fails: it needs a session bus.
pub(super) fn remove(id: &str) -> Result<(), BackendError> {
    let removed = change(&[
        "uninstall",
        "--system",
        "--app",
        "-y",
        "--noninteractive",
        id,
    ]);
    let gone = || output("flatpak", &["info", "--system", id]).is_ok_and(|o| !o.status.success());
    match removed {
        Err(_) if gone() => Ok(()),
        removed => removed.map(drop),
    }
}

/// `id`'s version in a `flatpak list` of applications and versions, when it has one. A list has
/// no labels: `flatpak info` prints its own in the system's language.
fn version(list: &str, id: &str) -> Option<String> {
    let mut rows = list.lines().filter_map(|line| line.split_once('\t'));
    rows.find(|(app, _)| app.trim() == id)
        .map(|(_, v)| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

#[cfg(test)]
mod tests {
    use super::super::fake;

    #[test]
    fn a_removal_names_an_app_so_a_runtime_stays() {
        let _machine = fake::install(|_, _| (0, String::new()));
        super::remove("net.pcsx2.PCSX2").unwrap();
        assert_eq!(
            fake::calls(),
            ["systemd-run --quiet --wait --pipe --collect \
              flatpak uninstall --system --app -y --noninteractive net.pcsx2.PCSX2"]
        );
    }

    /// `flatpak info` is what tells an app that is gone from an uninstall that failed.
    #[test]
    fn an_app_that_is_already_gone_counts_as_removed() {
        let gone = fake::install(|_, _| (1, String::new()));
        super::remove("org.ppsspp.PPSSPP").unwrap();
        drop(gone);
        let _stays = fake::install(|program, _| (i32::from(program != "flatpak"), String::new()));
        let error = super::remove("org.ppsspp.PPSSPP").unwrap_err();
        assert!(error.message.starts_with("flatpak uninstall: "));
    }

    #[test]
    fn an_install_names_an_app_so_a_runtime_is_refused() {
        let _machine = fake::install(|_, _| (0, String::new()));
        super::install("net.pcsx2.PCSX2").unwrap();
        assert_eq!(
            fake::calls()[1],
            "systemd-run --quiet --wait --pipe --collect \
             flatpak install --system --app --or-update -y --noninteractive flathub net.pcsx2.PCSX2"
        );
    }

    #[test]
    fn the_version_is_the_app_s_own_row() {
        let list = "net.pcsx2.PCSX2\tv2.2.0\norg.ppsspp.PPSSPP\t\n";
        assert_eq!(
            super::version(list, "net.pcsx2.PCSX2").as_deref(),
            Some("v2.2.0")
        );
        assert_eq!(super::version(list, "org.ppsspp.PPSSPP"), None);
        assert_eq!(super::version(list, "net.pcsx2"), None);
    }
}
