---
title: Uninstall the Windows host
description: Remove the Punktfunk host from a Windows PC, keep your emulator saves, and clear what the uninstaller leaves behind.
---

Remove the Punktfunk host from a Windows PC, and choose what happens to your settings and saves.

## Windows host

Uninstall **Punktfunk Host** from **Settings** → **Apps** → **Installed apps**, or run
`winget uninstall unom.PunktfunkHost`. Both remove the program, its drivers and its firewall rules
([full list](/docs/windows-host#uninstalling)).

Your settings and paired devices stay, so a reinstall picks them up. To remove them as well, tick
**Delete all data** in the uninstaller. **That also deletes games' saves in two places:**

- [Emulators that Punktfunk installed](#emulator-saves).
- The accounts of [seats](/docs/windows-seats), `pf_seat1` to `pf_seat8`, with the games and saves
  in them.

### Keep your emulator saves [#emulator-saves]

Punktfunk puts the emulators it installs in `%ProgramData%\punktfunk\emulators`. Most of them keep
their settings, memory cards and save states in the same folder, for example Cemu, Dolphin,
DuckStation, PCSX2, PPSSPP, RPCS3 and Snes9x.

Copy that folder somewhere else before you delete the data, whichever emulators you use. With seats
on, most emulators keep each person's saves in that person's Windows account instead.

To remove a single emulator, use **Library** → **Sources** → **Emulators** → **Remove** in the
console. That keeps its saves and settings, unless you tick **Also delete its settings and saves**.

### What stays behind

- **`%ProgramData%\punktfunk`**, unless you ticked **Delete all data**: your settings, paired
  devices, console password, plugins and installed emulators. To delete it later, run this in a
  PowerShell opened as administrator:
  `Remove-Item -Recurse -Force "$env:ProgramData\punktfunk"`.
- **Seat accounts**, unless you ticked **Delete all data**. Remove their profiles under **Profiles**
  before you uninstall, or delete the accounts in **Computer Management** → **Local Users and
  Groups** afterward. A Windows account of your own that a profile used always stays.
- **The winget source**, if you added it: `winget source remove -n punktfunk` as administrator.
- **VB-CABLE**, if an older Punktfunk installed it. Other apps may use it; remove it with its own
  uninstaller (**VB-Audio Virtual Cable** in Installed apps).
- **The old unom certificate**, if you imported it by hand for release 0.28.1 or earlier. No
  current release needs it: in `certlm.msc`, delete the certificate issued to **unom** (thumbprint
  `CD1EFDEEEC9743AFC38F56C5AF30C5A3009BE941`) from **Trusted Publishers** and **Trusted Root
  Certification Authorities**.

### A Punktfunk display or gamepad stays in Device Manager

An older version could leave one behind. While the host is still installed, run this in a PowerShell
opened as administrator:

```powershell
punktfunk-host driver uninstall
punktfunk-host driver uninstall --gamepad
punktfunk-host driver uninstall --audio
```

Already uninstalled? Install the current version and uninstall it again; its uninstaller runs all
three.
