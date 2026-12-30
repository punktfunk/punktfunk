//! Resolve a library id or operator command into the per-OS line the host runs.
//!
//! Plugins enumerate only. This module owns the `kind` vocabulary, charset
//! validators, and resolvers. A client sends an entry id; the host holds the [`LaunchSpec`]
//! (design/library-scanner-plugins.md D1).
//!
//! Linux (`posix.rs`): the host runs the resolved shell command (nested gamescope
//! or live session). Windows (`windows.rs`): `launch_title` uses the signed-in
//! user of the host's WTS session. `plat` is whichever this build is.

use super::*;

#[cfg(not(windows))]
mod desktop;
#[cfg(not(windows))]
pub use desktop::valid_desktop_id;
mod emulator;
mod exec;
pub use emulator::spec_is_valid as emulator_spec_is_valid;
#[cfg(windows)]
pub(crate) use exec::win_quote;
pub use exec::{spec_is_valid as exec_spec_is_valid, ExecRecipe};
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use self::windows as plat;
#[cfg(not(windows))]
mod posix;
pub use self::plat::*;
#[cfg(not(windows))]
use self::posix as plat;

/// Display identity for a launched title.
#[derive(Clone, Debug, Default)]
pub struct GameRef {
    /// Store-qualified id (`steam:570`). `None` for a launch that names no title: a typed
    /// `apps.json` command, or a seat's home launch (`big_picture_launch`).
    pub id: Option<String>,
    pub store: Option<String>,
    /// Display title; never empty in the UI (falls back to id, then command).
    pub title: String,
}

/// Resolved once per session at the handshake ([`resolve_launch`]) and threaded
/// through the data plane.
pub struct LaunchTarget {
    pub game: GameRef,
    /// Launcher tile (design D4): no game-exit to detect; the lease stays untracked.
    /// See [`crate::gamelease::LeaseRequest::launcher`].
    pub launcher: bool,
    pub detect: DetectSpec,
    /// Linux: the host-run shell command. Windows: always `None`; spawn is by library id.
    pub command: Option<String>,
    /// Open this launch on an empty workspace of the streamed head, where the
    /// compositor can place it ([`crate::library::OnWindow::own_workspace`]).
    #[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "Linux places it"))]
    pub own_workspace: bool,
    /// The entry's own placement block, applied to the game's first window.
    /// `own_workspace` above is the workspace key already resolved against the
    /// host policy; the rest is read when that window appears.
    pub on_window: crate::library::OnWindow,
}

/// Steam Big Picture as a Big Picture tile launches it: what a seat profile's bare connect opens
/// when its home is `bigpicture`. A launcher, so no game exit ends the session.
#[cfg(not(windows))]
pub fn big_picture_launch() -> Option<LaunchTarget> {
    Some(LaunchTarget {
        game: GameRef {
            id: None,
            store: Some("steam".into()),
            title: "Steam Big Picture".into(),
        },
        launcher: true,
        detect: DetectSpec::default(),
        command: Some(posix::steam_ui_command("bigpicture")?),
        own_workspace: false,
        on_window: crate::library::OnWindow::default(),
    })
}

/// Steam as the box's Game Mode runs it: what a seat in Game Mode opens on a bare connect.
/// `-steamos3` puts "Switch to Desktop" in its power menu, which the seat answers itself.
#[cfg(target_os = "linux")]
pub fn game_mode_launch() -> Option<LaunchTarget> {
    let mut target = big_picture_launch()?;
    target.command = Some("steam -gamepadui -steamos3 steam://open/bigpicture".into());
    Some(target)
}

/// Map a store-qualified library id to a [`LaunchTarget`] from the library in `view`.
/// `None` = unknown or hidden id, a profile's own title off its seat host, or on Linux a title
/// with no runnable recipe.
///
/// Shared by both planes. Linux runs the command (nested gamescope or live
/// session). Windows has no nest: `launch_title` resolves the process later.
pub fn resolve_launch(view: &View, id: &str) -> Option<LaunchTarget> {
    if is_own_id(id) && !keeps_own_titles() {
        return None;
    }
    let entry = find_game_for(view, id)?;
    let game = GameRef {
        id: Some(entry.id.clone()),
        store: Some(entry.store.clone()),
        title: entry.title.clone(),
    };
    plat::launch_target(entry, game)
}

/// Whether `view`'s library has `id` and leaves it out by a hide, a source switch or a choice of
/// accounts, the box's or its profile's: the rules [`all_games_for`] applies, not what this host
/// can play. A profile's own title has no source; a hide holds it back.
pub fn held_back(view: &View, id: &str) -> bool {
    let held = Withheld::load(view);
    let hidden = held.hides(id);
    if is_own_id(id) {
        return hidden;
    }
    let catalog = catalog();
    let Some(e) = catalog.entries.iter().find(|e| has_library_id(e, id)) else {
        return false;
    };
    let other = held.accounts.standing(e.provider.as_deref(), &e.accounts);
    hidden
        || other.is_some()
        || source_id_for(e).is_some_and(|src| disabled_scanners(view).contains(src))
}

/// The refusal, as [`launch_refusal`] gives one, of a title this desktop can't start.
const NOT_ON_DESKTOP: (&str, &str) = (
    "launch_title_not_on_desktop",
    "Couldn't start that game — this desktop doesn't have its emulator, launcher or game files",
);

/// The message id and sentence a launch of `id` that [`resolve_launch`] found nothing for in
/// `view` is refused with. A host that reads the box's library tells a title held back in `view`
/// from one this desktop can't start, and names one that belongs to the owner's own launcher. Any
/// host does so for a profile's own title, which starts on its seat alone, and for a title its
/// own library lists in `view`; it says its library lacks any other. A title the profile's age
/// limit holds back says that first.
pub fn launch_refusal(view: &View, id: &str) -> (&'static str, &'static str) {
    let age = AgeLimit::load(view);
    if sorted_games_for(view)
        .iter()
        .any(|g| g.id == id && age.holds(g))
    {
        return (
            "launch_title_age_limit",
            "Couldn't start that game — it's outside this profile's age limit",
        );
    }
    let elsewhere = pf_paths::seat::box_library_dir().is_some() || is_own_id(id);
    let all = catalog();
    let mut rows = all.entries.iter().filter(|e| has_library_id(e, id));
    let listed = rows.clone().next().is_some();
    let theirs = rows.any(|e| (e.provider.as_deref()).is_some_and(|p| left_out(p, view.reach)));
    if (elsewhere || listed && !theirs) && !held_back(view, id) {
        if theirs {
            return (
                "launch_title_other_account",
                "Couldn't start that game — it comes from a launcher on another account of this \
                 PC. Add the game to this profile's library to play it here.",
            );
        }
        NOT_ON_DESKTOP
    } else {
        (
            "launch_title_not_in_library",
            "Couldn't start that game — it isn't in this host's library anymore",
        )
    }
}

/// Recipe for an `exec` entry, built from the owning plugin's manifest, or an `emulator` entry,
/// built by hermir. `None` for every other kind, so both OS resolvers try this first.
///
/// Lives here rather than in `command_for` / `windows_launch_for` because it needs `provider`
/// (stamped from `PUT /library/provider/{provider}`): the manifest that may be used is the one
/// belonging to the plugin that published the entry.
fn exec_recipe(entry: &GameEntry) -> Option<ExecRecipe> {
    exec::recipe(entry).or_else(|| emulator::recipe(entry))
}

/// Whether `cmd.exe` runs `cmdline` as `CreateProcess` would. A plugin's values may be in it, and
/// `cmd.exe` gives these characters a meaning of its own, some of them inside quotes too.
#[cfg(any(windows, test))]
fn reads_the_same_in_cmd(cmdline: &str) -> bool {
    !cmdline.contains("\\\"") && !cmdline.contains(['%', '&', '|', '<', '>', '^', '\r', '\n'])
}

// Per-kind launch values. Plugins supply the VALUE; the host builds the URI.
// Lives here so URI construction stays with launch (design D1). Unparseable
// or hostile → `None`, never a partial command.

/// Digits-only Steam appid, or a non-Steam shortcut's 64-bit gameid. Shared kind because
/// `rungameid` takes either. Both platform recipe maps use it.
pub(crate) fn valid_steam_appid(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit())
}

/// `steam_ui` values (design D4). Closed set, validated inbound and outbound
/// so a third value cannot sit in the library and resolve to nothing at launch.
pub(crate) fn valid_steam_ui(value: &str) -> bool {
    matches!(value, "bigpicture" | "desktop")
}

/// One AUMID half: non-empty, charset that cannot break `shell:AppsFolder\…`.
/// Load-bearing for `xbox`, whose Identity arrives from a plugin.
pub(crate) fn aumid_part(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub(crate) fn valid_aumid(value: &str) -> bool {
    value
        .split_once('!')
        .is_some_and(|(pfn, app)| aumid_part(pfn) && aumid_part(app))
}

/// Playnite GUID, interpolated into an explorer.exe URI: 8-4-4-4-12 hex + dashes.
pub(crate) fn valid_playnite_id(value: &str) -> bool {
    let groups = [8usize, 4, 4, 4, 12];
    let mut parts = value.split('-');
    for want in groups {
        match parts.next() {
            Some(p) if p.len() == want && p.bytes().all(|b| b.is_ascii_hexdigit()) => {}
            _ => return false,
        }
    }
    parts.next().is_none()
}

/// Epic URI from a `<namespace>:<catalogItemId>:<appName>` triple or a bare
/// `appName`. Charset-checked so the URI stays one argv token.
pub(crate) fn epic_launch_uri(value: &str) -> Option<String> {
    let ok = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    };
    let inner = match value.split(':').collect::<Vec<_>>().as_slice() {
        [ns, cat, app] if ok(ns) && ok(cat) && ok(app) => format!("{ns}%3A{cat}%3A{app}"),
        [app] if ok(app) => (*app).to_string(),
        _ => return None,
    };
    Some(format!(
        "com.epicgames.launcher://apps/{inner}?action=launch&silent=true"
    ))
}

/// `<runner>:<appName>` → `heroic://launch?…`, the link every OS's Heroic launch opens. `None`
/// for another runner, or an appName that would not stay one URI token (Epic/Amazon alnum, GOG
/// digits).
pub(crate) fn heroic_launch_uri(value: &str) -> Option<String> {
    let (runner, app) = value.split_once(':')?;
    if !matches!(runner, "legendary" | "gog" | "nile") {
        return None;
    }
    if app.is_empty()
        || !app
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return None;
    }
    Some(format!("heroic://launch?appName={app}&runner={runner}"))
}

/// Ubisoft Connect game id, interpolated into `uplay://launch/<id>/0`: digits only.
pub(crate) fn valid_uplay_id(value: &str) -> bool {
    !value.is_empty() && value.len() <= 16 && value.bytes().all(|b| b.is_ascii_digit())
}

/// Amazon Games product id (`amzn1.adg.product.<uuid>`), interpolated into
/// `amazon-games://play/<id>`: alphanumerics, `.`, `_`, `-`.
pub(crate) fn valid_amazon_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Battle.net launch code (`WTCG`, `Pro`, `wow_classic`), handed to the client as
/// `--exec="launch <code>"`: word characters, case kept — the client matches exactly.
pub(crate) fn valid_battlenet_code(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 32
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// EA app content id (`1026480`, `Origin.SFT.50.0000123`), interpolated into
/// `origin2://game/launch/?offerIds=<id>`: alphanumerics, `.`, `_`, `-`.
pub(crate) fn valid_ea_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Rockstar Games Launcher title id (`gta5`, `rdr2`): the host looks up the launcher and the
/// title's folder itself, so the plugin supplies only this word.
pub(crate) fn valid_rockstar_title(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 32
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// The title id a Rockstar uninstall entry names: `…\Launcher.exe" -uninstall=gta5` (or
/// `uninstall.exe`). Anything else is not a Rockstar title.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn rockstar_uninstall_title(uninstall: &str) -> Option<&str> {
    let lower = uninstall.to_ascii_lowercase();
    let exe = lower
        .find("launcher.exe")
        .or_else(|| lower.find("uninstall.exe"))?;
    let at = lower[exe..].rfind("uninstall=")? + exe + "uninstall=".len();
    let title = uninstall[at..].trim().trim_matches('"');
    valid_rockstar_title(title).then_some(title)
}

/// `gamebar` exe, spawned as one quoted argv element: drive-rooted, `.exe`, no quote or
/// control character. The shape only — Windows still runs it only if Game Bar lists it.
pub(crate) fn valid_gamebar_exe(value: &str) -> bool {
    let b = value.as_bytes();
    (8..=1024).contains(&b.len())
        && b[0].is_ascii_alphabetic()
        && &b[1..3] == b":\\"
        && value.to_ascii_lowercase().ends_with(".exe")
        && !value.chars().any(|c| c == '"' || c.is_control())
}

#[cfg_attr(not(windows), allow(unused_imports))]
pub(crate) use pf_paths::on_local_disk;

/// `launcher_ui` values this OS can open (design D4). One kind; a value names
/// a UI (`heroic` vs `heroic-console`; Windows `playnite` is Fullscreen).
///
/// Unknown *kind* is an unlaunchable tile; an unknown *value* drops that entry
/// from the reconcile, with its reason ([`super::validate_provider_payload`]).
/// Platform-gated so the entry drops inbound instead of failing at launch.
/// `command` is operator-only, so a plugin cannot publish a launcher without this kind.
///
/// Vocabulary: is `value` a launcher this OS knows? A miss is a plugin bug;
/// installing software will not fix it.
pub(crate) fn known_launcher_ui(value: &str) -> bool {
    plat::LAUNCHER_UI_STORES.contains(&value)
}

/// Environment: can this box open `value` *now*? Separate from
/// [`known_launcher_ui`]: unknown value is a plugin bug; known-but-missing
/// is an ordinary fact, so [`super::sanitize_launcher_entries`] drops only that
/// tile and the games still sync.
pub(crate) fn resolvable_launcher_ui(value: &str) -> bool {
    known_launcher_ui(value) && plat::launcher_ui_installed(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only a line `cmd.exe` can't read as more than one program goes through it.
    #[test]
    fn a_line_with_cmd_syntax_does_not_go_through_cmd() {
        assert!(reads_the_same_in_cmd(
            r#""D:\Games (x86)\Quail\Quail.exe" -windowed"#
        ));
        for line in [
            r#""D:\Quail.exe" & calc.exe"#,
            r#""D:\Quail.exe" "%ProgramData%\x""#,
            r#""D:\Quail.exe" "a\" & calc.exe""#,
            "\"D:\\Quail.exe\"\ncalc.exe",
        ] {
            assert!(!reads_the_same_in_cmd(line), "{line}");
        }
    }

    #[test]
    fn steam_ui_is_a_closed_two_value_enum() {
        assert!(valid_steam_ui("bigpicture"));
        assert!(valid_steam_ui("desktop"));
        assert!(!valid_steam_ui("gamepadui"));
        assert!(!valid_steam_ui(""));
        assert!(!valid_steam_ui("bigpicture; rm -rf ~"));
    }
    /// `xbox` is plugin-facing: Identity over the wire, host completes the PFN.
    /// Charset is load-bearing here; `aumid` is host-derived.
    #[test]
    fn xbox_value_is_identity_bang_appid_and_charset_guarded() {
        assert!(valid_aumid("Microsoft.Foo!Game"));
        assert!(valid_aumid("A_b-c.d!App"));
        assert!(!valid_aumid("Microsoft.Foo"));
        assert!(!valid_aumid("!Game"));
        assert!(!valid_aumid("Microsoft.Foo!"));
        assert!(!valid_aumid(""));
        assert!(!valid_aumid("Foo\"!Game"));
        assert!(!valid_aumid("Foo!Game\" & calc"));
        assert!(!valid_aumid("Foo\\..\\Bar!Game"));
        assert!(!valid_aumid("Foo Bar!Game"));
    }
    #[test]
    fn steam_appid_validation_accepts_appids_and_shortcut_gameids() {
        assert!(valid_steam_appid("570"));
        assert!(valid_steam_appid("10551828459745705984"));
        assert!(!valid_steam_appid(""));
        assert!(!valid_steam_appid("570; rm -rf ~"));
        assert!(!valid_steam_appid("-1"));
    }
    #[test]
    fn epic_launch_uri_triple_bare_and_guard() {
        assert_eq!(
            epic_launch_uri("fn:abc:Fortnite").as_deref(),
            Some("com.epicgames.launcher://apps/fn%3Aabc%3AFortnite?action=launch&silent=true")
        );
        assert_eq!(
            epic_launch_uri("Fortnite").as_deref(),
            Some("com.epicgames.launcher://apps/Fortnite?action=launch&silent=true")
        );
        assert!(epic_launch_uri("bad part:x:y").is_none());
        assert!(epic_launch_uri("Fortnite' ; touch x").is_none());
        assert!(epic_launch_uri("").is_none());
    }
    #[test]
    fn heroic_launch_uri_names_the_runner_and_guards() {
        assert_eq!(
            heroic_launch_uri("nile:amzn1.adg.product.abc-123").as_deref(),
            Some("heroic://launch?appName=amzn1.adg.product.abc-123&runner=nile")
        );
        for bad in [
            "sideload:x",
            "legendary:bad name",
            "gog:1&runner=legendary",
            "gog:1\" & calc",
            "gog:",
            "Quail",
        ] {
            assert!(heroic_launch_uri(bad).is_none(), "{bad}");
        }
    }
    #[test]
    fn rockstar_uninstall_entries_name_their_title() {
        let t = rockstar_uninstall_title;
        assert_eq!(
            t(r#""C:\Program Files\Rockstar Games\Launcher\uninstall.exe" -uninstall=gta5"#),
            Some("gta5")
        );
        assert_eq!(
            t(r#""D:\Rockstar\Launcher\Launcher.exe" -enableFullMode -uninstall=rdr2_gen9"#),
            Some("rdr2_gen9")
        );
        assert_eq!(t(r#""C:\Other\setup.exe" -uninstall=gta5"#), None);
        assert_eq!(t(r#""C:\R\uninstall.exe" -uninstall=gta5 & calc"#), None);
        assert_eq!(t(r#""C:\R\Launcher.exe" /S"#), None);
    }

    #[test]
    fn store_ids_are_charset_guarded() {
        assert!(valid_uplay_id("5595"));
        assert!(!valid_uplay_id(""));
        assert!(!valid_uplay_id("5595/0"));
        assert!(valid_amazon_id(
            "amzn1.adg.product.1f2a3b4c-5d6e-7f80-9a1b-2c3d4e5f6a7b"
        ));
        assert!(!valid_amazon_id("amzn1.adg.product.x\" & calc"));
        assert!(!valid_amazon_id(""));
        assert!(valid_battlenet_code("WTCG"));
        assert!(valid_battlenet_code("wow_classic"));
        assert!(!valid_battlenet_code("Pro\" & calc"));
        assert!(!valid_battlenet_code(""));
        assert!(valid_ea_id("1026480"));
        assert!(valid_ea_id("Origin.SFT.50.0000123"));
        assert!(!valid_ea_id("1026480&autoDownload=1"));
        assert!(!valid_ea_id(""));
        assert!(valid_rockstar_title("gta5_gen9"));
        assert!(!valid_rockstar_title("gta5\" -x"));
        assert!(!valid_rockstar_title(""));
        assert!(valid_gamebar_exe(r"D:\Games\Jürgen's Game\game.EXE"));
        assert!(!valid_gamebar_exe(r"\\server\share\game.exe"));
        assert!(!valid_gamebar_exe(r#"C:\Games\x.exe" --flag"#));
        assert!(!valid_gamebar_exe(r"C:\Games\x.bat"));
        assert!(!valid_gamebar_exe("C:\\Games\\a\nb.exe"));
        assert!(!valid_gamebar_exe(r"C:\.exe"));
        assert!(!valid_gamebar_exe("game.exe"));
    }

    #[test]
    fn launcher_ui_refuses_the_empty_and_the_hostile_value() {
        assert!(!known_launcher_ui(""));
        assert!(!known_launcher_ui("lutris; rm -rf ~"));
        assert!(!resolvable_launcher_ui(""));
        assert!(!resolvable_launcher_ui("lutris; rm -rf ~"));
    }
}
