---
title: Controller types
description: Which controller a game on the host sees when you play with yours, how to change it, and what the host needs for it.
---

Games on the host see a virtual controller that stands in for yours. Its type, such as DualSense or
Xbox 360, decides which buttons a game shows, and whether motion, the touchpad and the lights work.
You normally don't set anything: Punktfunk picks the type of the controller you hold.

To connect a new controller to your device, see
[Add a controller over Bluetooth](/docs/players#add-a-controller-over-bluetooth).

## How the type is chosen

Set another type in one of these places. The first one that is set counts:

1. **For a game:** **Controller**, on the game's page in the web console under **Launch** →
   **Stream**. You can set it for a whole launcher too. See
   [Stream settings for a game](/docs/game-library#stream-settings-for-a-game).
2. **For your device:** **Controller type** in the app's
   [settings](/docs/client-settings#controllers). On **Automatic**, each controller asks for its own
   type: see [Automatic](#automatic).
3. **For the host:** **Default controller** in the web console under **Host → Input**. A Linux or
   Windows host uses it for a device that asks for no type. If you don't set it, that is Xbox 360.

Not every host can create every type. [Types by host](#types-by-host) shows what you get instead.

**During a stream**, change the type with **Controller type** in
[quick actions](/docs/shortcuts#the-quick-action-dial). It counts for that stream only.

**To see which type you got**, open **Diagnostics** → **Controllers** in the web console during a
stream. The badge on each controller names its type. If your device asked for another one, **Device
asked for** shows it.

Moonlight apps follow a rule of their own: see [From Moonlight](#from-moonlight).

## Automatic

On **Automatic**, each controller asks for the type it is. A single Joy-Con asks for Xbox 360, and so
does every controller that isn't in this table.

| Controller in your hands | Linux, Windows, Steam Deck | iPhone, iPad, Mac, Apple TV | Android |
|---|---|---|---|
| DualSense, DualSense Edge, DualShock 4 | itself | itself | itself |
| Xbox One, Xbox Series | Xbox One | Xbox One | Xbox One |
| Xbox Elite | Xbox Elite | Xbox One | Xbox Elite |
| Switch Pro, a Joy-Con pair | itself | itself | itself |
| Switch 2 Pro, Switch 2 GameCube | itself | Xbox 360 | itself |
| 8BitDo Ultimate 2, Pro 2, Pro 3 ¹ | itself | Xbox 360 | itself |
| HORIPAD for Steam | itself | Xbox 360 | itself |
| Razer Kishi V2, V2 Pro | Xbox 360 | itself | itself |
| Razer Kishi V3, V3 Pro, V3 Pro XL, Ultra | itself ¹ | itself | itself |
| Steam Deck's own controls | Steam Deck | — | Steam Deck |
| Steam Controller, Steam Controller 2 | itself | itself ² | itself |
| The on-screen controller | — | Xbox 360 | Xbox 360, or DualSense with **Gyro from this device** on |

1. In X-input mode, this controller calls itself an Xbox controller and asks for Xbox 360.
2. Needs the app's permission to read it:
   [Bluetooth or Input Monitoring](/docs/troubleshooting-input#my-iphone-ipad-apple-tv-or-mac-doesnt-read-my-steam-controller).

The **Controller type** setting has fewer types than this table:

| App | Types you can choose |
|---|---|
| Linux, Windows, Mac, iPhone, iPad, Apple TV | Automatic, Xbox 360, Xbox One, DualSense, DualShock 4, Steam Deck, Steam Controller 2 |
| Android | The same without Steam Controller 2 |
| LG TV, PS5, Switch | Automatic, Xbox One, DualSense, DualShock 4 |

You get the other types on **Automatic**, or by setting **Controller** or **Default controller** in
the web console.

## From Moonlight

If **Controller** is [set for the game](/docs/game-library#stream-settings-for-a-game), every
controller gets that type. Otherwise the host goes by what your Moonlight app says about the
controller:

| Controller in your hands | Type on the host |
|---|---|
| Xbox | Xbox 360. Xbox One if its triggers rumble, Xbox Elite if it has paddles |
| PlayStation | DualSense. DualSense Edge if it has back buttons |
| Nintendo | Switch Pro |
| Steam Controller | Steam Deck |
| Any other with a gyro or a touchpad | DualSense |
| Any other | The host's **Default controller**, or Xbox 360 if you didn't set it |

These work if your Moonlight app supports them: rumble, the color of the light bar, adaptive
triggers, motion and the touchpad. Rumble in the triggers also needs a Windows or macOS host. The
player lights work only in a [Punktfunk app](/docs/clients).

## Types by host

✅ means that the host can create this type. Otherwise the cell names the type you get instead.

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
| HORIPAD for Steam | ✅ | ✅ | DualSense |
| Razer Kishi | Xbox Elite | Xbox Elite | Xbox Elite |

1. On Windows Server, all three arrive as an Xbox 360 controller that Steam and DirectInput games
   don't see. `PUNKTFUNK_XBOX_BACKEND=xusb` does the same on any Windows host: see
   [Configuration](/docs/configuration#gamepads).
2. If the host is a Steam Deck itself, you get a DualSense. Steam mixes up two Steam Deck controllers
   on one computer.

If something is missing on the host, you get an Xbox 360 controller: see
[What the host needs](#what-the-host-needs).

## What reaches the game

This is what each type can pass on. It works only if the controller in your hands has the same
feature.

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
| HORIPAD for Steam | ✅ | — | — | — | four rear, Quick Access |

1. Only with a Steam Controller in your hands, and with Steam running on the host.

A DualSense also has a speaker and fine haptics. How to get them to work is on
[Controller audio](/docs/controller-audio).

## What the host needs

### Linux

| Types | Needs | Without it |
|---|---|---|
| Xbox 360, Xbox One, Xbox Elite | `/dev/uinput`, through the `input` group | [Games see no controller](/docs/troubleshooting-input#a-controller-is-detected-but-games-dont-see-it-linux) |
| DualSense, DualSense Edge, DualShock 4, Switch Pro, Joy-Con pair, 8BitDo, HORIPAD for Steam, Steam Deck | `/dev/uhid`, through the `input` group | Xbox 360 |
| Steam Deck, Steam Controller, Steam Controller 2 and its Puck | `vhci_hcd` and the `punktfunk` group | Steam doesn't list the controller, or it [arrives as Xbox 360](/docs/troubleshooting-input#the-pad-works-but-arrives-as-an-xbox-360-controller-instead-of-a-steam-deck) |
| Switch 2 Pro, Switch 2 GameCube | `vhci_hcd` and the `punktfunk` group | Without `vhci_hcd`: Switch Pro |

- Your [install guide](/docs/install) adds you to the two groups. In the web console, **Diagnostics** →
  **Troubleshooting** shows what is missing.
- You need Linux kernel 6.3 or newer for all types.
- On Bazzite, a stream with a DualSense, DualSense Edge or DualShock 4 can lag and then freeze.
  [How to fix it](/docs/troubleshooting-input#stream-lags-then-freezes-with-a-dualsense-pad-bazzite-selinux).

### Windows

| Needs | Without it |
|---|---|
| The installer's **Controller drivers**, on by default ([Windows host](/docs/windows-host)) | Games see no controller |
| Controller drivers at least as new as the type, for Steam Controller, Steam Controller 2, Switch Pro, Joy-Con pair, 8BitDo and HORIPAD for Steam | Xbox 360. Run the installer again, click **Reconfigure** and leave **Controller drivers** on. |

### macOS

| Needs | Without it |
|---|---|
| The Punktfunk Host app from the [download](/docs/macos-host) | Games see no controller. This happens with an app you built and signed yourself |
| The Mac shows the account the host runs in | Controllers pause while another person's account is on the screen |
