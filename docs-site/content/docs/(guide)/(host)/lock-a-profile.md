---
title: Lock a profile
description: Choose which devices can open a profile, and add a PIN for the others.
---

Choose which devices can open a [profile](/docs/profiles). Without a lock, anyone on a paired device
can pick any profile.

On this page, Kid is a profile you added.

## Lock it

1. In the [web console](/docs/web-console), open **Profiles**. In the profile's menu, choose **Lock
   profile**.
2. Under **Allowed devices**, tick the paired devices that may open it. Punktfunk and Moonlight
   devices are both listed. Devices that play on the profile right now are already ticked.
3. To let someone in from another device, fill in **PIN (optional)** with 4 to 8 digits.
4. Click **Lock**. With a PIN, the console asks for its password first.

A device that plays on the profile and isn't ticked is disconnected.

## What players see

| The device | What happens |
|---|---|
| Is on the list | It opens the profile as before |
| Isn't on the list, and the profile has a PIN | It shows the profile and asks for the PIN |
| Isn't on the list, and the profile has no PIN | It doesn't show the profile |

After the right PIN, the device can come back without it for 10 minutes after the player leaves. The
app's PIN prompt has a switch that changes this:

- **Stay signed in on this device** keeps the device signed in until you sign it out.
- A device with a fingerprint reader or face unlock offers that instead, for example **Unlock with
  Face ID on this device**. The player then uses it in place of the PIN.

## Change or remove the lock

Click **Locked** beside the profile's name:

- **Add a device** puts another paired device on the list.
- **Set PIN** or **Change PIN** sets a new one. **Remove PIN** leaves only the devices on the list.
- **Sign out** on a device takes it off the list and ends its stream. **Sign out everywhere** does
  this for all of them.
- **Unlock** opens the profile to every paired device again. The PIN and the devices are remembered
  for the next time you lock it.

Adding a device, setting a PIN and unlocking ask for the console password.

## Profiles that share your desktop

One desktop has one lock. A profile that shares your desktop uses your lock, with your devices and
your PIN. In that profile's menu the entry says **Lock Alex's desktop**, where Alex is you, the owner.

- **Take turns on Windows.** A profile with **Own account (take turns)** has a lock of its own.
- **Moonlight** always plays as the owner. Once you lock your own profile, only the Moonlight devices
  on its list can connect. Moonlight can't ask for a PIN.
- **[Someone's own account](/docs/own-account)** on Linux can't be locked. It already asks for that
  person's password.

## Hide games from the app

A device on the list of a locked profile can hide games from that profile's library. Choose **Hide for
Kid** in the game's menu, and bring the game back from **Hidden for Kid**. The Apple, Android, Linux
and Windows apps and the controller interface have this. It doesn't work for your own profile.

## Troubleshooting

### `This device can't open this profile. Ask the host's owner to add it.`

The profile is locked and this device isn't on its list. Click **Locked** on the profile in the
console, then **Add a device**.

### `This profile needs a PIN, and this version of Punktfunk can't send one. Update Punktfunk on this device.`

The app on this device is too old to ask for a PIN. [Update the app](/docs/update-client), or put the
device on the list.

### `Too many wrong PINs. Try again in 15 minutes.`

A device waits after each wrong PIN, and 15 minutes after the fifth. After ten wrong PINs within 15
minutes, from all devices together, the profile takes no PIN from any device for a while. Every ten
more wrong PINs double that wait, up to a day.

Devices on the list can still open the profile. So the quickest way in is **Locked** → **Add a
device** in the console. A new PIN ends the wait for the profile, but not for a device that typed five
wrong ones.

### Every profile is locked

The console says `This host couldn't read its profile locks, so every profile stays locked.` The file
`profile-locks.json` in the host's config folder is damaged. Remove the file, then lock your profiles
again: without the file, every profile is open.

| Host | Config folder |
|---|---|
| Linux, macOS | `~/.config/punktfunk` |
| Linux with [**Reachable without logging in**](/docs/linux-seats) on | `/var/lib/punktfunk` |
| Windows | `%ProgramData%\punktfunk` |
