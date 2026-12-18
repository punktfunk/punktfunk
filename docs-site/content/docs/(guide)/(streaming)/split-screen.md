---
title: Split screen
description: Cut the screen into sides, play a different host or game on each, and move controllers between them.
---

Play up to four games in one window. Each side of the screen is a controller interface or one
stream of its own, and only the controllers on it steer it.

```mermaid Your screen cut into two sides: each controller steers only its own side
graph TD
  subgraph SCREEN[Your screen, cut into two sides]
    subgraph L[Left side]
      P1[Player 1<br/>DualSense] -->|steers| A[Aurora Drift]
    end
    subgraph R[Right side]
      P2[Player 2<br/>Xbox controller] -->|steers| B[Ember Keep]
    end
  end
```

Split screen is in the controller interface of the Mac, Linux and Windows apps. On Linux and
Windows that is **Punktfunk Console**. iPhone, iPad, Apple TV, Apple Vision Pro and the other
clients play one side. The screen starts as one side each time you open the app, and nothing
splits until you ask.

## Split the screen

1. **Open the map.** The map is the small panel where sides are opened, joined and closed. It
   opens inside the side you asked from, and only whoever opened it steers it. Over a stream, it is
   drawn over that side's picture:
   - In the controller interface, press **☰** on a controller. The hint at the bottom says
     **Split screen**.
   - Click that hint, or click the controller chip at the top right, shown while a controller is
     connected. This opens the map for your keyboard and mouse.
   - In a stream, **☰** belongs to the game. Open the
     [quick-action dial](/docs/shortcuts#the-quick-action-dial), choose its centre to open the
     sheet, then choose **Split screen**. A stream that wasn't started from the controller
     interface has no such row.
   - On the Mac, choose **Stream → Split screen** in the menu bar. This opens the map for your
     keyboard and mouse, in the side your keyboard is on. It also works in a stream that wasn't
     started from the controller interface.

   On the Mac, a map opened for your keyboard takes no keys. Steer it with the mouse: click a side
   to play there, **New side** to open one, or a button in the hint row.
2. **Choose New side.** With one side, the map opens on it, so **☰** and then confirm split the
   screen. The new side opens as a controller interface of its own, with you on it.
3. **Pick a host and a game** on the new side, as you always do.

A side never closes by itself. When its game ends, it shows the controller interface again. When
the last controller leaves a playing side, it says **Controller disconnected** and waits.

| Sides | Shape |
|---|---|
| Two | Side by side. **Stack** in the map puts one above the other, **Side by side** puts them back. |
| Three | One half and two quarters |
| Four | Four quarters |

A new side takes half of the side you open it from. From a side that is already a quarter, it
takes half of the largest side. At four sides, the map has no **New side**. Each side asks its
host for the size of its own part of the screen.

## Move a controller

A controller steers the side it is on. To move it, open the map with that controller, select the
side you want and confirm. The hint says **Play here**.

Each side in the map shows what it plays, or **In the menu**, and a tag for each controller and
for the keyboard on it. Your own side says **Your side**.

A controller that comes into use during a split opens a small map at the bottom of the window:
**Pick the side this controller plays on.** Until it picks one, it steers nothing. A controller
that disconnects leaves its side and picks again. No controller rests while the window is split.

Your keyboard and mouse follow the side you click or touch, as windows do. The map marks where
they are with a keyboard tag.

On the Mac, each app window has its own sides, and controllers follow the window in front.

## Close a side

1. Open the map and select the side. You close the side you are on, and any side with no
   controller on it.
2. Press **Close side** in the map's hint row.

A side that plays asks twice. The hint turns to **Press again to end** and the game's name, or to
**End stream — press again** when the host names no game. The second press ends the stream and
closes the side.

The controllers on a closed side land on the side next to it, which takes its room. The last side
can't close.

## HDR

On Linux and Windows, HDR belongs to the screen, not to a side. While two or more sides play, the
screen is HDR only if every stream is. When one plays SDR, Punktfunk asks every host for SDR, the stream already
playing included. It doesn't tone-map one side to match another.

Closing a side brings HDR back when no side left open is SDR by itself. A game ending doesn't. See
[HDR](/docs/hdr) for what a stream needs to be HDR.

On the Mac, each side keeps its own HDR or SDR. macOS shows both side by side, so one SDR stream
doesn't change the others.

## Sound, microphone and clipboard

| What | Where it goes |
|---|---|
| Sound | Every side plays. In stereo, a side's sound leans toward its half of the screen. |
| Microphone | The side that turned it on last, by starting a stream with it on or by unmuting it. The other sides' microphones are muted. |
| [Clipboard](/docs/clipboard) | The side your keyboard is on, once **Share clipboard** is on for its host. |
