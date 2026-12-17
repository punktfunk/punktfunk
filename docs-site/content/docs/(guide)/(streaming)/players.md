---
title: Player numbers
description: Which controller is Player 1, 2 or 3, how to change it, and what happens when a controller drops out of a game.
---

Every controller in use on your device has a player number. Player 1 is the game's first
controller, Player 2 its second, and so on. You see the numbers, and change them, on the
**Controllers** tab of the controller interface.

```mermaid The Controllers tab: one card per controller, in number order
graph LR
  P1[Player 1<br/>DualSense] --> P2[Player 2<br/>Xbox controller] --> R[No number<br/>resting on its cable]
```

The clients on Linux, Windows and the Steam Deck keep player numbers. On Android, Apple devices,
TVs and game consoles, the **Controllers** tab numbers the controllers in the order it lists them,
and the numbers can't be changed there.

## How numbers are given

- **One controller is always Player 1.** Turn it on and play.
- **A second controller takes the next number** when it connects, and a notice says which player
  it is. A controller that was already connected when the app started has no number until its
  first press, so one charging on its cable doesn't take Player 1 from the person playing.
- **Each number has a colour**: blue, red, green, pink, orange, cyan, yellow, purple. While the
  controller interface is up, a controller's light bar shows its number's colour, and player
  lights show the number. In a stream the game sets the lights.
- **Press anything** and, with two or more controllers in use, your controller's card glows, so
  you can tell which one is yours.
  **Identify**, in the controller's menu, rumbles it and flashes its light.
- **A controller left alone rests.** After 10 minutes without a press, and with no game running,
  it gives up its number: its card says **Press a button to use it**, and the others move up. A
  press brings it back.
- **While a game runs, no number changes.** A controller that comes into use mid-game takes a
  [held number](#a-controller-drops-out-of-a-game), else the next free one. When the stream ends,
  everyone is numbered again.

## Change your number

Select your controller's card on the **Controllers** tab to open its menu, then step **Player** left
or right. Stepping onto a number another controller has swaps the two.

Your device remembers the order you set. A controller in that order takes the first numbers
whenever it is in use, before controllers nobody placed. **Forget this controller** takes it out
of the order.

The host builds the game's controllers in that order as soon as one of them moves, so a game
started by Player 2 still sees Player 1 first. A controller nobody placed gets its place in the
game when it first moves.

## Change order

With three or four people, let everyone press in turn instead:

1. On the **Controllers** tab, select any controller's card and choose **Change order**.
2. The screen says **Player 1** and **Press any button on your controller**. Whoever should be
   Player 1 presses a button on their own controller. That press only takes the number; it
   doesn't move anything on screen.
3. The screen moves on to **Player 2**. Keep going until it says **Everyone has a number**.
4. Choose **Done** to keep the new order, or **Keep the old order** to leave it as it was.

A controller nobody presses keeps its place behind those that pressed. A resting controller that
nobody presses stays resting. **Change order** shows with two or more controllers in use, and not
while a game runs.

## A controller drops out of a game

When a controller drops out of a game that two or more people are playing, such as when its
battery runs out, its number is held for 5 minutes. The game keeps that controller, so nobody else
moves up. The card, and a note over the stream, say **Reconnecting · place held 4:32**.

Turn the same controller back on, or pick up another one, and it carries on as that player. With
two numbers held, the lower one is taken first. After 5 minutes the game's controller is removed.

A controller that drops while one person plays is removed at once, so the game can pause.

## Steam in front

With Steam Input on, your device sees only Steam's virtual controllers. Steam then sets the order:
the controllers are numbered in the order they connected, the cards say **Steam sets the order**,
and **Player** and **Change order** aren't offered.

## Use controller

Linux, Windows and the controller interface have no **Use controller** setting: every controller
that is pressed plays. A controller picked there in an earlier version moves to the front of the
remembered order, so it is Player 1 whenever it is in use. Apple devices keep **Use controller**; see
[Client settings](/docs/client-settings#controllers).
