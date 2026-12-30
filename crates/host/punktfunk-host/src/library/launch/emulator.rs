//! `launch.kind == "emulator"`: a catalog emulator this host found or installed, its command
//! rendered by hermir. The plugin names no program and no flag: only the emulator's catalog id,
//! the platform, the game file under a root it may reach and a libretro core. A flag is the
//! plugin choosing what the emulator loads, which is an `exec` template's to declare.

use super::*;
use crate::plugins::manifest::{param_ok, ParamKind, PluginManifest};

/// The arguments of an `emulator` entry, checked.
struct EmulatorArgs<'a> {
    emulator: &'a str,
    platform: &'a str,
    file: &'a Path,
    core: Option<&'a str>,
}

/// Each argument once and in its shape, and the file inside the roots of `manifest`, if given.
fn args<'a>(
    manifest: Option<&PluginManifest>,
    spec: &'a LaunchSpec,
) -> Result<EmulatorArgs<'a>, &'static str> {
    if !crate::emulators::in_catalog(&spec.value) {
        return Err("not an emulator in the catalog");
    }
    let (mut platform, mut file, mut core) = (None, None, None);
    for a in spec.args.iter().flatten() {
        let v = a.value.as_str();
        match a.name.as_str() {
            "platform" if platform.is_none() && param_ok(ParamKind::Id, v) => platform = Some(v),
            "file" if file.is_none() && param_ok(ParamKind::Path, v) => file = Some(Path::new(v)),
            "core" if core.is_none() && crate::emulators::valid_core(v) => core = Some(v),
            _ => return Err("an argument is unknown, repeated or malformed"),
        }
    }
    let (Some(platform), Some(file)) = (platform, file) else {
        return Err("`platform` and `file` are required");
    };
    if manifest.is_some_and(|m| !m.confines(file)) {
        return Err("the game file is outside the plugin's declared paths");
    }
    Ok(EmulatorArgs {
        emulator: &spec.value,
        platform,
        file,
        core,
    })
}

/// Whether `spec` would resolve, short of finding a copy: the publish routes' check.
pub fn spec_is_valid(manifest: &PluginManifest, spec: &LaunchSpec) -> Result<(), &'static str> {
    args(Some(manifest), spec).map(|_| ())
}

/// The command for `entry` from the emulator's best copy. `None`, with one warning naming the
/// reason, when an argument is wrong or this host has no copy. A Linux seat has no manifest: the
/// owner's host held the entry to its plugin's roots at publish, and the copy it reads is root's.
pub fn recipe(entry: &GameEntry) -> Option<ExecRecipe> {
    let spec = entry.launch.as_ref().filter(|s| s.kind == "emulator")?;
    let provider = entry.provider.as_deref()?;
    let manifest = if linux_seat() {
        None
    } else {
        Some(crate::plugins::manifest::for_provider(provider)?)
    };
    build(manifest.as_ref(), spec)
        .map_err(|reason| {
            tracing::warn!(
                provider,
                id = %entry.id,
                emulator = %spec.value,
                reason,
                "emulator launch: refusing the entry"
            );
        })
        .ok()
}

fn build(manifest: Option<&PluginManifest>, spec: &LaunchSpec) -> Result<ExecRecipe, String> {
    let a = args(manifest, spec)?;
    // A seat plays as its own user, and the owner's home is closed to it. hermir doesn't look.
    if manifest.is_none() && !a.file.exists() {
        return Err("this seat can't reach the game file".into());
    }
    let launch = crate::emulators::launch_spec(a.emulator, a.platform, a.file, a.core)
        .map_err(|e| e.to_string())?;
    // The launch downloads the core the entry names before it starts (`emulators::ensure_core`).
    if let (Some(core), None) = (&launch.missing_core, a.core) {
        return Err(format!("core {core} is not installed"));
    }
    // hermir's SDL hints for a copy that is no Flatpak; `env` sets them and execs the copy.
    let mut argv = Vec::new();
    if !launch.env.is_empty() {
        if cfg!(windows) {
            return Err("the command needs environment variables this launch can't set".into());
        }
        argv.push("env".to_string());
        argv.extend(launch.env.iter().map(|(k, v)| format!("{k}={v}")));
    }
    argv.extend(launch.argv());
    let mut argv = argv.into_iter();
    let program = argv.next().ok_or("the command is empty")?;
    Ok(ExecRecipe {
        program,
        args: argv.collect(),
        cwd: launch.cwd,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(args: &[(&str, &str)]) -> LaunchSpec {
        LaunchSpec {
            kind: "emulator".into(),
            value: "retroarch".into(),
            args: Some(
                args.iter()
                    .map(|(n, v)| LaunchArg {
                        name: (*n).into(),
                        value: (*v).into(),
                    })
                    .collect(),
            ),
        }
    }

    #[test]
    fn an_emulator_entry_names_a_catalog_emulator_and_a_file_it_may_reach() {
        let roms = crate::test_support::tempdir().unwrap();
        let manifest = PluginManifest {
            schema: 1,
            id: "rom-manager".into(),
            reads: vec![roms.path().to_string_lossy().into_owned()],
            ..Default::default()
        };
        let file = roms.path().join("snes/Chrono Trigger.sfc");
        let file = file.to_str().unwrap();
        let ok = |s: &LaunchSpec| spec_is_valid(&manifest, s);
        assert_eq!(ok(&spec(&[("platform", "snes"), ("file", file)])), Ok(()));
        assert_eq!(
            ok(&spec(&[
                ("platform", "snes"),
                ("file", file),
                ("core", "snes9x"),
            ])),
            Ok(())
        );
        // A flag would pick what the emulator loads: `-L` names a library.
        assert!(ok(&spec(&[
            ("platform", "snes"),
            ("file", file),
            ("extra", "--verbose"),
        ]))
        .is_err());
        assert!(ok(&spec(&[("platform", "snes")])).is_err());
        assert!(ok(&spec(&[("platform", "snes"), ("file", "/etc/passwd")])).is_err());
        assert!(ok(&spec(&[
            ("platform", "snes"),
            ("file", file),
            ("file", file)
        ]))
        .is_err());
        assert!(ok(&spec(&[("platform", "-x"), ("file", file)])).is_err());
        assert!(ok(&spec(&[
            ("platform", "snes"),
            ("file", file),
            ("core", "a/b")
        ]))
        .is_err());
        assert!(ok(&spec(&[
            ("platform", "snes"),
            ("file", file),
            ("exe", "/bin/sh")
        ]))
        .is_err());
        let mut unknown = spec(&[("platform", "snes"), ("file", file)]);
        unknown.value = "bash".into();
        assert!(ok(&unknown).is_err());
    }

    /// Without a manifest the shapes still hold, and a file the seat can't reach ends the launch
    /// before any copy is looked for.
    #[test]
    fn a_seat_keeps_the_shapes_and_refuses_a_file_it_cannot_reach() {
        let roms = crate::test_support::tempdir().unwrap();
        let gone = roms.path().join("snes/Chrono Trigger.sfc");
        let gone = gone.to_str().unwrap();
        let refused = build(None, &spec(&[("platform", "snes"), ("file", gone)])).unwrap_err();
        assert_eq!(refused, "this seat can't reach the game file");
        let mut unknown = spec(&[("platform", "snes"), ("file", gone)]);
        unknown.value = "bash".into();
        assert_eq!(
            build(None, &unknown).unwrap_err(),
            "not an emulator in the catalog"
        );
        let no_file = spec(&[("platform", "snes")]);
        assert!(args(None, &no_file).is_err());
    }

    /// The launch downloads the core its entry names, so the command may name an absent file.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_launch_may_name_a_core_that_is_not_there_yet() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = crate::test_support::tempdir().unwrap();
        let home = dir.path().to_str().unwrap();
        let test = "a_launch_may_name_a_core_that_is_not_there_yet";
        let vars = [("HOME", home), ("PATH", home)];
        if !crate::test_support::in_scratch_child_with(module_path!(), test, &vars) {
            return;
        }
        let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
        let (exe, game) = (home.join("retroarch"), home.join("game.iso"));
        std::fs::write(&exe, "").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(&game, "").unwrap();
        let game = game.to_str().unwrap();
        let named = spec(&[("platform", "psp"), ("file", game), ("core", "ppsspp")]);
        let args = build(None, &named).unwrap().args;
        assert!(args.iter().any(|a| a.ends_with("ppsspp_libretro.so")));
        let unnamed = spec(&[("platform", "psp"), ("file", game)]);
        assert_eq!(
            build(None, &unnamed).unwrap_err(),
            "core ppsspp is not installed"
        );
    }
}
