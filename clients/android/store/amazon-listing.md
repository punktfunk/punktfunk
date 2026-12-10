# Amazon Appstore listing

What goes into the Amazon Developer Console for Fire TV, and the one-time setup that turns on the
CI upload. Amazon gets the universal release APK that Play's sideload channel ships
(`app-release.apk`): no separate build, no manifest changes. The manifest already makes touch,
microphone and Wi-Fi optional, which is what Fire TV's device filter checks.

## How Amazon differs from Play

- **Amazon re-signs every APK** with a key of its own, one per developer account. A Fire TV with
  the sideloaded APK can't update to the store build: uninstall first, which forgets the paired
  hosts.
- **Fire OS only.** Fire TV devices on Vega OS (the Fire TV Stick 4K Select and later Vega models)
  run no Android apps. minSdk 28 also filters out Fire OS 6; Fire OS 7 (Android 9) and later
  install it.
- **No test track through the API.** Live App Testing is console-only, so CI uploads release tags
  only; canaries never reach Amazon.
- **The API takes APKs, not bundles,** and can't create an app: the first version goes through
  the console.

## One-time setup

1. Sign in at <https://developer.amazon.com> with an Amazon account that belongs to unom, not a
   personal shopping account. The account owner gets every store email. Developer name `unom`.
   A paid app can't be submitted until **My Settings → Tax Identity** has a finished Royalty Tax
   Interview and payment details are in.
2. **Apps & Services → Add new app → Android**, title `Punktfunk`.
3. **Upload** the APK attached to the latest Gitea release (`punktfunk-X.Y.Z.apk`).
   - Device support: keep the Fire TV and Fire tablet devices Amazon ticks. Untick Automotive.
   - Apply Amazon DRM: **No**. Appstore SDK: none.
4. Fill in the listing, details, content rating and images from the sections below. Submit.
5. **My Settings → API Access → Create a new security profile**.
   Copy the Client ID and Client Secret from its Web Settings, then attach the profile to the
   App Submission API on the API Access page.
6. On git.unom.io, `unom/punktfunk` → Settings → Actions:
   - Variables: `AMAZON_APP_ID` = the App ID on the app's page (`amzn1.devportal.mobileapp.…`).
   - Secrets: `AMAZON_CLIENT_ID`, `AMAZON_CLIENT_SECRET`.

From then on, a `vX.Y.Z` tag replaces the APK, sets the tag's Play "What's new"
(`docs/releases/whatsnew/`) as Recent changes in every listing language, and submits for review.

## When the upload step fails

- **HTTP 412**: the previous version is still in Amazon review. Upload this release's APK in the
  console once that review clears.
- The step reuses an edit left open, so a failed commit is picked up by the next tag. An edit
  started by hand in the console is submitted with the next tag too: finish or discard it before
  tagging.

## Listing text

Limits: short description 2,000 bytes, of which Fire TV shows the first 200 characters; long
description 4,000 characters, not shown on Fire TV. Plain text. The long description ends with
the support period line (`clients/apple/store/README.md`) and the Keyboard shortcuts paragraph
(`play-listing.md`), which discloses the accessibility service.

### Title

```
Punktfunk
```

### Short description (EN)

```
Stream games from your own PC to your Fire TV with low latency. Play with a gamepad, or with mouse and keyboard. No account and no cloud.
```

### Short description (DE)

```
Streame Spiele mit niedriger Latenz von deinem eigenen PC auf deinen Fernseher. Spiel mit Gamepad oder mit Maus und Tastatur. Ohne Konto und ohne Cloud.
```

### Long description (EN)

```
Punktfunk streams games from your own PC to your Fire TV with low latency. Hosts run on Linux and Windows, and can create a virtual display at the resolution you pick. The host and every client app are open source, and our own QUIC-based protocol keeps latency low.

On Fire TV:
• Find your PCs and pick a game with the remote
• Play with a Bluetooth gamepad, or with mouse and keyboard
• Surround sound and HDR, where your TV supports them

More features:
• Browse the host's game library and launch games directly (experimental)
• Statistics: glass-to-glass latency measurement
• No account and no cloud: Punktfunk talks only to the computers you pair

You need a PC running the free Punktfunk host. Setup: docs.punktfunk.unom.io

Security updates until at least December 2031.
```

### Long description (DE)

```
Punktfunk streamt Spiele mit niedriger Latenz von deinem eigenen PC auf deinen Fernseher. Hosts laufen unter Linux und Windows und können ein virtuelles Display in der Auflösung anlegen, die du wählst. Host und alle Client-Apps sind Open Source, und unser eigenes, auf QUIC basierendes Protokoll hält die Latenz niedrig.

Auf dem Fire TV:
• Finde deine PCs und such dir mit der Fernbedienung ein Spiel aus
• Spiel mit Bluetooth-Gamepad oder mit Maus und Tastatur
• Surround-Sound und HDR, wenn dein Fernseher sie unterstützt

Weitere Features:
• Durchsuche die Spielbibliothek des Hosts und starte Spiele direkt (experimentell)
• Statistiken: Glass-to-Glass-Messung der Latenz
• Ohne Konto und ohne Cloud: Punktfunk spricht nur mit den Rechnern, die du koppelst

Du brauchst einen PC mit dem kostenlosen Punktfunk-Host. Einrichtung: docs.punktfunk.unom.io

Sicherheitsupdates bis mindestens Dezember 2031.
```

### Product feature bullets (EN)

```
Low-latency game streaming from your own Linux or Windows PC
Gamepad, mouse and keyboard
Launch your PC's games from the couch
No account, no cloud, open source
```

### Product feature bullets (DE)

```
Game-Streaming mit niedriger Latenz von deinem eigenen Linux- oder Windows-PC
Gamepad, Maus und Tastatur
Starte die Spiele deines PCs vom Sofa aus
Ohne Konto, ohne Cloud, Open Source
```

## Details

| Field | Value |
|---|---|
| Category | Games (Amazon has no Entertainment category) |
| Price | Paid, all countries: "I will set my own list prices", each marketplace at the Play price |
| Website | `https://punktfunk.unom.io` |
| Support email | `support@unom.io` |
| Privacy policy | `https://punktfunk.unom.io/legal/privacy` (same as Play) |
| Controllers | Fire TV remote: supported. Game controller: supported, not required |
| Languages in app | English, German, Spanish, French, Italian, Portuguese (Brazil) |

## Content rating and privacy

Answer as for Play's content rating. The app shows only the user's own PC; it has no
user-to-user chat, purchases, ads or location, and collects nothing (no analytics, no crash
reporting).

## Store assets

From the brand exports and from where the other store images are composed, never new drawings or
raw captures. No transparency on the Fire TV assets.

| Asset | Size | Source |
|---|---|---|
| Fire TV app icon | 1280×720 PNG, key art inside the centred 882×448 safe area | Meta landscape cover, scaled |
| Fire TV background | 1920×1080 JPG or PNG, subject inside the centred 1214×830 safe area | Meta landscape cover, scaled |
| Fire TV screenshots | 3–10 × 1920×1080 JPG or PNG, landscape | Play's TV set, as is |
| Tablet screenshots | 3–10, 2560×1600 either way up among the sizes | Play's 10-inch tablet set, as is |
| Small / large icon | 114×114 and 512×512 PNG, if the console asks for them | the app icon export |

## Review notes

- **RECORD_AUDIO**: Amazon's Fire TV test criteria say an app must work without it. The mic
  uplink is optional and asked for at runtime; a refusal changes nothing else.
- **Accessibility service**: no Amazon rule names it, but the Device and System Abuse Policy
  forbids altering the device's own experience. If review rejects it, the fix is an Amazon build
  without `KeyCaptureService`.
- **HDMI disconnect** (test criterion 2.19): media must pause when the TV turns off or the input
  changes. A stream can't pause; say so if review asks.
