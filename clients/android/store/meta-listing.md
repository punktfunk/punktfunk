# Meta Horizon Store listing

What goes into the Meta Horizon Developer Dashboard for the Quest build, and the one-time setup
that turns on its CI upload. The Quest APK is the Android client built with `-Pquest`
(`app/build.gradle.kts`, `app/src/quest/AndroidManifest.xml`).

## What the Quest build changes

- minSdk 32 and arm64-v8a only: Meta accepts minSdk 29–34 and checks for 64-bit.
- `com.oculus.supportedDevices` = `quest2|questpro|quest3|quest3s`, `installLocation="auto"`,
  head tracking optional, `excludeFromRecents` on the launch activity: Meta's release manifest
  rules.
- A 1280×720 dp default panel instead of Horizon OS's 1024×640 dp: 16:9, and more pixels for the
  picture.
- No `KeyCaptureService`. Meta prohibits `BIND_ACCESSIBILITY_SERVICE` and fails the upload on it.
  Alt+Tab, the Windows key and the language key stay with Horizon OS; the launch prompt and the
  Settings row are hidden.

Package name and signing key are the Play/sideload ones, so a Quest with the sideloaded APK takes
the store build as an ordinary update.

## One-time setup

1. Sign in at <https://developers.meta.com/horizon/> with the Meta account that will own the
   listing. Create an organization (the team name is shown on the store page, e.g. `unom`) and
   accept the developer agreement.
2. **Create app** → platform **Meta Horizon Store** → name `Punktfunk`. The name must be unique on
   the store.
3. Development → **API**: copy the **App ID** and the **App Secret**.
4. On git.unom.io, `unom/punktfunk` → Settings → Actions:
   - Variables: `META_APP_ID` = the App ID.
   - Secrets: `META_APP_SECRET` = the App Secret.

   The next main push that builds Android uploads the Quest APK to the **alpha** channel; a
   `vX.Y.Z` tag uploads to **beta**. Both CI steps are skipped while `META_APP_ID` is unset.
5. Release channels → alpha → add testers by email (up to 200, no review needed). They install
   from the store app on the headset.
6. Fill in the store listing from the sections below, then the content rating and privacy pages.
7. Put a build on Production and submit:
   - Dashboard: Release channels → move the beta build to **Production (Store)**, or
   - `ovr-platform-util set-release-channel-build --app-id <ID> --app-secret <secret>
     --age-group TEENS_AND_ADULTS --source-channel beta --destination-channel store`

   Then Submission → **Submit for Review**. Meta asks for two weeks before a planned launch date.

## Upload tool

CI downloads Meta's Linux `ovr-platform-util` and checks it against `OVR_SHA256` in
`.gitea/workflows/android.yml`. The download URL always serves the newest build, so the step fails
with a checksum mismatch when Meta ships one. Download it, check Meta's changelog, update the
digest.

Uploads declare `--age-group TEENS_AND_ADULTS`. `MIXED_AGES` adds Meta's under-13 obligations.

## Listing text

Limits: name 40, short description 500, long description 1500 characters. The long description
ends with the support period line (`clients/apple/store/README.md`).

Do not name or picture another headset or VR controller anywhere in the listing, the screenshots
or the trailer (VRC Functional.6, Assets.6).

### Name

```
Punktfunk
```

### Short description (EN)

```
Your gaming PC on your Quest: in a window beside your other apps, with low latency. Play with a gamepad or with mouse and keyboard. No account and no cloud.
```

### Short description (DE)

```
Dein Gaming-PC auf deiner Quest: im Fenster neben deinen anderen Apps, mit niedriger Latenz. Spiel mit Gamepad oder mit Maus und Tastatur. Ohne Konto und ohne Cloud.
```

### Long description (EN)

```
Punktfunk streams games from your own PC to your Quest with low latency. It plays in a window beside your other apps. Hosts run on Linux and Windows, and can create a virtual display at the resolution you pick. The host and every client app are open source, and our own QUIC-based protocol keeps latency low.

On Quest:
• Play in a window beside your other apps
• Use a Bluetooth gamepad, or mouse and keyboard
• Send your microphone to the host (optional)

More features:
• Browse the host's game library and launch games directly (experimental)
• Statistics: glass-to-glass latency measurement
• No account and no cloud: Punktfunk talks only to the computers you pair

You need a PC running the free Punktfunk host. Setup: docs.punktfunk.unom.io

Security updates until at least December 2031.
```

### Long description (DE)

```
Punktfunk streamt Spiele mit niedriger Latenz von deinem eigenen PC auf deine Quest – in einem Fenster neben deinen anderen Apps. Hosts laufen unter Linux und Windows und können ein virtuelles Display in der Auflösung anlegen, die du wählst. Host und alle Client-Apps sind Open Source, und unser eigenes, auf QUIC basierendes Protokoll hält die Latenz niedrig.

Auf der Quest:
• Spiel in einem Fenster neben deinen anderen Apps
• Mit Bluetooth-Gamepad oder mit Maus und Tastatur
• Gib dein Mikrofon an den Host weiter (optional)

Weitere Features:
• Durchsuche die Spielbibliothek des Hosts und starte Spiele direkt (experimentell)
• Statistiken: Glass-to-Glass-Messung der Latenz
• Ohne Konto und ohne Cloud: Punktfunk spricht nur mit den Rechnern, die du koppelst

Du brauchst einen PC mit dem kostenlosen Punktfunk-Host. Einrichtung: docs.punktfunk.unom.io

Sicherheitsupdates bis mindestens Dezember 2031.
```

## Details and specs

| Field | Value |
|---|---|
| Category / genre | Apps → Entertainment |
| Price | Free |
| Website | `https://punktfunk.unom.io` |
| Support | `https://docs.punktfunk.unom.io` |
| Privacy policy | `https://punktfunk.unom.io/legal/privacy` (same as Play; see `clients/apple/store/privacy-app-addendum.md`) |
| Supported controllers | Gamepad, keyboard and mouse; Touch controllers and hands work as a pointer |
| Player modes | Single user |
| Comfort | Comfortable (a flat window) |
| Internet | Not required: the host is on your network, or reached over your own VPN |
| Languages in app | English, German, Spanish, French, Italian, Portuguese (Brazil) |

## Content rating and privacy

- **IARC**: answer the questionnaire as for Play's content rating. The app shows only the user's
  own PC; it has no user-to-user chat, purchases or location.
- **Data Use Checkup**: not needed. Meta requires it only for apps using Platform SDK features,
  and the app uses none.
- **Privacy**: the app collects nothing and talks only to hosts the user pairs (no analytics, no
  crash reporting). Same answers as Play's Data safety form.

## Permission justifications

Meta reviews these four by hand. Paste one line each when the dashboard asks.

| Permission | Why |
|---|---|
| `RECORD_AUDIO` | Optional microphone passthrough to the user's PC, like a voice call. Asked at runtime, off by default. |
| `BLUETOOTH_CONNECT` | Connects to a Steam Controller 2 over Bluetooth LE, a third-party gamepad. Asked only when one is paired. |
| `POST_NOTIFICATIONS` | The ongoing-stream notification of a foreground service that keeps the stream's audio alive in the background. |
| `WAKE_LOCK` | Holds a Wi-Fi lock during a stream; Wi-Fi power save otherwise delays frames by a beacon interval. |

## Store assets

All PNG. The title on the branded art is the lockup from `assets/punktfunk-logo.svg`: the lens
over "FUNK". The lens is the "punkt", so the name is never typed out. Colours and tile are the
website's Open Graph card.

| Asset | Size |
|---|---|
| Icon | 512×512, opaque, square corners |
| Hero cover | 3000×900 |
| Cover landscape | 2560×1440 |
| Cover square | 1440×1440 |
| Cover portrait | 1008×1440 |
| Mini landscape | 1080×360 |
| Logo (optional) | up to 9000×1440, transparent |
| Screenshots | 5 × 2560×1440, no text, badge or branded art over them |
| Trailer (optional) | 30 s–2 min, 16:9, 1080p–2K, H.264/AAC MP4 |

The screenshots are the app at the Quest build's 1280×720 dp window, one set per listing language:
the stream and the desktop with the quick-actions ring open (the `quest` scenes of
`ScreenshotTest`), and the console's home, library and launch (`quest_shots` in pf-console-ui).
Meta refuses a headline over a screenshot, so the app's own UI has to say what each one shows.

## Policy notes

- Flat streaming is allowed from any source (App policy 3.2.1: "Rectilinear, video or
  non-immersive content, regardless of the streaming source"). The written-approval rule covers
  only immersive streaming.
- App policy 3.1.1 limits apps that open other apps' content to content the user already owns or
  that comes from a local source. The games are the user's own, on the user's own PC; say so if
  review asks.
