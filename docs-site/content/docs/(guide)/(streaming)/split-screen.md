---
title: Split screen
description: Play up to four games in one window, each on its own part of the screen, with its own controllers.
---

Split screen divides the app's window into up to four parts, called sides. Each side has its own
controllers and plays its own game, from the same host or from different ones.

```mermaid Your screen divided into two sides: each controller steers only its own side
graph TD
  subgraph SCREEN[Your screen, divided into two sides]
    subgraph L[Left side]
      P1[Player 1<br/>DualSense] -->|steers| A[Aurora Drift]
    end
    subgraph R[Right side]
      P2[Player 2<br/>Xbox controller] -->|steers| B[Ember Keep]
    end
  end
```

It works in the [controller interface](/docs/clients#the-controller-interface) of the Linux, Windows
and Mac apps. All other apps play one stream at a time. The window has one side each time you open
the app.

## Split the screen

1. Press **☰** on a controller. The **Split screen** panel opens. It shows your sides, and only the
   controller that opened it steers it.
2. Choose **New side**. The screen splits, and the new side shows the controller interface with you
   on it.
3. Pick a host and a game there, as you always do.

There are other ways to open the panel:

- **With the mouse:** click the **Split screen** hint at the bottom of the controller interface, or
  the controller symbol at the top right.
- **During a stream**, where **☰** belongs to the game: open [quick
  actions](/docs/shortcuts#the-quick-action-dial), press the middle button and choose **Split
  screen**. This needs a stream you started from the controller interface.
- **On a Mac**, also with **Stream → Split screen** in the menu bar. It works in every stream. Then
  use the mouse in the panel: click a side to play there, or **New side** to open one.

A new side takes half of the side you open it from:

| Sides | How they are arranged |
|---|---|
| Two | Next to each other. **Stack** in the panel puts one above the other, **Side by side** puts them back |
| Three | One half and two quarters |
| Four | Four quarters |

Each side asks its host for a picture in the size of that side.

When a side's game ends, the side stays and shows the controller interface again. When its last
controller leaves during a game, the side says **Controller disconnected** and waits.

## Move a controller

Open the panel with the controller you want to move, select the side it should play on, and confirm
with **Move here**.

The panel shows what every side plays and who is on it. Your own side says **Your side**.

When someone turns on another controller, a small panel asks them to **Pick the side this controller
plays on.** The same happens when a controller disconnects and comes back. Until then the controller
does nothing. While the screen is split, no controller loses its [player
number](/docs/players#how-numbers-are-given) for lying unused.

Your keyboard and mouse play on the side you click or touch last. On a Mac, each window of the app
has its own sides, and controllers play in the window in front.

## Close a side

1. Open the panel and select a side: the one you are on, or one with no controller on it.
2. Choose **Close side**.
3. If a game is running there, the button changes and asks you to press it again. The second press
   ends the stream and closes the side.

The controllers on that side move to the side next to it, which takes over its space. The last side
can't be closed.

## HDR

On a Mac, each side has its own HDR or SDR.

On Linux and Windows, all sides share one: the picture is [HDR](/docs/hdr) only while every stream
is HDR. If one side plays SDR, the others change to SDR too. Once you close the last side that plays
SDR, they change back to HDR. Ending its game isn't enough; close the side.

## Sound, microphone and clipboard

| What | Where it goes |
|---|---|
| Sound | You hear every side. In stereo, a side on the left plays more on the left |
| Microphone | Goes to one side: the last one that turned it on. It is muted on the others |
| [Clipboard](/docs/clipboard) | Goes to the side your keyboard is on, if **Share clipboard** is on for its host |
