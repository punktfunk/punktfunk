---
title: Build a screen in the console UI
description: How the controller interface is put together, which piece draws what, and how to add a screen, a row or a message that looks like the rest.
---

Learn how the controller interface is built, so a screen you add looks and behaves like the ones
around it. The crate is `crates/client/pf-console-ui`. It draws the host list, the games, the
settings and what lies over a stream, with Skia, and every client that has a controller interface
shows the same one.

## What draws a frame

A client app opens a window, reads the controller and asks the crate for a frame. From there each
layer knows only the one to its right:

```mermaid From the client app to the pixels
graph LR
  APP[Client app] --> SHELL[Shell] --> SCREEN[Screen] --> KIT[Kit] --> TOKENS[Tokens]
```

| Layer | What it does | Where |
|---|---|---|
| Shell | Keeps the stack of screens. Draws the background, the tabs, the hint bar, and what lies over a screen | `src/shell/` |
| Screen | One page: its state, what a button press does, what it shows | `src/screens/` |
| Kit | The pieces screens are made of: a pill, a list, a notice | `src/widgets/` |
| Element tree | Lays pieces out, moves focus between them, scrolls them | `src/el/` |
| Tokens | Sizes, inks, corners, gaps and times, each with a name | `src/theme/` |

The shell gives a screen a `Frame`, called `ui` in the code. It holds this frame's colours and says
whether motion is reduced. A screen also gets `fonts` and `k`.

`k` is the scale: how many pixels one design unit takes. A screen is designed 800 units high, and
`k` follows the window's height, so multiply every length by `k`. The width is whatever the window
has.

## Choose how to build it

```mermaid Which piece a new screen starts from
graph TD
  A{Rows of settings or actions?} -->|yes| L[MenuList]
  A -->|no| B{Does focus move in two directions?}
  B -->|yes| T[Element tree of kit pieces]
  B -->|no| C{Does it lie over a screen?}
  C -->|yes| S[Sheet, notice or toast]
  C -->|no| P[One painted element]
```

A **list** takes rows and does the rest: focus, scrolling, pointer, switches and sliders.

```rust
let rows = vec![
    RowSpec::toggle(label, on).with_icon("bell"),
    RowSpec::action(forget, true),
];
self.list.render(canvas, ui, rect, &rows, fonts, k, dt, true);
```

A **tree** lays out pieces in rows and columns. Give a piece an id and make it focusable, and the
controller, the pointer and the focus plate find it.

```rust
let row = El::row()
    .gap((space::CONTROL_GAP * k) as f32)
    .children(labels.iter().enumerate().map(|(i, label)| {
        Pill::new(Size::Control, Look::Quiet, label)
            .el(ui, fonts, k)
            .id(Id::new("verb", i))
            .focusable((Size::Control.h() * k / 2.0) as f32)
    }));
let frame = self.tree.layout(row, rect);
self.tree.paint_focus(canvas, ui, frame, k as f32, dt);
```

Use `.place(rect)` only for something that floats over its neighbours. Inside the flow, `row`,
`column` and `gap` keep it right at every width.

A **notice** says why there is nothing to show, and offers the way on:

```rust
let n = Notice { lead: Lead::None, title, line, buttons: &[retry] };
notice::draw(canvas, ui, fonts, &n, Stand::Screen, rect, k, t);
```

## Decide where a thing goes

| You have | Put it |
|---|---|
| A number two things must agree on | in `theme/tokens.rs`, with a name |
| A number one piece needs | as a constant at the top of that piece's file |
| A painter one screen uses | as a private function in that screen |
| A painter a second screen wants | in `widgets/`, and both screens call it |
| An icon, a controller drawing, a glyph | with its kind: `icons`, `pad_art`, `glyphs` |

A screen types no text size, no ink strength and no fade time of its own. CI counts them.

## Know the pieces

| Piece | Use it for |
|---|---|
| `Pill` | Every capsule: a button, a filter, the controller chip, a badge on a cover, a toast, a pill over video |
| `tag` | A player's number, on a square in the player's colour |
| `sheet` | A card over a screen or over video, with a title and its own hints |
| `notice` | Loading, empty, failed, and a takeover's words |
| `heading` | The words over a band of cards or a group of rows |
| `card` | A card's edge and its state: live, held, resting or offered |
| `avatar`, `cover`, `pad` | A face or a host's badge, a game's cover, a controller |
| `switch` | The switch in a row and in a pill |

Text has a named style, `fonts.at(Type::TITLE, k)`, and a rank, `ui.ink(Tone::SECOND)`. The ranks
are `FULL`, `TEXT`, `SECOND` and `THIRD`, and `OFF` for what can't be used.

## Keep the picture right

- **Width.** Half a screen is 710 units wide and a phone is 390. A row that can run out of room
  scrolls sideways and keeps its focused item in view.
- **Touch.** A focusable piece answers on at least 44 units, whatever size it is drawn at.
- **Corners.** A corner inside another is the outer corner less the space between them.
  `corner::nest(inner, pad)` gives the outer one.
- **Background.** People pick the background, so it may be dark, vivid or pale. Take every ink from
  `ui` and it follows. Over video the picture is the background: use the `Video` look, which is
  always light on dark.
- **Dimming.** Dim a piece with `ui.dim(share)`. Never use a layer for it: a layer costs a TV's
  graphics chip a round trip.
- **Motion.** Move things with a named spring from `anim::springs`. Under Reduce Motion a change
  still happens, without the travel.
- **Text.** Everything a person reads is a message in `l10n/messages`.

## Check your change

| To check | Run |
|---|---|
| The tests, on any OS | `cargo test -p pf-console-ui --locked` |
| What every screen looks like, at five sizes | `sh scripts/console-dump.sh <dir>` |
| What your change moved | `sh scripts/console-dump-diff.sh <before> <after>` |
| No new typed sizes or inks | `python3 scripts/console-token-census.py . --check` |

The dump writes one PNG per screen and needs no graphics card. Run it before your change and
after, and compare: a frame that differs is one you changed. Its `kit-*` frames draw every piece
in every state, on a dark and on a pale background. Add yours there.
