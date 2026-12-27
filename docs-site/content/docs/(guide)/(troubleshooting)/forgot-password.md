---
title: Forgot or change your password
description: Read, reset or change the web console's password on a Linux, SteamOS, macOS or Windows host.
---

You need this password to sign in to the host's [web console](/docs/web-console). The console has no
button to change it. You read it or set a new one on the host itself.

You don't need the password to connect an app to the host. For that, see [Pairing](/docs/pairing).

## Read it

You can read the password only until you sign in with it for the first time. After that the host keeps
only a scrambled form of it, and you [set a new one](#reset-it).

**Linux and Mac:**

```sh
sed -n 's/^PUNKTFUNK_UI_PASSWORD=//p' ~/.config/punktfunk/web-password
```

**SteamOS:**

```sh
sed -n 's/^PUNKTFUNK_UI_PASSWORD=//p' ~/.config/punktfunk/web.env
```

**Windows**, in PowerShell opened with **Run as administrator**:

```powershell
punktfunk-host web password
```

If the command prints nothing, or Windows says that the password can't be read back, set a new one.

## Set a new password [#reset-it]

Do this whether you forgot the password or only want another one. Put your own password in place of
`new-password`. Letters, digits and dashes work on every host. When you sign in with the new password,
every other browser is signed out.

**Linux packages and NixOS:**

```sh
printf 'PUNKTFUNK_UI_PASSWORD=%s\n' 'new-password' > ~/.config/punktfunk/web-password
chmod 600 ~/.config/punktfunk/web-password
systemctl --user restart punktfunk-web
```

**Mac:** run the first two commands above, then choose **Restart Punktfunk Host** in the menu bar item.

**SteamOS:** open `~/.config/punktfunk/web.env` in a text editor. Replace the line that starts with
`PUNKTFUNK_UI_PASSWORD` with `PUNKTFUNK_UI_PASSWORD=new-password`, and leave the other lines as they
are. Then run `systemctl --user restart punktfunk-web`.

**Windows:** open the file from PowerShell, started with **Run as administrator**:

```powershell
notepad "$env:ProgramData\punktfunk\web-password"
```

Write `PUNKTFUNK_UI_PASSWORD=new-password` into it as the only line and save it. Then restart the host:

```powershell
punktfunk-host service restart
```

**Linux with [Reachable without logging in](/docs/linux-seats#reachable-without-logging-in) on:** the
password is in another place there. Add the new one like this:

```sh
echo 'PUNKTFUNK_UI_PASSWORD=new-password' | sudo tee -a /var/lib/punktfunk/web-password > /dev/null
sudo systemctl restart punktfunk-web-door
```

With the Linux packages, NixOS or a Mac, you can also delete `~/.config/punktfunk/web-password` and
restart the console. The host then makes up a new password for you to [read](#read-it).

## The password is right, and sign-in still fails

| The console says | What to do |
|---|---|
| Too many sign-in attempts. Try again … | Wait. After five wrong tries, each further one makes the wait longer, up to five minutes. A restart of the console ends the wait |
| This console has no password yet, so no one can sign in. | [Set a password](#reset-it) |
