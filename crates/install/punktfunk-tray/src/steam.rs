//! `punktfunk-tray --steam <steam.exe> [args…]`: what the PC's shared Steam shortcuts start while
//! seats are on. On a seat's account it starts that seat's own copy, which
//! `HKCU\Software\Punktfunk\SeatSteam` names as `Exe`. The seat supervisor writes that key and the
//! seat can only read it. On any other account it starts `<steam.exe>` as the shortcut did.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Command;
use winreg::enums::HKEY_CURRENT_USER;
use winreg::RegKey;

/// The seat's copy, when this account is a seat's.
fn seat_steam() -> Option<PathBuf> {
    let key = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Punktfunk\SeatSteam")
        .ok()?;
    let exe = PathBuf::from(key.get_value::<String, _>("Exe").ok()?);
    exe.is_file().then_some(exe)
}

/// Start Steam for this account with `args`: the box's `steam.exe`, then what it is passed.
pub fn launch(mut args: impl Iterator<Item = OsString>) -> anyhow::Result<()> {
    let box_exe = PathBuf::from(
        args.next()
            .ok_or_else(|| anyhow::anyhow!("usage: punktfunk-tray --steam <steam.exe> [args]"))?,
    );
    let exe = seat_steam().unwrap_or(box_exe);
    let mut command = Command::new(&exe);
    if let Some(dir) = exe.parent() {
        command.current_dir(dir);
    }
    command
        .args(args)
        .spawn()
        .map(drop)
        .map_err(|e| anyhow::anyhow!("start steam: {e}"))
}
