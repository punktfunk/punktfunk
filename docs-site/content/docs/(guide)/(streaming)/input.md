---
title: Mouse, touch and pen
description: Use a mouse, a touchscreen, an on-screen keyboard, a controller or a pen on the host, and change how each one works.
---

Whatever your device has, you can use it on the host:

| You have | What it does on the host |
|---|---|
| A mouse and keyboard | Work as if plugged in. In a game the mouse stays in the picture, on a desktop it can move freely: [mouse modes](#mouse-modes) |
| A touchscreen | Moves the pointer like a trackpad, points directly, or sends real touches: [touch modes](#touch-modes) |
| A controller | Plays games without any setup. It can also [move the pointer](#controller-mouse) |
| Only a phone or tablet | Shows an [on-screen keyboard](#on-screen-keyboard) and a [virtual controller](#virtual-controller) over the picture |
| A pen | Draws with [pressure and tilt](#pen-and-stylus) |

The settings on this page are in the app under **Settings → Input** ([all of
them](/docs/client-settings#input)). To get your mouse and keyboard back during a stream, see
[Shortcuts and quick actions](/docs/shortcuts).

## Mouse modes

**Mouse input** has two modes:

| Mode | What the pointer does | Use it for | Default on |
|---|---|---|---|
| **Capture (games)** | Stays in the stream, so you can look around in a game without hitting the edge | Games | Linux, Windows, Mac |
| **Desktop (absolute)** | Moves freely in and out of the stream | Working on the host's desktop | Android, LG TV, browser |

Switch between them during a stream with **Ctrl+Alt+Shift+M** (**⌃⌥⇧M** on a Mac). On Android, press
**Ctrl+Alt+Shift+Q** to capture or release the mouse. On an iPad, **Capture pointer for games**
keeps the mouse in a stream that is fullscreen.

- **Alt+Tab and the Windows key** (⌘ shortcuts on a Mac) go to the host in both modes, until you
  release your input or click another window. **Capture system shortcuts** turns this off.
- **When a game takes the pointer** in Desktop mode, the Linux and Windows apps capture the mouse
  for you, and let it go when the game does.
- **On a host in Steam's Game Mode**, or another [gamescope](/docs/gamescope) session, the mouse is
  always captured. Your own choice applies again once the host shows its desktop.

Too fast or too slow? See [pointer speed](#pointer-speed).

## Scrolling

A wheel, a touchpad, two fingers on a touchscreen and a controller all scroll on the host. If your
device keeps scrolling for a moment after you lift your fingers, so does the host.

On GNOME, Sway, Hyprland and a Mac host, a touchpad scrolls smoothly. KDE Plasma, Steam's Game Mode
and Windows accept only wheel steps from another device, so a touchpad scrolls in small jumps there.

To scroll the other way, turn on **Invert scroll direction**. For one stream only, it is also in the
list behind the middle button of [quick actions](/docs/shortcuts#the-quick-action-dial).

## Touch modes

**Touch input** decides what your fingers do on Android, iPhone, iPad, Apple Vision Pro and a
touchscreen on Linux or Windows:

- **Trackpad** (default): your finger moves the pointer like on a laptop's touchpad. Lift it and
  swipe again to cross a large screen.
- **Direct pointer**: the pointer jumps to your finger and follows it.
- **Touch passthrough**: the host gets every finger as a real touch. Use it for apps made for touch.
- **Off**: touches on the picture do nothing. Use it with the [virtual
  controller](#virtual-controller), so a tap beside a button can't move the pointer.

In **Trackpad** and **Direct pointer**:

| Gesture | What it does |
|---|---|
| Tap | Left click |
| Two-finger tap | Right click |
| Two-finger drag | Scroll |
| Tap, then press and drag. Or press and hold, then drag | Drag with the left button held |
| Three-finger tap | Next level of the [stats overlay](/docs/stats) |
| Three-finger swipe up or down (Android, iPhone, iPad) | Show or hide the [on-screen keyboard](#on-screen-keyboard) |
| Turn two fingers like a knob | Open [quick actions](/docs/shortcuts#the-quick-action-dial) |

The last three also work in **Off**.

What **Touch passthrough** does depends on the host:

| Host | Touch passthrough |
|---|---|
| Windows 10 1809 and newer, KDE Plasma, GNOME | Every finger, as on a touchscreen |
| macOS | A tap clicks, a swipe scrolls, a long press right-clicks. Two fingers scroll, zoom and rotate |
| Steam's Game Mode | One finger, which works as the pointer |
| Sway, Hyprland, niri, Umbriel and similar desktops | Not available. The app uses Trackpad instead and says so |

**A Mac with a touchscreen** has no touch setting. While the stream has your mouse and keyboard, the
host gets every finger as a real touch, from an iPad connected through Sidecar too. Press **⌃⌥⇧Q**
and the fingers work on your Mac again. On a host without touch passthrough, a tap clicks and a
swipe scrolls.

## On-screen keyboard

Open it with **Keyboard** in [quick actions](/docs/shortcuts#the-quick-action-dial), or swipe up
with three fingers. What you type goes to the host.

On Android, iPhone and iPad, a row of extra keys sits above the keyboard: **Esc**, **Tab**,
**Ctrl**, **Alt**, **Shift**, **Win**, the arrows, **Del**, **Home**, **End**, **PgUp**, **PgDn**
and **F1** to **F12**. Swipe it sideways to see them all, and hold a key to repeat it. Tap **Ctrl**,
**Alt**, **Shift** or **Win** to hold it for the next key: **Ctrl**, then **c**, sends Ctrl+C. Tap
it again to let it go.

On an iPhone or iPad the keyboard sends each key as you press it, so Chinese, Japanese, Korean and
dictation need **Send text** in [quick actions](/docs/shortcuts#the-quick-action-dial) instead.
Write in the field that opens, then send it all at once. The field stays open for the next text, and
with nothing in it the button presses **Enter** on the host.

**Send text** is dimmed on a host that can't take text, such as GNOME before 50.1 or KDE Plasma
before 6.5 ([what each host can type](/docs/support-matrix#things-both-ends-have-to-agree-on)).
KDE Plasma 6.5 to 6.7 takes it, but while an input method runs there, characters that the host's
keyboard layout lacks are lost.

On Android 9 and 10 the row is at the top of the screen. On an iPad with a keyboard attached, the
row shows alone at the bottom.

In **Direct pointer** and **Touch passthrough** on an iPhone or iPad, the picture moves up while the
keyboard covers it, so the place you last touched stays in view. It follows once you lift your
finger, and goes back when the keyboard closes. In **Trackpad** it stays where it is.

To choose what is in the row, open **Quick actions** in settings, then **Keyboard row**. Each button
is a key or a quick action: tap one to change it. To move one, hold and drag it on Android, or tap
**Edit** on an iPhone or iPad. **Show keyboard row** turns the whole row off.

## Controller mouse

Some launchers and dialogs ignore controllers. Choose **Controller mouse** in [quick
actions](/docs/shortcuts#the-quick-action-dial) to move the pointer with the controller instead.
Each press takes the next mode, for the controller you opened quick actions with:

- **Off**: the controller plays the game. Every stream starts here.
- **Touchpad**: the controller plays the game, and its touchpad moves the pointer.
- **Full**: the whole controller works as a mouse, and the game sees nothing of it.

| Touchpad on | In Touchpad and Full |
|---|---|
| DualSense, DualShock 4 | Slide a finger to move the pointer. Click for a left click, click with two fingers for a right click |
| Steam Deck, Steam Controller: right | Slide to move the pointer, click for a left click |
| Steam Deck, Steam Controller: left | Slide to scroll, click for a right click |

A light tap on the touchpad never clicks. In **Full**, the rest of the controller works too:

| Controller | In Full |
|---|---|
| Left stick, right stick | Pointer (push further to move faster), scroll |
| **A** or right trigger | Left click; hold to drag |
| **X** or left trigger | Right click |
| **Y** | Middle click |
| **B** | Esc |
| D-pad, **Start** | Arrow keys, Enter |
| **LB**, **RB**, left stick click | Ctrl, Alt, Shift, for as long as you hold it |
| Right stick click | Space |
| Guide button | Windows key |

**Controller mouse** is dimmed when no controller is connected, and when the host's owner lets this
device use only a controller.

## Virtual controller

**Virtual controller** in [quick actions](/docs/shortcuts#the-quick-action-dial) draws a controller
over the picture, on Android, iPhone, iPad and Apple Vision Pro. The game sees it as one more
controller. A finger beside its buttons still moves the pointer; set **Touch input** to **Off** to
stop that.

Under **Quick actions** in settings, choose a **Layout** (**Full**, **Sticks and shoulders** or
**D-pad and face buttons**), the **Opacity** and the **Scale**. **Edit layout** moves, resizes or
hides single controls. Wide and upright screens keep separate layouts.

## Pen and stylus

An Apple Pencil and an Android stylus reach the host as a pen, with pressure and tilt, so drawing
apps there work as they would with a drawing tablet.

- **iPad:** pressure, tilt and hover. A double-tap or a squeeze does what you set for it in the
  iPad's Pencil settings: with an eraser choice it switches to the eraser and back, with other
  choices it clicks one of the pen's side buttons. A squeeze set to run a shortcut stays on the
  iPad. Squeeze and roll need an Apple Pencil Pro and iPadOS 17.5 or newer.
- **Android:** pressure, tilt, hover, the eraser and both side buttons. No roll.
- **[Moonlight](/docs/moonlight):** whatever your Moonlight app sends.
- **Other apps:** no pen.

| Host | What works there |
|---|---|
| Windows 10 1809 and newer | Pressure, tilt, roll, hover, the eraser and one side button |
| macOS | Pressure, tilt, roll, the eraser and both side buttons |
| Linux | Pressure, tilt, roll, hover, the eraser and both side buttons. Shows up as a **Punktfunk Pen** tablet. Needs the `input` group step of your [install guide](/docs/install). Not in Game Mode or a session with no monitor |

Where the host takes no pen, the stylus works like a finger. To turn the pen off for every device,
switch off **Pen input** in the web console under **Host → Input**. It applies from the next stream.

## Dual-screen handhelds

On an Android handheld with a second screen of up to 7 inches, or a foldable held half open, one
screen shows the picture and the other shows a panel. The panel has the statistics, quick actions, a
trackpad, the virtual controller, and a keyboard that types on the host while the handheld's buttons
keep playing.

**Screens**, in quick actions or on the panel, switches between three layouts: **Panel below**,
**Picture below** and **Across both**. The last one spreads the picture over both screens, for a DS
or 3DS emulator: set the emulator to a vertical layout with no gap, and each of its screens fills
one of yours. A DS, 3DS or Wii U game you start from the library opens this way by itself.

**Screen off**, below the panel's pages, turns the panel black. Touch it to bring it back. It stays
black in the next stream too.

The handheld remembers the layout for each second screen. With **Resolution** on **Native display**,
the picture always fits the layout.

## Glasses and monitors

Connect display glasses or a monitor to an Android phone or tablet. The picture goes to that screen
and the phone shows the [panel](#dual-screen-handhelds), open on the trackpad. You can hold the
phone upright while it shows the panel. With **Resolution** on **Native display**, the stream has
that screen's resolution and refresh rate.

**Screens**, in quick actions or on the panel, switches between **Other screen** and **Mirrored**.
With **Mirrored** the picture stays on the phone, and Android shows the phone on both screens. The
phone remembers the choice.

## Foldable iPhone

Set the phone down half open, like a laptop: the picture takes the upright half, and the flat half
becomes a trackpad, or the [virtual controller](#virtual-controller) while that is shown. Open it
flat and the picture fills the screen again. Held like a book, nothing changes.

With **Resolution** on **Native display**, the picture fits the part of the screen it is on. With
**Match window** on, it also follows a rotation, and the space the phone gives the app beside
another one.

## Pointer speed

In **Capture (games)**, the host treats your mouse as one plugged into it, and adds its own speed
and acceleration. So you set the speed on the host. A game that reads the mouse itself ignores that
setting; use the sensitivity in the game.

| Host | Where to set the speed |
|---|---|
| Windows | **Settings → Bluetooth & devices → Mouse**: pointer speed and **Enhance pointer precision** |
| KDE Plasma | **System Settings → Mouse & Touchpad**, device **Punktfunk Mouse** |
| GNOME | **Settings → Mouse & Touchpad**, shared by every mouse |
| Sway, Hyprland | The compositor's settings for the device `Punktfunk Mouse` (Sway: `4617:20557:Punktfunk_Mouse`) |
| Steam's Game Mode, and games you start from a Linux host's library | **Host** → **Game Mode** → **Mouse speed** in the web console |
| macOS, a Linux session with no monitor | No setting. The pointer moves one pixel for each step the mouse reports |

- **On a Linux host**, the **Punktfunk Mouse** appears in the settings once a device has sent input,
  and stays until the host stops. Left-handed buttons and natural scrolling apply to it too. KDE
  Plasma starts it without acceleration; GNOME, Sway and Hyprland start it with.
- **Mouse speed in the web console** is for [gamescope](/docs/gamescope), which Game Mode and
  library games run in. It changes how fast the camera turns too, and takes effect during the stream.
  If you set [Dedicated game sessions](/docs/virtual-displays#dedicated-game-sessions) to **Auto**,
  library games open on the desktop, whose own setting then applies.
- **On a Mac host**, `PUNKTFUNK_HID_INPUT=1` in [`host.env`](/docs/configuration) adds a virtual
  mouse and keyboard for games that read input through Apple's GameController. The speed then comes
  from **System Settings → Mouse**.
- **In Desktop (absolute)**, the pointer follows the one on your device, at your device's speed.
- **In the browser**, your device's own speed and acceleration are included. **Raw mouse input** in
  the settings there leaves them out.
- **On a TV or a game console**, the mouse moves a Linux host's pointer one pixel for each step.

## The host's touchpad

A Windows or Linux desktop host sees some of your touches as fingers on a touchpad of its own. The
host's touchpad settings then decide the pointer speed, the scroll direction and what a tap does.
That is so for:

- a touchscreen in **Trackpad** mode
- a Mac's trackpad, with **Mouse input** on **Capture (games)**
- an Android device's touchpad, with the mouse captured
- pinching and rotating on an iPad's trackpad

If tap to click is on in a Windows host's touchpad settings, Windows decides what a tap and a
two-finger tap do. To drag there, tap twice and keep your finger down; press and hold does nothing.

With **Invert scroll direction** on, or on a Mac host or in Steam's Game Mode, your device moves the
pointer itself instead.
