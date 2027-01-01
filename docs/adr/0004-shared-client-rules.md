# 0004 — Where a client rule lives

Status: accepted, 2026-12-29.

## Context

Some rules must give every client the same answer: what a link means, which saved host an advert
is, what a button chord does. The desktop apps, the console and the TV clients run them in Rust
(`pf-client-core`). The Apple and Android apps kept Swift and Kotlin copies, held to the Rust by the
vector files in `clients/shared/`. Both apps link `pf-client-core` too, so a copy is a choice.

## Decision

1. **Screens, settings and presets are native.** They follow their platform and are never shared.
2. **A rule moves to Rust when its input and output are plain values.** It crosses as JSON, once
   for each app, in the shape its vector file states. The app's tests read that shape and need no
   native library.
3. **A rule stays a copy when the app needs its types anyway**: to draw them, to save them, or in a
   process that links no Rust. The iOS widget is one, and so is every Android JVM test. Its vector
   file is run by each copy.

| Rule | Where | Why |
|---|---|---|
| Management API calls, refusal texts | Rust | moved earlier |
| Player numbers | Rust | moved earlier |
| Reading a link | Rust, `deeplink::parse_json` | hostile text in, fields out; the copies had drifted on web addresses |
| Writing a link | copies | the iOS widget writes them and links no Rust |
| Finding the saved host a link names | copies | works on each app's own host record |
| Matching and merging saved hosts | copies | edits each app's own record, which the widget and the JVM tests read |
| Shortcuts | copies | the editors need the types and the saved form; the engine is 170 to 250 lines and would need a handle, a call on every button and a native library in the JVM tests |
| Console bridge messages | native | they are the JSON bridge to the shared console |
| Profile picker, overlay actions, start screen, game overrides | native | screens and settings; an unlock is signed in Rust |
| Wake, gyro, audio jitter, frame cadence | copies | small, each inside a platform's timer, sensor or audio loop |
| Video fit, render scale, resolutions, colour rows, controller maps | copies | tables and short sums of 100 to 150 lines |

## Consequences

- A change to the link grammar is one Rust change and its vector rows.
- A new shared rule starts in Rust. It gets a copy only for a reason in point 3.
- Rejected: loading the Rust library in Android's JVM tests to move more. Each run would first build
  it for the PC. Robolectric also loads the app once per Android version a test names, and Java
  loads a native library into one class loader only.
