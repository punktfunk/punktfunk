---
title: Shortcuts and quick actions
description: Get your mouse and keyboard back, open quick actions, leave a stream, and change what each press does.
---

The keys, buttons and gestures that work while you stream. You can [change](#changing-a-shortcut)
every keyboard and controller shortcut on this page. Mouse modes, touch and pen are on [Mouse, touch
and pen](/docs/input).

## Getting your input back

A stream takes over your mouse and keyboard when it starts and whenever you click the picture: your
own cursor disappears, and keys go to the host. Find your device, or skip to
[controllers](#with-a-controller):

| Device | Get the mouse and keyboard back | Open [quick actions](#the-quick-action-dial) | Leave the stream |
|---|---|---|---|
| Linux, Windows, Steam Deck | **Ctrl+Alt+Shift+Q** | **Ctrl+Alt+Shift+O** | **Ctrl+Alt+Shift+D** |
| Mac | **⌃⌥⇧Q** or **⌘⎋** | **⌃⌥⇧O** | **⌃⌥⇧D** |
| iPhone, iPad | On a keyboard, **⌃⌥⇧Q** or **⌘⎋** | Turn two fingers on the picture, or **⌃⌥⇧O** | **End stream** in quick actions, or **⌃⌥⇧D** |
| Android | On a keyboard, **Ctrl+Alt+Shift+Q** | **Back**, turn two fingers on the picture, or **Ctrl+Alt+Shift+O** | **End stream** in quick actions |
| Browser | **Ctrl+Alt+Shift+Q** or **Esc** | **Menu** in the bar at the top, or **Ctrl+Alt+Shift+O** | **Ctrl+Alt+Shift+D** |
| Apple TV | — | A short press of the remote's **Back** | Hold **Back** for about a second, then let go |
| LG TV | — | Hold the remote's **Yellow** button | Hold **Back**, then confirm |
| Samsung TV | — | The remote's **Back** | **End stream** in quick actions |

When a stream starts, a line over the picture says how to leave. It goes away after a few seconds.
**Exit hint**, an advanced setting under **General**, turns it off.

To give the mouse and keyboard to the stream again, press the same shortcut or click the picture.
Switching to another app also gives them back to your device. The stream takes them again when you
return, except in a window on a Mac, where you click the picture first. On Linux and Windows,
controllers stop reaching the host for as long as the mouse and keyboard do.

### More keyboard shortcuts [#keyboard-shortcuts]

| Action | Linux, Windows, browser | Mac | iPhone, iPad |
|---|---|---|---|
| Next level of the [stats overlay](/docs/stats) | **Ctrl+Alt+Shift+S** | **⌃⌥⇧S** | **⌃⌥⇧S** |
| [Mute your microphone](#muting-your-microphone) | **Ctrl+Alt+Shift+V** | **⌃⌥⇧A** | **⌃⌥⇧A** |
| Switch the [mouse mode](/docs/input#mouse-modes) | **Ctrl+Alt+Shift+M** | **⌃⌥⇧M** | — |
| Fullscreen on or off | **F11** or **Alt+Enter** | **⌃⌘F** | — |
| Start or stop [clipboard sharing](/docs/clipboard) | — | **⌃⌥⇧C** | **⌃⌥⇧C** |

**On a Mac**, the stream also gets the shortcuts macOS normally keeps, such as ⌘Q, ⌘Tab and ⌘Space.
To keep them on your Mac, turn off **Capture system shortcuts** under **Settings → Input**. ⌘⎋
always stays with the Mac. To leave fullscreen, press ⌘⎋ first, then ⌃⌘F.

**On Android**, the system keeps **Alt+Tab**, the **Windows** key and the keyboard's language key
for itself. To send them to the host, turn on **Punktfunk keyboard shortcuts** in Android's
Accessibility settings; **Settings → Input → Keyboard shortcuts** in the app takes you there. If you
installed the app from outside the Play Store on Android 13 or newer, first turn on **Allow
restricted settings** on the app's info page. Without this, **Alt+`** works as Alt+Tab. Before
Android 13, **Ctrl+Space** stays with Android too.

### Muting your microphone

Press the shortcut from the table above, or **Microphone** in [quick
actions](#the-quick-action-dial). On Android, a controller can mute too: **Select + Y**, or a
DualSense's own mute button. The stream says **Microphone muted** or **Microphone live** for a few
seconds. The microphone stays muted until you unmute it, in your next stream too. It has to be on in
the app's [settings](/docs/client-settings#audio) first.

## With a controller

Hold **Select** first, then press the second button. Select is Back or View on an Xbox controller
and Create on a DualSense.

| Press | What it does | Where |
|---|---|---|
| **Select + A** | Opens [quick actions](#the-quick-action-dial) | Everywhere but PS5 and Switch |
| **Select + X** | Shows the next level of the [stats overlay](/docs/stats) | Linux, Windows, Android, Apple devices |
| **Select + Y** | Mutes or unmutes your microphone | Android |
| **Select** alone, held | Presses the host's [guide button](#the-guide-button-xbox--ps--steam-and-quick-access) | iPhone, iPad, Apple TV, Game Mode |
| **L1 + R1 + Start + Select**, held for a second | [Leaves the stream](#leaving-with-a-controller) | Everywhere but PS5 |

A PS5 keeps the Create and PS buttons for itself, so the touchpad click takes their place. On a
Switch, Select is Minus and Start is Plus:

| To do this | PlayStation 5 | Nintendo Switch |
|---|---|---|
| Open quick actions | Touchpad click + Cross | Minus + A |
| Leave the stream: hold for a second | L1 + R1 + Options + touchpad click | L + R + Plus + Minus |
| Press Select on the host | Touchpad click + L3 | Minus |
| Press the guide button on the host | Touchpad click + R3 | **Guide button** in quick actions |

### Leaving with a controller

Hold **L1 + R1 + Start + Select** (LB + RB + Start + Back on an Xbox controller) for a second, on
any connected controller. The stream ends. An LG TV asks you first.

If you let go sooner, the stream goes on. Some devices then give you the mouse and keyboard back:

- **Linux and Windows:** press the same buttons again to return them to the stream. A window you
  made fullscreen during the stream also leaves fullscreen. In Game Mode, a short press does
  nothing.
- **Browser and Samsung TV:** the page also leaves fullscreen.

On Linux and Windows this shortcut needs [**Forward controllers**](/docs/client-settings#input) on.
With it off, press **Ctrl+Alt+Shift+D**.

### The guide button (Xbox / PS / Steam) and Quick Access

The guide button is the Xbox logo, the PS button or a Steam Deck's **Steam** button. On the host it
opens Steam's menu, or the Xbox Game Bar on Windows.

Some devices keep this button for their own menus. There, hold **Select** by itself:

- **Hold it for about half a second and let go.** The host sees one press of the guide button.
- **Hold it for longer than a second.** The host's guide button stays pressed until you let go. On a
  SteamOS host this opens the **Quick Access Menu**.

A quick tap of Select still goes to the game, at the moment you let go. Select pressed together with
another button never presses the guide button.

| Device | The real guide button | Holding Select |
|---|---|---|
| Linux, Windows, Mac, Android | Goes to the host | Is a normal Select |
| Steam Deck and other devices in Game Mode | Opens the device's own menu | Presses the host's guide button |
| iPhone, iPad, Apple TV | Opens the system's own menu | Presses the host's guide button |

- **To change where the real button goes**, use **Guide button** under **Settings → Controllers**,
  an advanced setting. On macOS 27, iOS 27 and iPadOS 27 or newer, also add Punktfunk to **Home
  Button Overrides** in the system's game controller settings. Punktfunk's **Controllers** settings
  link there.
- **To get a normal Select back**, remove the **Guide button** row under **Settings → Input →
  Shortcuts**.
- **If a menu opens on both sides**, Steam or the Xbox Game Bar on your own device reacts to the
  button too. Turn that off there.
- **Without the button**, choose **Guide button** or **Quick access menu** in quick actions. The
  second one needs Steam on the host. A Steam Deck's Punktfunk panel has [**Steam menu on host** and
  **Quick access on host**](/docs/steam-deck#controls-while-streaming).

## With a TV remote

| | Apple TV | LG TV | Android TV, as a mouse |
|---|---|---|---|
| Move the pointer | Swipe on the touch surface | Point the remote | Arrows |
| Left click | Click the touch surface | Click | **Select** |
| Right click | **Play/Pause** | **Red** | **Play/Pause** |
| On-screen keyboard | — | **Blue** | Hold **Play/Pause** |
| Next level of the stats overlay | Hold **Play/Pause** for half a second | **Green** | — |
| Esc on the host | — | **Back** | — |

On Android TV, hold **Select** for about a second to use the remote as a mouse. Do it again, or
press **Back**, to stop. Otherwise the arrows and **Select** are the host's arrow keys and Enter.

## Quick actions [#the-quick-action-dial]

Quick actions are six buttons in a circle over the stream. The button in the middle opens a list
with every action, the stream's resolution and its refresh rate. In the browser and on a Samsung TV,
quick actions are a list from the start.

The [first table](#getting-your-input-back) shows how to open them. There are a few more ways:

- **With two fingers:** put them on the picture and turn them like a knob, on Android, iPhone, iPad
  and a touchscreen on Linux or Windows. They open after about 30 degrees.
- **iPhone and iPad:** tap the button in the corner while it shows. In **Touch passthrough**, pull
  two fingers in from a side edge.
- **Mac:** choose **Stream → Quick Actions** in the menu bar.
- **Apple Vision Pro:** look at the small bar above the stream and choose the first button.
- **Android:** to stop **Back** from opening them, turn off **Back opens quick actions** under
  **Settings → Input**.

While quick actions are open, the host gets no input:

| | Choose a button | Press it | Back to the middle | Close |
|---|---|---|---|---|
| Controller | Left stick or D-pad | **A** | **Y** | **B** |
| Keyboard | Arrows or **Tab** | **Enter** | — | **Esc** |

### What they can do

To choose your six buttons, open **Quick actions** under **Settings → Input** (on Apple TV, under
**Settings**).

| Group | Actions |
|---|---|
| Stream | **End stream** · **End game**, for a game this device started: it closes the game, then the stream · **Disconnect, keep the game running** |
| Input | **Touch mode** · **Keyboard** · [**Virtual controller**](/docs/input#virtual-controller) · [**Send text**](/docs/input#on-screen-keyboard), on Android, iPhone and iPad · **Guide button** · **Quick access menu** · [**Controller mouse**](/docs/input#controller-mouse) · **Controller type** · **Release input** · [**Mouse mode**](/docs/input#mouse-modes) · [**Clipboard sharing**](/docs/clipboard), on a Mac, iPhone or iPad |
| View | **Statistics** · [**Screens**](/docs/input#dual-screen-handhelds), for handhelds with two screens · **Fullscreen** · **Minimize**: the stream keeps running |
| Audio | **Microphone** · **Mute this stream**, on this device only |
| Host | **Sleep host** · **Restart host** · **Shut down host** ([Host power](/docs/host-power)). A Mac host offers only **Sleep host** |
| Key combinations | Keys you add yourself, such as Alt+F4. **Win** alone opens the host's Start menu |

- Actions that end or restart something ask for a second press.
- An action that can't run is dimmed, and says why when you choose it.
- **Controller type** changes the controller the game sees, for this stream only. Each press takes
  the next one: Automatic, Xbox 360, Xbox One, DualSense, DualShock 4, Steam Deck.

## Changing a shortcut

1. Open **Settings → Input → Shortcuts** (on Apple TV, **Settings → Quick actions**). Choose a row,
   or **Add shortcut**.
2. **Does**: choose a quick action, a host action, a key combination, or **Quick actions** itself.
3. **Press**: choose **Record** and press the buttons or keys, or **Choose** them from a grid.
4. **Fires on**: choose **Press**, or **Hold** for a second.
5. Choose **Save** (**Add** for a new one). The controller interface saves each change as you make
   it.

The change applies from the next stream. **Remove** deletes a row, and **Reset to defaults** brings
back the shortcuts on this page. While you edit a [preset](/docs/presets-and-links), you change that
preset's shortcuts. Touch gestures and remote buttons are marked **Fixed** and can't be changed.

What a shortcut can be:

- **One controller button** works only when held. A short press still goes to the game.
- **Two or more controller buttons** can be a press or a hold, or one of each: the press runs if you
  let go before a second is over.
- **On a keyboard**, use Ctrl, Alt or Shift with another key, or a function key alone. ⌘ and Win
  can't be part of a shortcut.
- **A shorter shortcut blocks a longer one.** With Select + A in use, you can't add Select + A + B.
- **A held key combination stays pressed** until you let go. With Alt+Tab on a hold, the host's task
  switcher stays open. **Guide button** and **Quick access menu** work the same way.

**What the game sees:** the game gets each button of a shortcut as you press it, except the last
one. With Select + A, it sees Select but never the A. If you let go of a hold too early, the game
gets the last button too, as a short tap.
