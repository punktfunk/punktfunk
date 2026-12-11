# Microsoft Store listing

Partner Center copy and submission answers for the Windows client. The package itself comes from
CI: see **Microsoft Store** in [`../packaging/README.md`](../packaging/README.md). Every claim
below is checked against the [support matrix](https://docs.punktfunk.unom.io/docs/support-matrix);
change the copy when that page changes.

## Submission answers

| Field | Answer |
|---|---|
| Category | **Games.** Store Policy 10.1 files products that mainly offer remote game play there. |
| Pricing | Free, all markets |
| Privacy policy | `https://unom.io/en/legal/privacy#punktfunk-apps` (de-DE: `https://unom.io/legal/privacy#punktfunk-apps`) |
| Website | `https://punktfunk.unom.io` |
| Support | `https://docs.punktfunk.unom.io` |
| Screenshots | 1366×768 or larger, PNG, at least one. They come from the shots repo, like every other store. |

**Age rating (IARC).** The app shows only what the player's own computer sends it. It has no
purchases, no ads, no chat between users, no location sharing and no account.

**Restricted capability `runFullTrust`** (Submission options → Restricted capabilities):

> Punktfunk is a Win32 desktop client that streams the player's own computer over their local
> network. It runs as full trust for Direct3D 11 and Vulkan video presentation, low-level keyboard
> hooks that send system shortcuts such as Alt+Tab to the remote computer while a stream has
> focus, WASAPI audio and microphone capture, and SDL3 game controller access, including DualSense
> touchpad, motion and adaptive triggers. It declares inbound firewall rules on private networks
> only, for host discovery on the local network and for the stream itself.

## Description (de-DE)

```
Punktfunk streamt deinen Gaming-PC auf diesen Windows-Rechner: in der Auflösung und Bildrate deines Bildschirms, über dein eigenes Netzwerk, ohne Konto und ohne Cloud.

Punktfunk hat zwei Hälften: den Host auf dem Rechner, von dem du streamst, und diese App auf dem Rechner, an dem du spielst. Der Host ist quelloffen und kostenlos. Er läuft auf Windows 11 (22H2 oder neuer), auf Linux und auf Macs mit Apple-Chip (macOS 15 oder neuer). Anleitungen und Quellcode findest du auf punktfunk.unom.io.

EIN EIGENES DISPLAY FÜR JEDEN STREAM

Der Host legt für jede Verbindung ein virtuelles Display an, genau in der Auflösung und Bildrate, die dieser Rechner meldet. Nichts wird skaliert, es gibt keine schwarzen Balken, und deine echten Monitore bleiben, wie sie sind.

SCHNELL VON ANFANG BIS ENDE

Die App dekodiert in Hardware, über Vulkan Video oder D3D11VA: H.264, HEVC und AV1. HDR kommt an, sobald Windows deinen Bildschirm im HDR-Modus betreibt. Mit Full Chroma (4:4:4) bleibt auch kleine Schrift scharf, auf Grafikkarten, die 4:4:4 in Hardware dekodieren.

AM SCHREIBTISCH UND AUF DEM SOFA

• Maus und Tastatur gehen durch. Strg+Alt+Umschalt+Q gibt sie wieder frei.
• Mehrere Controller gleichzeitig, mit Rumble. Beim DualSense und DualShock 4 kommen Touchpad und Bewegungssensor im Spiel an, und am echten DualSense spielen adaptive Trigger und Lightbar mit.
• Raumklang in 5.1 und 7.1, dein Mikrofon als Headset am Host und eine gemeinsame Zwischenablage für Text und Bilder.
• Punktfunk Console: eine Oberfläche für den Controller, gemacht für Fernseher und HTPC (auf x64-PCs).

DEINE BIBLIOTHEK, DEIN NETZWERK

Die Spiele deiner Hosts erscheinen als Bibliothek mit Artwork und starten direkt. Hosts im Netzwerk findet die App von selbst, und einen schlafenden PC weckt sie per Wake-on-LAN. Beim ersten Mal koppelst du einmal mit einer PIN, danach verbindet sich die App ohne Konto und ohne Login. Presets merken sich pro Host, wie du streamst, und ein Geschwindigkeitstest schlägt eine passende Bitrate vor. Ein Overlay zeigt Bildrate, Bitrate und Latenz.

STEAM

Eine App aus dem Microsoft Store lässt sich in Steam nicht als Nicht-Steam-Spiel hinzufügen. Wie du Punktfunk aus Steam heraus startest, steht unter docs.punktfunk.unom.io/docs/install-client.

Kein Konto. Keine Cloud. Keine Telemetrie.

Sicherheitsupdates bis mindestens Dezember 2031.
```

## Description (en-US)

```
Punktfunk streams your gaming PC to this Windows computer: at your display's resolution and refresh rate, over your own network, with no account and no cloud.

Punktfunk comes in two halves: the host on the computer you stream from, and this app on the computer you play on. The host is open source and free. It runs on Windows 11 (22H2 or later), on Linux, and on Macs with Apple silicon (macOS 15 or later). Guides and source code are at punktfunk.unom.io.

A DISPLAY OF ITS OWN FOR EVERY STREAM

For every connection, the host creates a virtual display at exactly the resolution and refresh rate this computer reports. Nothing is scaled, there are no black bars, and your real monitors stay as they are.

FAST FROM END TO END

The app decodes in hardware, through Vulkan Video or D3D11VA: H.264, HEVC and AV1. HDR comes through whenever Windows runs your display in HDR mode. Full chroma (4:4:4) keeps small text sharp, on graphics cards that decode 4:4:4 in hardware.

AT THE DESK AND ON THE COUCH

• Mouse and keyboard pass straight through. Ctrl+Alt+Shift+Q releases them.
• Several controllers at once, with rumble. On a DualSense or DualShock 4, the touchpad and motion sensor reach the game, and on a real DualSense the adaptive triggers and lightbar play along.
• 5.1 and 7.1 surround sound, your microphone as the host's headset, and a shared clipboard for text and images.
• Punktfunk Console: an interface for the controller, made for TVs and HTPCs (on x64 PCs).

YOUR LIBRARY, YOUR NETWORK

Your hosts' games appear as a library with artwork, ready to launch. The app finds hosts on your network by itself and wakes a sleeping PC over Wake-on-LAN. The first time, you pair once with a PIN; after that the app connects with no account and no login. Presets remember how you stream each host, and a speed test suggests a bitrate that fits your network. An overlay shows frame rate, bitrate and latency.

STEAM

Steam can't add an app from the Microsoft Store as a non-Steam game. How to start Punktfunk from Steam is at docs.punktfunk.unom.io/docs/install-client.

No account. No cloud. No telemetry.

Security updates until at least December 2031.
```

## Search terms

Partner Center takes seven. The name is indexed already.

- de-DE: `Game-Streaming`, `Remote Play`, `Remote-Desktop`, `Controller`, `niedrige Latenz`, `HDR`, `Open Source`
- en-US: `game streaming`, `remote play`, `remote desktop`, `controller`, `low latency`, `HDR`, `open source`
