---
title: Someone's own account
description: Give a person a profile on their own Linux login, opened only with their password or their own device, and sign its devices out.
---

A profile can play on a person's own user account on this Linux machine, with their home folder,
Steam and saves. Only their password, or a device they signed in, opens it.

## Add the profile

1. Turn on [**Reachable without logging in**](/docs/profiles#on-linux).
2. In the [web console](/docs/web-console), open **Profiles** → **Add profile**, enter a **Name**,
   and pick **Own desktop**, then **Existing account**.
3. Type the account's **User name** and **Their password**, then press **Add profile**.

Punktfunk checks the password once against the machine's login and doesn't keep it. The profile
then plays in a background session beside whatever is on the monitor, with this machine's games.

Any ordinary user account on this machine works, including a directory account such as
`jdoe@corp.example.com`. Your own account doesn't, because you have a profile already, and neither
does an account that another profile uses.
On Windows Server, an existing account works differently: see
[Seats on Windows](/docs/windows-seats#what-you-need).

## Connect

When someone picks the profile, the Apple, Android, Linux and Windows apps ask for the
account's password, on a TV or with a controller too. So does the
[browser client](/docs/browser-client), where the browser
[connects straight to the host](#who-can-open-it). The prompt has one switch, off by default:

| The device has | The switch | What it does |
|---|---|---|
| Face ID, Touch ID or Optic ID | **Unlock with Face ID on this device**, named after the device's own | From then on a face or finger match opens the desktop instead of the password. |
| A strong fingerprint or face unlock on Android | **Unlock with fingerprint on this device** | The same. |
| Windows Hello | **Unlock with Windows Hello on this device** | The same, with Hello's face, finger or PIN. |
| None of these, or a browser | **Stay signed in on this device** | The device rejoins the running desktop without the password. |

With the switch off, the device stays signed in while it plays and for 10 minutes after it leaves,
at most a day. A match that fails, or a face or finger newly added to the device, brings the
password prompt back, where the switch sets the unlock up again.

A desktop that isn't running starts only from the password or a face or finger match. A device
that only stays signed in asks for the password then.

After 5 wrong passwords, a device waits 15 minutes. Only 2 wrong passwords in 15 minutes reach the
account, so guesses from a device can't get the account locked at the machine itself.

## Who can open it

- **Opens it:** the account's password, typed on a paired device in the app or in a browser that
  connects straight to the host, and the devices on its [signed-in list](#signed-in-devices). At
  the machine itself, the person logs in as always.
- **Can't:** the console password, the card's **Start**, a paired device without the password, any
  other profile, and a browser that reaches the host
  [through the page's machine](/docs/browser-client#networks-that-block-udp). The host refuses that
  browser before the page sends the password.

For a browser to connect straight to these profiles, it needs the host's UDP 9778 and the seats' own
browser ports, UDP 9783–9786 and 9791–9794 ([Ports](/docs/ports)).

## Signed-in devices

The profile's card under **Profiles** lists each device signed in to it, as **Signed in for now**,
**Stays signed in** or **Unlocks with a fingerprint or face**, with when it was last used.

- **Sign out** takes one device off the list, such as a lost phone. That device needs the password
  on its next connect, and its face or finger unlock no longer works.
- **Sign out everywhere** does the same for every device.

## What runs there

- **They come first.** While that person is signed in at the machine, the profile doesn't start.
  If it is running when they log in, it ends within seconds. Their own session is never touched.
- **The desktop keeps running.** It doesn't stop when idle, and **Seats kept warm** never starts
  it: only its person's unlock does. **Stop** on its card logs it off, and unsaved work there is
  lost.
- **The password opens the wallet.** On a machine whose login opens KWallet, a desktop started
  with the typed password opens KWallet too. A desktop started with a face or finger match keeps
  the wallet locked until they type its password in the stream.
- **Nothing is set up in the account.** Punktfunk makes no user or group and doesn't prepare their
  home; the apps the profile runs write there what they always write. **Remove** ends only the
  profile's own session. The account and its files stay.
- **The console manages nothing inside.** The console adds no plugin, folder access or emulator
  there, and **Plugins** says so for that profile. The person installs plugins from the Plugins
  page of their own console, and only those run, as them. The console sets no
  [hooks](/docs/automation#hooks) there. The profile's
  [own library](/docs/profiles#each-profiles-own-library) is kept on the host, not in the account.
  A game from this machine's library starts without the commands the owner set to run before it,
  and a library entry that is itself a command isn't offered: both would run the owner's command as
  that person.
- **No password to update.** Nothing stores it, so the card has no **Update password…**. If the
  account's password expires, sign in as that person once.

## Troubleshooting

### The app says `This profile needs its account password, and this version of Punktfunk can't send it. Update Punktfunk on this device.`

That app can't ask for a password. Update it, or connect from the Apple, Android, Linux or Windows
app, or from a browser.

### `This profile opens only over a direct connection to the host, or in the Punktfunk app.`

The browser reached the host through the page's machine, because it is outside your network or
something blocks UDP. Use the app, or a network where the browser reaches the host's
[browser ports](#who-can-open-it).

### `Too many wrong passwords. Try again in 12 minutes.`

Too many wrong passwords reached this device or the account. Wait the time it names, then type the
password again.
