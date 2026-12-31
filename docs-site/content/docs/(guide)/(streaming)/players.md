---
title: Players and controllers
description: Connect a controller, see and change who is Player 1, 2 or 3, and what happens when a controller drops out of a game.
---

With one controller there is nothing to set up: turn it on, and it is Player 1. With more, every
controller gets a player number. Player 1 is the game's first controller, Player 2 its second.

You see and change the numbers on the **Controllers** tab of the [controller
interface](/docs/clients#the-controller-interface), the app's full-screen interface for a TV and a
controller.

```mermaid The Controllers tab: one column per controller, in number order
graph LR
  P1[Player 1<br/>DualSense] --> P2[Player 2<br/>Xbox controller] --> R[No number<br/>not used yet]
```

The apps on Linux, Windows, the Steam Deck, Android and Apple devices let you change the numbers. On
LG and Samsung TVs, on game consoles and in the browser, controllers are numbered in the order the
tab lists them, and that can't be changed.

## Add a controller over Bluetooth

On Linux and Windows you can pair a controller in the controller interface, without a mouse:

1. On the **Controllers** tab, select **Add a controller**. The search runs for up to a minute,
   while you stay on this tab.
2. Put the controller in pairing mode, until its light blinks:
   - **PlayStation:** hold **PS** and **Create** together.
   - **Xbox:** hold the pair button on top.
   - **Nintendo Switch:** hold the sync button on top.
3. The controller shows up in the same column, with **Select to pair**. Select it.

If **Add a controller** says something else:

| It says | What to do |
|---|---|
| **Search ended** | Select it to search again |
| **Bluetooth is off** | Select it to turn Bluetooth on |
| **No Bluetooth adapter** | Plug a Bluetooth adapter into this device |
| **Bluetooth is blocked** | Allow Bluetooth in the app's permissions, then open the tab again |

In Steam's Game Mode, pair the controller in Steam's settings. On every other device, use the
device's own Bluetooth settings. It then shows up on the **Controllers** tab.

To check that the app gets every button, choose **Test controller** below the controller. On
a Samsung TV and in the browser, the tab doesn't have this test.
If a controller is connected and a game doesn't react to it, see [My controller does
nothing](/docs/troubleshooting-input#my-controller-does-nothing).

## How numbers are given

- **A new controller takes the next free number.** When two or more are in use, a notice says which
  player it is. A controller that was connected before the app started gets its number at its first
  press. So one that is only charging doesn't become Player 1.
- **Each number has a color**: blue, red, green, pink, orange, cyan, yellow, purple. In the
  controller interface, the controller's light shows its color, and its player lights show the
  number. In a stream, the game sets the lights.
- **A controller nobody uses loses its number** after 10 minutes, and the others move up. Its column
  says **Press a button to use it**. This doesn't happen during a game or in split screen.
- **During a game, no number changes.** A controller that joins takes the next free number. After
  the stream, everyone is numbered again.

Not sure which controller is yours? Press anything on it, and its column lights up. **Identify**, below
each controller, makes it rumble and flash.

## Change order

To change who is Player 1, everyone presses a button in turn:

1. On the **Controllers** tab, choose **Change order** below any controller.
2. The screen says **Player 1** and **Press any button on your controller**. Whoever should be
   Player 1 presses a button on their own controller.
3. The screen goes on to **Player 2**. Keep going until every player's column shows a controller.
4. Choose **Done** to keep the new order, or **Keep the old order** to leave it as it was.

A controller nobody presses comes after the others. **Change order** needs two or more controllers
in use, and isn't there during a game.

Your device remembers the order you set. The controllers in it always come first, in that order.
Controllers you never ordered come after them. The game sees the same order, even when Player 2 is
the first to press something.

**Forget this controller** takes a controller out of the remembered order. On Linux and Windows, two
things are different for a controller connected over Bluetooth:

- **Forget this controller** also removes the Bluetooth pairing. To use it again, pair it again.
- **Turn off** disconnects it. Press a button on it to connect it again.

## A controller drops out of a game

When two or more people play and a controller drops out, for example because its battery is empty,
its place in the game is held for 5 minutes. Nobody else moves up. The **Controllers** tab, and a note over the
stream, say **Reconnecting · place held 4:32**.

Turn the controller back on, or pick up another one, and carry on as the same player. If two places
are held, the lower number is taken first. After 5 minutes the game loses that controller.

When only one person plays, the game loses the controller at once, so it can pause.

## With Steam Input

When Steam Input is on, your device sees only Steam's own virtual controllers, and Steam decides the
order. The **Controllers** tab then says **Steam sets the order**, and you can't change the numbers in Punktfunk.
