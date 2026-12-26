---
title: Mouse, touch and pen
description: Mouse modes, scrolling, touch modes, the controller mouse, the virtual controller, second screens and stylus input.
---

Drive the host with a mouse, a touchscreen, a controller or a pen. The settings named here are in
your client's **Input** settings; see [Client settings](/docs/client-settings#input). The keys
that give your input back, the controller chords and the quick-action dial are on
[Shortcuts and quick actions](/docs/shortcuts).

## Mouse modes

**Mouse input** picks one of two modes:

| Mode | Pointer | Use it for |
|---|---|---|
| **Capture (games)** | Locked to the stream. Only relative motion is sent | Mouse-look in games. Default on Linux, Windows and macOS |
| **Desktop (absolute)** | Moves freely in and out of the stream; its position is sent | Remote desktop work. Default on Android |

In both modes the only cursor over the stream is the host's. With **Capture system shortcuts**
on, Alt+Tab and the Windows/Super key (⌘ shortcuts on a Mac) go to the host while input is
captured. That holds in Desktop mode too, until you click another window on your own device.

Switch modes during a stream with **Ctrl+Alt+Shift+M** (**⌃⌥⇧M** on a Mac). Android has no
mode switch: **Ctrl+Alt+Shift+Q** captures or releases the mouse instead. On an iPad, **Capture
pointer for games** locks a mouse for mouse-look; it needs the stream fullscreen and in front.

- **On a gamescope host the mouse stays captured**, whichever mode you picked. When the box
  switches to its desktop, your mode applies (see [gamescope](/docs/gamescope)).
- **Hosts that send their cursor separately:** the Linux and Windows clients switch to relative
  motion while a host app grabs or hides the pointer, and back when it lets go. The mouse-mode
  shortcut overrides this until the host app next grabs or lets go of the pointer.

## Pointer speed

In **Capture (games)** your mouse reaches the host as its own counts, as if it were plugged into
the host. The host's mouse settings decide how far and how fast the pointer travels. Set the
speed there; no client has a sensitivity setting.

| Host | Where the stream's mouse takes its speed |
|---|---|
| Windows | **Settings → Bluetooth & devices → Mouse**: pointer speed and **Enhance pointer precision** |
| KDE Plasma | **System Settings → Mouse & Touchpad**, device **Punktfunk Mouse**: a speed and acceleration of its own |
| GNOME | **Settings → Mouse & Touchpad**: the speed and acceleration every mouse shares |
| Sway, Hyprland | The compositor's input settings for the device named `Punktfunk Mouse` (Sway: `4617:20557:Punktfunk_Mouse`) |
| gamescope, a headless Linux session | One pixel a count, as gamescope moves a plugged-in mouse. No setting |
| macOS | One point a count, with no acceleration. With the virtual mouse on: **System Settings → Mouse** |

- On Linux the **Punktfunk Mouse** appears with the first input a client sends and stays until
  the host stops. Its buttons and wheel follow the host's mouse settings too: left-handed
  buttons, natural scrolling.
- Out of the box KDE Plasma moves it one pixel a count, with no acceleration. GNOME, Sway and
  Hyprland accelerate it like any mouse: a fast stroke travels up to twice as far.
- A Mac host started with `PUNKTFUNK_HID_INPUT=1` in its environment adds a virtual mouse and
  keyboard, which games that read input through Apple's GameController also see. The host's
  signature needs the HID virtual device entitlement. Without it, the host moves the pointer one
  point a count, as in the table.
- A game that reads the mouse directly gets the counts untouched on every host, so its own
  sensitivity applies, as it does to a mouse on the host.
- The Linux, Windows, Mac, iPhone, iPad and Android clients send counts. A mouse on a TV or game
  console client moves a Linux host's pointer one pixel a count.
- A browser sends your device's own pointer travel, with its speed and acceleration. **Raw mouse
  input** in the browser's settings sends the mouse's counts instead. A Linux host moves the
  pointer one pixel for each unit of either.
- **Desktop (absolute)** follows your own pointer, at your device's speed.

Too fast or too slow? See [Input & controllers](/docs/troubleshooting-input#the-pointer-is-too-fast-or-too-slow).

## Scrolling

Wheels, touchpads, touchscreens and controllers all scroll the host, with no setting to tune.
A flick's glide is the one your device produced, on every host. On GNOME, Sway, Hyprland and a
Mac host, a touchpad scrolls apps by the pixel, like a local one. KDE, gamescope and Windows take
only wheel steps from a remote device, so apps there move a touchpad scroll in lines or ticks.
Fingers on [the host's touchpad](#the-hosts-touchpad) scroll by the host's own touchpad settings
instead.

**Invert scroll direction** reverses every scroll you send, the controller mouse's included. To
flip it for one stream, open the dial's centre sheet and choose **Invert scroll direction**; your
saved settings stay as they are.

## The host's touchpad

A Windows or Linux desktop host shows your fingers to its OS as a touchpad of its own. A Mac host,
gamescope and a headless Linux session have no such touchpad, so there your device moves the
pointer itself.

| Your device | What reaches the host's touchpad |
|---|---|
| A touchscreen in **Trackpad** mode | Up to two fingers |
| A Mac's trackpad, with **Mouse input** on **Capture (games)** | Up to two fingers. Clicks stay your Mac's |
| An Android device's touchpad, with the mouse captured | Every finger and the pad's press |
| An iPad's trackpad | Pinch and rotate. Its motion and scroll stay a mouse's |

The host makes the pointer motion, the scrolling and the zoom from them, by its own touchpad
settings: pointer speed, scroll direction, tap to click. Change those on the host.

With **Invert scroll direction** on, your fingers stay off the host's touchpad and scroll as
that setting says.

## Touch modes

On a touchscreen (Android, iPhone, iPad, Linux, Windows), **Touch input** picks one of four
modes:

- **Trackpad** (default) — your finger moves the host cursor like a laptop touchpad. Lift and
  swipe again to cross a large screen.
- **Direct pointer** — the cursor jumps to your finger and follows it.
- **Touch passthrough** — every finger is sent as a real touch, with no gestures. Only for apps
  that understand touch.
- **Off** — touches on the stream don't reach the host. Use it with the
  [virtual controller](#virtual-controller), so a tap beside a button can't move the cursor.

Trackpad and Direct pointer share these gestures:

| Gesture | Does |
|---|---|
| Tap | Left click |
| Two-finger tap | Right click |
| Two-finger drag | Scroll |
| Tap, then press and drag; or press and hold, then drag | Held left drag |
| Three-finger tap | Cycle the [stats overlay](/docs/stats) |
| Three-finger swipe up / down (Android, iPhone, iPad) | Show or hide the [on-screen keyboard](#on-screen-keyboard) |
| Two-finger twist | Open the [quick-action dial](/docs/shortcuts#the-quick-action-dial) |

In **Off**, only the last three work.

In **Trackpad** mode on [the host's touchpad](#the-hosts-touchpad), a Windows host with tap to
click on makes the clicks itself. Its touchpad settings decide what a tap and a two-finger tap
do, a double tap and drag holds the left button, and press and hold does nothing.

**A Mac's touchscreen** needs no setting: while the stream has your mouse and keyboard, every
finger is sent as a real touch, gestures of three and more fingers included. So are fingers on an
iPad that extends the Mac through Sidecar. Release your input with **⌃⌥⇧Q** and the fingers are
the Mac's again.

On a host without touch passthrough, a tap on a Mac's touchscreen clicks and a swipe scrolls. In
**Desktop (absolute)** the click lands under your finger, in **Capture (games)** where the host's
pointer is.

Touch passthrough depends on the host:

| Host | Touch passthrough |
|---|---|
| KDE Plasma, GNOME | Full multi-touch |
| Windows 10 1809 and newer | Full multi-touch |
| macOS | As Sidecar does it: a tap clicks, a pan scrolls with momentum, a long press right-clicks and drags, two fingers scroll or pinch and rotate |
| Sway and other wlroots compositors, Hyprland, niri, Umbriel | Not supported: the client uses Trackpad and says so. On a Mac a tap clicks and a swipe scrolls |
| gamescope | One finger, as an absolute pointer ([gamescope](/docs/gamescope)) |

## On-screen keyboard

Your device's on-screen keyboard types on the host. On an Android phone or tablet, an iPhone or an
iPad, a row of buttons sits above it. It starts with the keys the keyboard lacks: **Esc**, **Tab**,
**Ctrl**, **Alt**, **Shift**, **Win**, the arrows, **Del**, **Home**, **End**, **PgUp**, **PgDn**
and **F1** to **F12**. Swipe the row sideways to reach them all. Press and hold a key to repeat
it, such as an arrow.

Tap **Ctrl**, **Alt**, **Shift** or **Win** to hold it for the next key, from the row or the
keyboard: **Ctrl**, then **c**, sends Ctrl+C. Tap it again to let it go. Hiding the keyboard lets
go of every held key.

On Android 9 and 10 the row sits at the top of the screen. On an iPad with a keyboard attached,
showing the keyboard brings up the row alone, along the bottom of the screen.

To choose the row's buttons, open **Quick actions** in settings, then **Keyboard row**. A button
is a key or any [quick action](/docs/shortcuts#the-quick-action-dial). To hide the row, turn off
**Show keyboard row** there.

| | Android | iPhone and iPad |
|---|---|---|
| Change a button | Tap it | Tap it |
| Move a button | Hold it, then drag it onto another | Tap **Edit**, then drag it |
| Remove a button | Tap it, then **Remove** | Swipe it away |
| Add a button | Tap **+** | Tap **Add** |

## Controller mouse

For a launcher, dialog or desktop that ignores controllers, fire **Controller mouse** on the
[dial](/docs/shortcuts#the-quick-action-dial). Each press moves the controller that opened the
dial to the next mode, and each stream starts with **Off**:

- **Off**: the controller plays.
- **Touchpad**: the controller still plays, and its touchpads move the host's pointer.
- **Full**: the whole controller drives the pointer, and the game sees an idle pad.

The touchpads work the same in both modes. A tap never clicks, so a thumb resting on the pad
mid-game fires nothing.

| Touchpad | Touchpad and Full |
|---|---|
| DualSense, DualShock 4 | Pointer — slide a finger, as on a laptop trackpad. Click for left click, click with two fingers for right click |
| Steam Deck, Steam Controller: right pad | Pointer; click for left click |
| Steam Deck, Steam Controller: left pad | Scroll; click for right click |

A controller without a touchpad plays on unchanged in **Touchpad**. In **Full**, the rest of the
controller works like this:

| Controller | Full |
|---|---|
| Left stick | Pointer — push further to move faster |
| Right stick | Scroll |
| A, right trigger | Left click; hold to drag |
| X, left trigger | Right click |
| Y | Middle click |
| B | Escape |
| D-pad | Arrow keys |
| Start | Enter |
| LB, RB | Ctrl, Alt (held) |
| Left stick click, right stick click | Shift (held), Space |
| Guide | Super / Windows key |

Select stays with the dial, so **Select + A** still opens it. The **Controller mouse** button is
dimmed with no controller connected, or when the host only lets this device send controller input.

## Virtual controller

On Android, iPhone and iPad, the dial's **Virtual controller** button draws a controller over the
stream. The host sees it as one more pad. Fingers on its controls drive the game; fingers
elsewhere still drive the touch mode. Set **Touch input** to **Off** to keep them from reaching
the host. Under **Quick actions** in settings, pick a **Layout**
(**Full**, **Sticks and shoulders**, **D-pad and face buttons**), set **Opacity** and **Scale**,
or use **Edit layout** to move, resize and hide controls, separately for wide and upright screens.

## Dual-screen handhelds

On an Android handheld with a second screen of 7 inches or less, or a foldable held half open,
the stream takes one screen and a panel takes the other. The panel holds the statistics, the
dial's actions, a trackpad, the virtual controller, and a keyboard that types on the host while
the handheld's own buttons stay on the game.

**Screen off**, below the panel's pages, turns the panel black. Touch it to bring the panel back. It
stays black for the next stream too.

**Screens**, on the dial or the panel, cycles three layouts: **Panel below**, **Picture below**
and **Across both**. **Across both** spreads one picture over the two screens, its top half above
and its bottom half below, and a touch on the lower screen lands on its half of the picture.

**Across both** suits a DS or 3DS emulator: set the emulator to a vertical layout with no gap,
and its two screens land on the handheld's two screens. A DS, 3DS or Wii U title launched from
the library starts in this layout.

The handheld remembers the layout for each second screen. A **Native display** resolution
follows the layout: the mode of the screen that shows the picture, or two of them stacked when
the picture spans both. The host switches mode during the stream where it can, otherwise at the
next connect.

## Foldable iPhone

Set a foldable iPhone down half open, like a laptop, and the stream splits at the hinge: the
picture takes the upright half and the flat half becomes a trackpad, or the
[virtual controller](#virtual-controller) while it is shown. Open the phone flat and the picture
takes the whole screen again. Held half open like a book, the stream doesn't change.

A **Native display** resolution follows the picture: the cover screen's mode when the phone is
shut, the inner screen's when it is open, and the upright half's while it is half open. A size
you picked stays as picked. With **Match window** on, the stream also follows a rotation and the
space the phone gives the app beside another one. The host changes mode mid-stream where it can.

## Pen and stylus

An Apple Pencil on an iPad and a stylus on Android reach the host as a pen, with pressure, tilt
and hover, so drawing apps on the host see a real pen. The buttons, the eraser and barrel roll
depend on the pen and the host:

| Client | What the pen sends |
|---|---|
| iPad | Apple Pencil: pressure, tilt, hover. Double-tap and squeeze do what the iPad's Pencil settings pick: the eraser choice switches between pen and eraser, off sends nothing, and any other choice clicks barrel button 2 (double-tap) or barrel button 1 (squeeze). A squeeze that runs a shortcut stays with iPadOS. Squeeze and barrel roll need an Apple Pencil Pro and iPadOS 17.5 or newer |
| Android | Active stylus: pressure, tilt, hover, the eraser and both barrel buttons. No barrel roll |
| [Moonlight](/docs/moonlight) | Whatever pen events your Moonlight app sends |
| Every other client | No pen input |

| Host | The pen appears as |
|---|---|
| Linux | A **Punktfunk Pen** tablet for the session, mapped by your compositor, with pressure, tilt, barrel roll, hover, the eraser and both barrel buttons. Needs `/dev/uinput`, the `input` group step of your [install guide](/docs/install). Not in gamescope or a headless session |
| Windows 10 1809 and newer | A system pen with pressure, tilt, rotation, hover, the eraser and one barrel button, so barrel button 2 does nothing |
| macOS | A tablet pen with pressure, tilt, rotation, the eraser and both barrel buttons |

Where the host takes no pen, the stylus works as a finger, without pressure or tilt. To turn pen
off for every client, switch off **Pen input** in the web console under **Host → Input**, or set
`PUNKTFUNK_PEN=0` in [`host.env`](/docs/configuration). It applies from the next session.
