---
title: Forgot your Password?
description: Read or reset the web console's login password on a Linux, SteamOS, macOS or Windows host.
---

Read the web console's login password on the host, or reset it. This is only the console's login;
a client that can't connect needs [Pairing](/docs/pairing).

| Host | Password file | Restart the console |
|---|---|---|
| Linux packages, NixOS | `~/.config/punktfunk/web-password` | `systemctl --user restart punktfunk-web` |
| SteamOS | `~/.config/punktfunk/web.env` | `systemctl --user restart punktfunk-web` |
| macOS | `~/.config/punktfunk/web-password` | **Restart Punktfunk Host** in the menu bar item |
| Windows | `%ProgramData%\punktfunk\web-password` | `punktfunk-host service restart`, elevated |

## Read it

The file holds the password in plain text until your first sign-in. After that the console keeps
only a salted hash, and you [reset it](#reset-it) instead.

```sh
sed -n 's/^PUNKTFUNK_UI_PASSWORD=//p' ~/.config/punktfunk/web-password   # Linux, macOS
sed -n 's/^PUNKTFUNK_UI_PASSWORD=//p' ~/.config/punktfunk/web.env        # SteamOS
```

On Windows, from an elevated PowerShell (the file is readable by Administrators only):

```powershell
punktfunk-host web password
```

## Reset it

Write a `PUNKTFUNK_UI_PASSWORD=<new-password>` line into the file and restart the console. The next
sign-in hashes it and signs every other session out.

```sh
printf 'PUNKTFUNK_UI_PASSWORD=%s\n' 'new-password' > ~/.config/punktfunk/web-password
chmod 600 ~/.config/punktfunk/web-password
systemctl --user restart punktfunk-web
```

- macOS: write the file the same way, then choose **Restart Punktfunk Host** in the menu bar item.
- SteamOS: edit `web.env` rather than overwriting it, because it also holds the session secret.
- Windows, from an elevated PowerShell:

  ```powershell
  notepad "$env:ProgramData\punktfunk\web-password"   # add PUNKTFUNK_UI_PASSWORD=<new-password>
  punktfunk-host service restart
  ```

With the Linux packages, NixOS or macOS, you can instead delete `web-password` and restart the
console. It then writes a new password for you to [read](#read-it).

## The password is right, and sign-in still fails

- **Too many sign-in attempts. Try again …**: after five wrong tries, a device has to wait, up to
  five minutes. Wait, or restart the console to clear it.
- **Wrong password** for every password, and other console pages answer `auth not configured`: the
  file has no password line. Add one as in [Reset it](#reset-it).
