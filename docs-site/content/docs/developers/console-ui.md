---
title: Build a controller interface screen
description: How the controller interface is put together, what a press goes through, and how to add a screen that looks and behaves like the ones around it.
---

The controller interface is what you see on a TV or a Steam Deck: the hosts, the games, the settings,
and everything that lies over a stream. In the code it is called the console UI, and it is one crate,
`crates/client/pf-console-ui`. It draws with Skia, a 2D graphics library, and every client that has a
controller interface shows this same one. A screen you add once appears in all of them.

## What draws a frame

A client app opens a window, reads the controller, and asks the crate for a frame. Inside the crate a
screen is three small things: a **state**, a function called `step` that changes it, and a
**component** that says how it looks. A press goes round them in one direction:

```mermaid One press, from the component to the picture
graph LR
  COMP[Component] -->|message| STEP[step] -->|new state| PROPS[Props] --> PIC[Picture]
```

- The component hears the press and sends a message, such as "row 3 was picked". It changes nothing
  itself.
- `step` takes the message, changes the state, and may ask for something: open another screen, show a
  toast, call the host. It is the only code that does.
- The props are what the component shows now, read from the state. When they changed, the component
  runs again and the picture follows.

So you can test what a screen does without drawing it, and change how it looks without touching what
it does. These are the parts of the crate:

| Part | What it does | Where |
|---|---|---|
| Shell | Keeps the stack of screens. Draws the background, the tabs, the hints at the foot, and what lies over a screen | `src/shell/`, `src/view/shell/` |
| Core | Decides what goes through several steps, such as a connect or waking a host | `src/core/` |
| Screens | One page each: the state and `step` in `<name>.rs`, the component in `<name>/view.rs` | `src/screens/` |
| Kit | The components screens are made of: a list, a pill, a notice | `src/view/kit/` |
| Painters | Draw one piece onto the canvas | `src/widgets/` |
| Tree | Keeps what stands on screen between frames, and moves focus, scrolling and motion | `src/render/` |
| Tokens | Sizes, inks, corners, gaps and times, each with a name | `src/theme/` |

Components are written with [Dioxus](https://dioxuslabs.com), a Rust library that works like React.
You need only its `rsx!` syntax, and `use crate::view::prelude::*` brings that in.

## Read a whole screen

The smallest one is `Feel`, a list of every vibration the console can play. This is its state and
`step`, from
[`src/screens/feel.rs`](https://git.unom.io/unom/punktfunk/src/branch/main/crates/client/pf-console-ui/src/screens/feel.rs):

```rust
#[derive(Default)]
pub(crate) struct FeelScreen;

/// OK on a row, or a step to either side of it: the row's cue plays.
pub(crate) struct Msg(usize);

impl ScreenState for FeelScreen {
    type Msg = Msg;

    fn step(&mut self, Msg(row): Msg, _: &mut Ctx, _: &mut Outbox) -> Option<MenuPulse> {
        MenuPulse::ALL.get(row).copied()
    }

    fn title(&self) -> String {
        "Feel".into()
    }

    fn hints(&self, _: &Ctx) -> Vec<Hint> {
        vec![
            Hint::new(HintKey::Confirm, pf_l10n::common::common_play()),
            Hint::new(HintKey::Back, pf_l10n::common::common_back()),
        ]
    }
}
```

`step` answers with the vibration to play. A step that asks for something puts it in the `Outbox`:
`fx.push(screen)` opens another screen, and `fx.toast` holds a line to show.

And this is how it looks, from `src/screens/feel/view.rs`:

```rust
fn view(_: ()) -> Element {
    let rows = MenuPulse::ALL.map(|cue| match cue {
        MenuPulse::Adjust(at) => RowSpec::slider(cue.name(), at.to_string(), f32::from(at) / 100.0),
        _ => RowSpec::action(cue.name(), true),
    });
    rsx! {
        List {
            rows: rows.to_vec(),
            onpick: |i| send(Msg(i)),
            onadjust: |(i, _)| send(Msg(i)),
        }
    }
}

impl Drawn for FeelScreen {
    type Props = ();
    const COMPONENT: fn(()) -> Element = view;

    fn props(&self, _: &Ctx) {}
}
```

Focus, scrolling, touch and the mouse come with `List`, so none of it is in the screen.

## Add your screen

1. Copy the two `feel` files to your screen's name and fill in its state, messages and rows.
2. Add one line to `screens!` in `src/screens.rs`.
3. Open it from the `step` of another screen:
   `fx.push(Screen::Feel(Hosted::of(FeelScreen)))`, with your names.
4. Add it to `every_screen_speaks_its_focus` in `src/shell/tests.rs`. The tests don't compile until
   you do.

## Choose how to build it

```mermaid Which piece a new screen starts from
graph TD
  A{Rows of settings or actions?} -->|yes| L[List]
  A -->|no| B{Text to read?}
  B -->|yes| P[Prose]
  B -->|no| C{Over another screen?}
  C -->|yes| S[Sheet or Picker]
  C -->|no| T[Rows and columns of kit pieces]
```

Most screens are a `List`. Where the content would be missing, a `Notice` says why and what to do
about it. This is how the choice of hosts for a preset does both:

```rust
if rows.is_empty() {
    return rsx! {
        Notice { line: console::console_preset_pin_empty(), stand: Stand::Screen }
    };
}
rsx! {
    List {
        rows,
        onpick: |i| send(Msg::Flip(i)),
        onadjust: |(i, by)| send(Msg::Set(i, by > 0)),
    }
    Foot {}
}
```

For anything else, put pieces into `row { … }` and `column { … }` with a `gap`. They keep the layout
right at every width, so nothing needs a position of its own.

## Know the pieces

| Component | Use it for |
|---|---|
| `List` | Rows: actions, switches, sliders, choices, text fields. `RowSpec` describes one row |
| `Pill` | Every capsule: a button, a filter, a value, a switch |
| `Notice` | Loading, empty or failed, with up to two buttons |
| `Prose` | Long text that scrolls |
| `Sheet`, `Picker` | A card over a screen or over the stream; a `Picker` is one that offers a list |
| `Tabs` | The sections of one screen |
| `Blurb`, `Foot` | A line of small print above the rows; the line below that explains the focused one |
| `Status` | What a form waits for, or why the last try failed |
| `Keyboard`, `KeyTray` | The on-screen keyboard; a tray of named keys |

Some things are painters without a component of their own, all in `src/widgets/`: `avatar` for a face
or a host's badge, `cover` for a game, `pad` for a controller, `heading` for the words over a group.

If nothing fits, write a painter: a small struct that implements `Painter` with a size and a `paint`
function. It holds data and keeps nothing between frames. A `paint { painter: … }` element puts it on
the screen.

## Decide where a thing goes

| You have | Put it |
|---|---|
| A number two things must agree on | in `theme/tokens.rs`, with a name |
| A number one piece needs | as a constant at the top of that piece's file |
| A painter one screen uses | as a private item in that screen |
| A painter a second screen wants | in `widgets/`, with its component in `view/kit/` |
| An icon, a controller drawing, a button glyph | with its kind: `icons`, `pad_art`, `glyphs` |

The parts stay apart by three rules, which CI checks with `scripts/ci/check-console-layers.sh`:

- Only `view/dx.rs` names Dioxus. Everything else uses the prelude.
- The file with a screen's state and `step` names nothing that draws.
- `core/` names nothing that draws either.

A screen also types no text size, no ink strength and no fade time of its own. CI counts those with
`scripts/console-token-census.py`.

## Keep the picture right

- **Units.** Everything is laid out for a screen 800 units high, and the width is whatever the window
  has. In a component every size is in these units. Only a painter works in pixels: it gets `k`, the
  number of pixels per unit, and multiplies by it.
- **Width.** Half a TV screen is 710 units wide and a phone is 390. Put a row that can run out of room
  in a sideways `scroll`, which keeps the focused item in view.
- **Touch.** Whatever size a focusable piece is drawn at, it answers on at least 44 units. The tree
  does that for you.
- **Text.** Text has a named style, such as `Type::TITLE`, and a rank that says how strongly it is
  inked: `Tone::FULL`, `TEXT`, `SECOND`, `THIRD`, or `OFF` for what can't be used.
- **Words.** Everything a person reads is a message in `l10n/messages`.
- **Corners.** Where one rounded corner sits inside another, both curves share a center.
  `corner::nest(inner, pad)` gives the outer one.
- **Background.** People pick the background, so it may be dark, vivid or pale. Take every ink from
  the `Frame` a painter gets (`ui`) and it follows. Over video, use the `Video` look, which is always
  light on dark.
- **Dimming.** Dim a piece with `ui.dim(share)`, never with a layer: a layer costs a TV's graphics
  chip an extra pass.
- **Motion.** Move things with a named spring from `anim::springs`. With Reduce Motion on, a change
  still happens, but nothing travels.

## Check your change

| To check | Run |
|---|---|
| The tests, on any OS | `cargo test -p pf-console-ui --locked` |
| What every screen looks like, at five sizes | `sh scripts/console-dump.sh <dir>` |
| What your change moved | `sh scripts/console-dump-diff.sh <before> <after>` |
| The three rules between the parts | `sh scripts/ci/check-console-layers.sh` |
| No new typed sizes or inks | `python3 scripts/console-token-census.py . --check` |

To test what a screen does, press buttons on it in a `Testbed`; the end of `feel.rs` shows how.

The dump writes one PNG per screen and needs no graphics card. Run it before your change and after,
and compare: a frame that differs is one you changed. The walk through the screens is `dump_walk` in
`src/shell/tests/shots.rs`; add your screen there. The `kit-*` frames show text styles, inks, corners
and shared pieces on a dark and on a pale background. They come from `src/gallery.rs`: add a new piece
to its `SHEETS`.
