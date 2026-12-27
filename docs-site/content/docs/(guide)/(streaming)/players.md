---
title: Players and controllers
description: Connect a controller, see and change who is Player 1, 2 or 3, and what happens when a controller drops out of a game.
---

With one controller there is nothing to set up: turn it on, and it is Player 1. With more, every
controller gets a player number. Player 1 is the game's first controller, Player 2 its second.

You see and change the numbers on the **Controllers** tab of the [controller
interface](/docs/clients#the-controller-interface), the app's full-screen interface for a TV and a
controller.

```mermaid The Controllers tab: one card per controller, in number order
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
3. The controller gets a card of its own. Select it to pair.

If the card says something else:

| The card says | What to do |
|---|---|
| **Search ended** | Select it to search again |
| **Bluetooth is off** | Select it to turn Bluetooth on |
| **No Bluetooth adapter** | Plug a Bluetooth adapter into this device |
| **Bluetooth is blocked** | Allow Bluetooth in the app's permissions, then open the tab again |

In Steam's Game Mode, pair the controller in Steam's settings. On every other device, use the
device's own Bluetooth settings. It then shows up on the **Controllers** tab.

To check that the app gets every button, select the controller's card and choose **Test controller**.
If a controller is connected and a game doesn't react to it, see [My controller does
nothing](/docs/troubleshooting-input#my-controller-does-nothing).

## How numbers are given

- **A new controller takes the next free number**, and a notice says which player it is. A
  controller that was connected before the app started gets its number at its first press. So one
  that is only charging doesn't become Player 1.
- **Each number has a color**: blue, red, green, pink, orange, cyan, yellow, purple. In the
  controller interface, the controller's light shows its color, and its player lights show the
  number. In a stream, the game sets the lights.
- **A controller nobody uses loses its number** after 10 minutes, and the others move up. Its card
  says **Press a button to use it**. This doesn't happen during a game or in split screen.
- **During a game, no number changes.** A controller that joins takes the next free number. After
  the stream, everyone is numbered again.

Not sure which controller is yours? Press anything on it, and its card glows. **Identify**, in the
card's menu, makes the controller rumble and flash.

## Change your number

Select your controller's card on the **Controllers** tab, then step **Player** left or right. If
another controller has that number, the two swap.

Your device remembers the order you set. The controllers in it always come first, in that order.
Controllers you never ordered come after them.

The game sees the same order, even when Player 2 is the first to press something.

**Forget this controller**, in the same menu, takes a controller out of the remembered order. On
Linux and Windows, two things are different for a controller connected over Bluetooth:

- **Forget this controller** also removes the Bluetooth pairing. To use it again, pair it again.
- **Turn off** disconnects it. Press a button on it to connect it again.

## Change order

With three or four people, let everyone press in turn instead:

1. On the **Controllers** tab, select any controller's card and choose **Change order**.
2. The screen says **Player 1** and **Press any button on your controller**. Whoever should be
   Player 1 presses a button on their own controller.
3. The screen goes on to **Player 2**. Keep going until it says **Everyone has a number**.
4. Choose **Done** to keep the new order, or **Keep the old order** to leave it as it was.

A controller nobody presses comes after the others. **Change order** needs two or more controllers
in use, and isn't there during a game.

## A controller drops out of a game

When two or more people play and a controller drops out, for example because its battery is empty,
its place in the game is held for 5 minutes. Nobody else moves up. The card, and a note over the
stream, say **Reconnecting · place held 4:32**.

Turn the controller back on, or pick up another one, and carry on as the same player. If two places
are held, the lower number is taken first. After 5 minutes the game loses that controller.

When only one person plays, the game loses the controller at once, so it can pause.

## With Steam Input

When Steam Input is on, your device sees only Steam's own virtual controllers, and Steam decides the
order. The cards then say **Steam sets the order**, and you can't change the numbers in Punktfunk.
