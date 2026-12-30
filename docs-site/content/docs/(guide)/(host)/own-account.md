---
title: Someone's own account
description: Give a person a profile on their own Linux account, which opens only with their password or on their own devices.
---

A person who already has a user account on this Linux PC can play on it from their own devices. They
get their own home folder, Steam and saves. Only their password, or a device they signed in, opens it.

Such a profile plays on a **seat**: a desktop of its own that runs beside whatever is on the PC's
monitor. [Seats on Linux](/docs/linux-seats) explains seats. On Windows Server, an existing account
works differently: see [Seats on Windows](/docs/windows-seats#what-you-need).

## Add the profile

1. Turn on [**Reachable without logging in**](/docs/linux-seats#reachable-without-logging-in).
2. In the [web console](/docs/web-console), open **Profiles** → **Add profile**, enter a **Name**,
   and pick **Own desktop**, then **Existing account**.
3. Type the account's **User name** and **Their password**, then press **Add profile**.

Punktfunk checks the password once and doesn't keep it.

Any ordinary user account on this PC works. That includes an account from a company directory, such as
`jdoe@corp.example.com`. Your own account doesn't work, because it already has your profile. Neither
does an account that another profile uses.

## Connect

When someone picks the profile, the app asks for the account's password. The Apple, Android, Linux and
Windows apps can ask for it, also on a TV or with a controller. On Linux, `punktfunk launch` and
`punktfunk-session` ask on a terminal with echo off. So can the
[browser client](/docs/browser-client), when the browser
[connects straight to the host](#who-can-open-it).

The prompt has one switch, which is off at first. Which one it is depends on the device:

| The device has | The switch | What it does |
|---|---|---|
| Face ID, Touch ID or Optic ID | **Unlock with Face ID on this device**, with the name of what the device has | From then on, a face or finger opens the desktop instead of the password |
| A strong fingerprint or face unlock on Android | **Unlock with fingerprint on this device** | The same |
| Windows Hello | **Unlock with Windows Hello on this device** | The same, with the face, finger or PIN you use for Windows Hello |
| None of these, or a browser | **Stay signed in on this device** | The device gets back to the running desktop without the password |

- **With the switch off,** the device can come back without the password for 10 minutes after the
  player leaves. After a day at most, it asks again.
- **When the desktop isn't running,** it starts only with the password, a face or a finger. A device
  that stays signed in is asked for the password then.
- **When a face or finger isn't accepted,** or someone adds a new one to the device, the app asks for
  the password again. Turn the switch on again there.

## Who can open it

| Can open it | Can't open it |
|---|---|
| Someone who types the account's password on a paired device | A paired device without the password |
| A device in the list of [signed-in devices](#signed-in-devices) | You, with the console password or with **Start** on the profile's card |
| The person themselves, when they log in at the PC as usual | Someone who picks another profile |

A browser has to reach the host directly. It can't open the profile when the stream goes
[through the computer that runs the page](/docs/browser-client#networks-that-block-udp). For the
direct way, the browser needs the host's UDP port 9778 and the browser ports of the seats, UDP
9783–9786 and 9791–9794 ([Ports](/docs/ports)).

After five wrong passwords, a device waits 15 minutes. Only two wrong passwords in 15 minutes ever
reach the account itself. So nobody can lock the person out of the PC by guessing.

## Signed-in devices

The profile's card on **Profiles** lists every device that is signed in, and when it was last used.
Each is marked **Signed in for now**, **Stays signed in** or **Unlocks with a fingerprint or face**.

- **Sign out** takes a device off the list, for example a lost phone. It needs the password the next
  time, and its face or fingerprint no longer opens the desktop.
- **Sign out everywhere** does the same for every device.

## What to expect

- **The person at the PC comes first.** If the profile is running when that person logs in at the PC,
  it closes within seconds.
- **A desktop left open at the PC can be streamed.** When the person is still logged in at the PC,
  their password, face or fingerprint opens that desktop, with everything that runs in it. Its
  monitors turn off meanwhile, and they come back when the stream ends.
  - *Locked:* it opens right away. The lock screen is back when you leave.
  - *Not locked:* the device's
    [**A second device connects**](/docs/profiles#when-another-device-is-playing) setting decides. Under
    **Gets its own screen** the app asks first, and under **Takes over** the desktop opens without
    asking. Under the other two the profile doesn't start. Nor does it start when **Allow profile
    takeover** is off on the host, or for a device that came in through an invite.
  - *Someone else is using the PC:* the profile doesn't start.
  - Ten minutes after the last device left, every device needs the password, face or fingerprint
    again.
  - On Hyprland, the lock screen stays in the stream unless your `hypridle` has an `unlock_cmd`.
- **The desktop keeps running** after the player leaves, however long nobody plays. **Stop** on the
  profile's card logs it off, and unsaved work in it is lost.
- **Games come from their own Steam.** The profile shows your host's library, but a Steam game has to
  be installed in that person's Steam. Commands you set to run before a game don't run here.
- **Saved passwords may stay locked.** KDE keeps saved passwords, such as Wi-Fi keys, in a store called
  KWallet. Where logging in at the PC opens it, typing the password in the app opens it too. After a
  face or fingerprint, KDE asks for the wallet's password in the stream.
- **Nothing in the account is changed.** When you **Remove** the profile, only its running desktop
  ends. The account and its files stay. A stream of the desktop at the PC changes its screens, and the
  desktop may save that layout.
- **If the account's password expires,** log in at the PC as that person once and set a new one.
  There is no password to update in the console.

## Plugins, games and automation

On someone's own account, your console can't add plugins, emulators or [hooks](/docs/automation#hooks),
or games that only this profile has. All of these would run as that person.

The person can set them up. On the seat's desktop, they open **Punktfunk Settings** in the app menu:
see [What a player can change](/docs/profile-library#what-a-player-can-change). There they can
install plugins, and add games and hooks of their own.

You can still [hide games](/docs/profile-library) for the profile and set an age limit.

## Troubleshooting

### The app says `This profile needs its account password, and this version of Punktfunk can't send it. Update Punktfunk on this device.`

That app can't ask for a password. [Update it](/docs/update-client), or connect from the Apple,
Android, Linux or Windows app, from the Linux command line on a terminal, or from a browser.

### `This profile opens only over a direct connection to the host, or in the Punktfunk app.`

The browser reached the host through the computer that runs the page. That happens when the browser
is outside your network, or when something blocks UDP. Use the app, or a network where the browser
reaches the host's [browser ports](#who-can-open-it).

### `Too many wrong passwords. Try again in 12 minutes.`

Someone typed too many wrong passwords on this device or for this account. Wait as long as the message
says, then type the password again.
