---
title: Controller types
description: Which virtual controller each host builds for your controllers, what reaches the game through it, and what the host needs.
---

Each controller you stream with reaches the host's games as a virtual controller of one type. Find
the type to see which hosts build it, what reaches the game and what the host needs.

## How the type is chosen

The first of these that is set decides:

1. The game's **Controller**, under **Launch** → **Stream** on its page in the web console, or its
   source's. See [Stream settings for a game](/docs/game-library#stream-settings-for-a-game).
2. The device's **Controller type** ([Client settings](/docs/client-settings#controllers)). On
   **Automatic**, each controller asks for its own type: see [Automatic](#automatic).
3. On a Linux or Windows host, **Default controller** under **Host → Input** in the web console,
   for a device that asks for none. Unset, it is Xbox 360.

The host builds that type, or the one named in its cell under [Types by host](#types-by-host). The
quick action **Controller type** changes it for one stream: see
[The quick-action dial](/docs/shortcuts#the-quick-action-dial). A Moonlight session has a rule of
its own: see [From Moonlight](#from-moonlight).

To see what the host built, open **Diagnostics** → **Controllers** in the web console during a
stream. Each controller's badge names its type, and **Device asked for** appears when the host
built another.

## Automatic

On **Automatic**, each controller asks for the type it is. A single Joy-Con, and any controller not
listed, asks for Xbox 360.

| Controller in your hands | Linux, Windows, Steam Deck | iPhone, iPad, Mac, Apple TV | Android |
|---|---|---|---|
| DualSense, DualSense Edge, DualShock 4 | itself | itself | itself |
| Xbox One, Xbox Series | Xbox One | Xbox One | Xbox One |
| Xbox Elite | Xbox Elite | Xbox One | Xbox One |
| Switch Pro, a Joy-Con pair | itself | itself | itself |
| Switch 2 Pro, Switch 2 GameCube | itself | Xbox 360 | itself |
| 8BitDo Ultimate 2, Pro 2, Pro 3, not in X-input mode | itself | Xbox 360 | Xbox 360 |
| HORIPAD for Steam | itself | Xbox 360 | Xbox 360 |
| Razer Kishi V2, V2 Pro, V3, V3 Pro, V3 Pro XL, Ultra | Xbox 360 | itself | itself |
| Steam Deck's own controls | Steam Deck | — | Steam Deck |
| Steam Controller, Steam Controller 2 | itself | itself with **Steam Controller 2 passthrough** on | itself |
| The on-screen controller | — | Xbox 360 | Xbox 360, or DualSense with **Gyro from this device** on |

The **Controller type** setting offers Automatic, Xbox 360, Xbox One, DualSense, DualShock 4,
Steam Deck and Steam Controller 2. Android leaves out Steam Controller 2; LG TVs, PS5 and Switch
offer Automatic, Xbox One, DualSense and DualShock 4. The other types come only from
**Automatic**, or from **Controller** and **Default controller** in the web console.

## From Moonlight

A game's **Controller** on the host ([Stream settings for a
game](/docs/game-library#stream-settings-for-a-game)) wins for every controller of the stream.
Without one, the Moonlight app names each controller's maker and features, and the host builds the
type that has them:

| Controller in your hands | The host builds |
|---|---|
| Xbox | Xbox 360; Xbox One with trigger rumble; Xbox Elite with paddles |
| PlayStation | DualSense; DualSense Edge with back buttons |
| Nintendo | Switch Pro |
| Steam Controller | Steam Deck |
| Any other with a gyro or a touchpad | DualSense |
| Any other | The host's **Default controller**, or Xbox 360 where it is unset |

Rumble, the light bar's color and adaptive triggers go back to a Moonlight controller, where your
Moonlight app plays them. From a Windows or macOS host its triggers rumble too. Its motion and its
touchpad reach the game, where your Moonlight app sends them. Player lights need a
[Punktfunk app](/docs/clients).

## Types by host

✅ builds the type. A type named in a cell is what that host builds instead.

| Type | Linux | Windows | macOS |
|---|---|---|---|
| Xbox 360 | ✅ | ✅ ¹ | Xbox Wireless |
| Xbox One | ✅ | ✅ ¹ | ✅ |
| Xbox Elite | ✅ | ✅ ¹ | ✅ |
| DualSense | ✅ | ✅ | ✅ |
| DualSense Edge | ✅ | ✅ | ✅ |
| DualShock 4 | ✅ | ✅ | ✅ |
| Steam Deck | ✅ ² | ✅ | DualSense |
| Steam Controller | ✅ | ✅ | DualSense |
| Steam Controller 2 | ✅ | ✅ | DualSense |
| Steam Controller 2 Puck | ✅ | Steam Controller 2 | DualSense |
| Switch Pro | ✅ | ✅ | ✅ |
| Joy-Con pair | ✅ | ✅ | Switch Pro |
| Switch 2 Pro | ✅ | Switch Pro | Switch Pro |
| Switch 2 GameCube | ✅ | Switch Pro | Switch Pro |
| 8BitDo Ultimate 2, Pro 2, Pro 3 | ✅ | ✅ | DualSense |
| HORIPAD Steam | ✅ | ✅ | DualSense |
| Razer Kishi | Xbox Elite | Xbox Elite | Xbox Elite |

1. On Windows Server, or with `PUNKTFUNK_XBOX_BACKEND=xusb`, Xbox One and Xbox Elite arrive as
   Xbox 360, a pad Steam and DirectInput games don't see. See
   [Configuration](/docs/configuration#gamepads).
2. A host with a Steam Deck controller of its own, such as a Steam Deck, builds a DualSense: Steam
   Input confuses two Decks.

A host that can't build a type at all builds an Xbox 360 pad: see
[What the host needs](#what-the-host-needs).

## What reaches the game

What each virtual controller passes on to the game. Your own controller needs the same feature
for it to work.

| Type | Motion | Touch | Rumble | Lights | Extra buttons |
|---|---|---|---|---|---|
| Xbox 360, Xbox One | — | — | ✅ | — | — |
| Xbox Elite | — | — | ✅ | — | four paddles, Linux host only |
| DualSense | ✅ | touchpad | ✅, adaptive triggers | light bar, player lights | — |
| DualSense Edge | ✅ | touchpad | ✅, adaptive triggers | light bar, player lights | two back, two Fn |
| DualShock 4 | ✅ | touchpad | ✅ | light bar | — |
| Steam Deck | ✅ | two trackpads | ✅ | — | four grips, Quick Access |
| Steam Controller | ✅ | two trackpads | Steam's haptics ¹ | — | two grips |
| Steam Controller 2, Puck | ✅ | two trackpads | ✅, Steam's haptics ¹ | — | four grips, Quick Access |
| Switch Pro | ✅ | — | ✅ | player lights | — |
| Joy-Con pair | ✅ in each half | — | ✅ in each half | player lights | SL, SR |
| Switch 2 Pro | ✅ | — | ✅ | player lights | GL, GR |
| Switch 2 GameCube | — | — | ✅ | player lights | — |
| 8BitDo Ultimate 2, Pro 3 | ✅ | — | ✅ | — | L4, R4, two back |
| 8BitDo Pro 2 | ✅ | — | ✅ | — | two back |
| HORIPAD Steam | ✅ | — | — | — | four rear, Quick Access |

1. Steam on the host drives them, and they reach a Steam Controller in your hands.

A DualSense's speaker and voice-coil haptics are on [Controller audio](/docs/controller-audio).

## What the host needs

### Linux

| Types | Needs | Without it |
|---|---|---|
| Xbox 360, Xbox One, Xbox Elite | `/dev/uinput`, through the `input` group | [Games see no controller](/docs/troubleshooting-input#a-controller-is-detected-but-games-dont-see-it-linux) |
| DualSense, DualSense Edge, DualShock 4, Switch Pro, Joy-Con pair, 8BitDo, HORIPAD Steam, Steam Deck | `/dev/uhid`, through the `input` group | Xbox 360 |
| Steam Deck, Steam Controller, Steam Controller 2 and its Puck | `vhci_hcd` and the `punktfunk` group | [Steam doesn't list the pad](/docs/troubleshooting-input#the-pad-works-but-arrives-as-an-xbox-360-controller-instead-of-a-steam-deck) |
| Switch 2 Pro, Switch 2 GameCube | `vhci_hcd` and the `punktfunk` group | Without `vhci_hcd`: Switch Pro |

- Kernel 6.3 or newer has the driver every type needs.
- On SteamOS the Steam Deck pad attaches as a USB gadget, and over `vhci_hcd` where that fails.
- On an SELinux host running `steamos-manager`, such as Bazzite, the DualSense, DualSense Edge and
  DualShock 4 need a drop-in: see
  [Stream lags, then freezes](/docs/troubleshooting-input#stream-lags-then-freezes-with-a-dualsense-pad-bazzite-selinux).

### Windows

| Needs | Without it |
|---|---|
| The installer's **Controller drivers**, on by default ([Windows host](/docs/windows-host)) | Games see no controller |
| Controller drivers at least as new as the type, for Steam Controller, Steam Controller 2, Switch Pro, Joy-Con pair, 8BitDo and HORIPAD Steam | Xbox 360. Run the installer again with **Controller drivers** on. |

### macOS

| Needs | Without it |
|---|---|
| The signed Punktfunk Host app ([macOS host](/docs/macos-host)) | A build you signed yourself shows games no controller |
| The host's login session on the Mac's screen | Controllers pause while another user's session is on screen |
