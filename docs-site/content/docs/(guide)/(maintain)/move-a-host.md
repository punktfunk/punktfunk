---
title: Back up or move a host
description: Keep a copy of your host's settings and paired devices, and bring them to a new PC or a fresh install.
---

Copy one folder, and a new PC or a fresh install takes over from the old host. Your devices stay
paired, and your settings, library, profiles and console password come along.

This works between two hosts with the same operating system: Linux to Linux, Windows to Windows, or
Mac to Mac.

## What to copy

| Host | Folder |
|---|---|
| Linux, macOS | `~/.config/punktfunk` |
| Windows | `%ProgramData%\punktfunk` |

Keep the copy as safe as a password. It holds the private keys that your devices recognize the host
by. There is no export button in the console.

## Back up

1. On Linux, if **Reachable without logging in** is on, turn it off under **Profiles** in the
   console. While it is on, the paired devices and profiles are in another folder. You can turn it
   on again after the backup.
2. Stop the host:

   | Host | How |
   |---|---|
   | Linux | `systemctl --user stop punktfunk-host punktfunk-web punktfunk-scripting` |
   | Windows | `punktfunk-host service stop`, then `schtasks /End /TN PunktfunkScripting` for the plugins, in a PowerShell opened as administrator |
   | macOS | **Quit Punktfunk Host** in the menu bar item |

3. Copy the folder. On Linux and macOS, this makes one file that keeps the permissions:

   ```sh
   tar -czf ~/punktfunk-backup.tar.gz -C ~/.config punktfunk
   ```

   On Windows, use the same PowerShell. Put your own drive in place of `D:`:

   ```powershell
   robocopy "$env:ProgramData\punktfunk" D:\punktfunk-backup /E /R:2 /W:2 /XD "$env:ProgramData\punktfunk\seats" "$env:ProgramData\punktfunk\logs"
   ```

4. If you keep using this PC, start the host again:
   - Linux: `systemctl --user start` with the same three names
   - Windows: restart the PC
   - Mac: open **Punktfunk Host**

## Restore on the new PC

1. [Install the host](/docs/install) in the same version as the old one or a newer one, and let it
   start once.
2. Stop it, as in step 2 above.
3. Copy the folder back. On Linux and macOS:

   ```sh
   tar -xzf ~/punktfunk-backup.tar.gz -C ~/.config
   ```

   On Windows, in a PowerShell opened as administrator:

   ```powershell
   robocopy D:\punktfunk-backup "$env:ProgramData\punktfunk" /E /R:2 /W:2
   icacls "$env:ProgramData\punktfunk" /setowner "*S-1-5-32-544" /T
   ```

   Don't skip the second line. It makes the administrators the owner of the files. The host doesn't
   trust key files that an ordinary account owns: it makes new ones, and then every device has to
   pair again.
4. Restart the PC, or on a Mac, open **Punktfunk Host**. Then connect from one of your devices. It
   connects without a new PIN.

Then finish these:

- **Turn the old host off for good.** Your devices take two hosts with the same keys for one host.
- **Connect once from each device at home** before you rely on
  [Wake a sleeping host](/docs/wake-on-lan). The new PC has another network card, and the app has to learn it.
- **Check `host.env`** in the folder, if you ever edited it. Remove lines that name the old PC's
  graphics card or address.
- **Check the paths of games you added by hand.** They are kept as you wrote them.

## What doesn't move

- **Accounts of profiles.** A profile that plays in its own Windows or Linux account needs that
  account, and the copy doesn't hold it. Remove the profile on the new PC and add it again. Its games
  and saves stay in the account on the old PC, so copy them from there.
- **Emulators and their saves on a Mac.** Emulators that Punktfunk installed are in
  `~/.local/share/punktfunk/emulators`, some of them
  [together with their saves](/docs/macos-host#uninstall). On Windows they are in the folder you
  copied.
- **Emulators and their saves on Linux.** Add the emulators again in the console. Their saves are
  outside Punktfunk's folders, usually in your home folder under the emulator's own name, so copy
  them from there.
- **Permissions on a Mac.** The setup window asks for them again.

## Keep only the paired devices

To start with fresh settings but keep your devices paired, copy only these files from the folder,
and only those that exist:

- **The host's keys:** `native-cert.pem`, `native-key.pem`, `native-mldsa87-cert.pem`,
  `native-mldsa87-key.pem`, `browser-p384-cert.pem`, `browser-p384-key.pem` and `uniqueid`.
- **Paired devices:** `punktfunk1-paired.json`.
- **Profiles:** `profiles.json`, `profile-locks.json` and the `profiles` folder.
- **Moonlight:** `cert.pem`, `key.pem` and `paired.json`.

Copy them all together. Paired devices don't recognize a host whose keys are missing.
