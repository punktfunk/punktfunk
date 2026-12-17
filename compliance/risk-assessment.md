# Cybersecurity risk assessment

The assessment Article 13(2) of Regulation (EU) 2024/2847 asks for: what can go wrong with a
Punktfunk install, what the product does about it, and what stays. It covers every part in
[README.md](README.md#parts). Assessed 2026-12-01 against `main` after `v0.48.0`.

Review it at every minor release, and before any release that changes a listener, pairing, the
update path, or what a paired device or a plugin can do.

## What is protected

| Asset | Why |
|---|---|
| The host machine | A stream is remote control of it: screen, audio, keyboard, mouse, controllers |
| What crosses a stream | Everything on screen and everything typed, passwords included |
| Trust records | The host identity key, the paired-device list, the console password, the management token |
| The update path | Whoever controls it runs code on every host |
| The device that streams | It decodes video, audio and cursor data a host sends |

## Use

Intended: host and devices on one network the user trusts, a home network or a VPN. The user
documentation says so on its security page, its install pages and its hardening checklist.

Foreseeable, and assessed below:

- the stream port forwarded to the internet for a friend, which the documentation describes and
  advises against;
- the console or the management port reachable from a network of strangers;
- GameStream turned on for Moonlight;
- pairing turned off with `serve --open`;
- a plugin from an unknown source;
- a portable host on a public network.

## Attackers

| | Position |
|---|---|
| N | On the same network, not paired |
| I | On the internet, reaching a forwarded stream port |
| P | A paired device with less than full access |
| L | A program or plugin on the host machine that is not an administrator |
| H | A host that an app connects to |
| S | Between unom and the user: a mirror, a feed, the build |

## Risks

| # | Risk | From | Treatment | What stays |
|---|---|---|---|---|
| 1 | A device that was never admitted streams or sends input | N, I | Pairing is required by default. SPAKE2 over a one-time 4-digit PIN binds both certificate fingerprints, and a wrong guess uses up the PIN. Attempts are rate-limited. A knock from the internet can't be approved by name, only with a PIN armed for that device | `serve --open` admits anyone. It is off by default and the documentation limits it to a network the user controls |
| 2 | Someone reads or alters a stream | N, I | TLS 1.3 over QUIC with pinned certificates on both sides. Each media packet is sealed with AES-128-GCM or ChaCha20-Poly1305 under keys from the TLS exporter, and its header is authenticated | GameStream uses the legacy scheme of its protocol. It is off by default, and the host logs a warning while it is on |
| 3 | Someone takes over the console or the management API | N | The console refuses addresses outside private, link-local and VPN ranges. Its password is stored as an argon2id hash and guesses are throttled per address and overall. Admin calls need a token and come from the host machine only | A weak password chosen by the user |
| 4 | A paired device does more than it was given | P | Access levels and single grants, checked on the host. Temporary access ends with the session | A device with full control drives the machine. That is the product's function, and the documentation says so first |
| 5 | A plugin reads or changes what it should not | L | One sandbox per plugin: bubblewrap, Seatbelt or AppContainer. Catalog entries pin a package hash, and the catalog index is signed. A machine that can't build a sandbox runs no plugins | On macOS a plugin reaches services on the Mac's own loopback. The documentation states it |
| 6 | A hostile host attacks the app | H | The parsers a peer's bytes reach first (wire, control, bitstream, cursor, audio, RTSP) are fuzzed weekly. An app pins the host it paired with. A host reads only the clipboard formats the user offered | A flaw in a parser the fuzzer has not reached, or in the platform's own video decoder |
| 7 | A tampered update or download | S | The update manifest is Ed25519-signed against keys in the binary, with a floor against replaying an older one. Package repositories and the sysext feed are signed. Windows installers are Authenticode-signed, and an update checks hash, signature and publisher | The Steam Deck plugin's own update trusts a checksum from an unsigned manifest: see Open items |
| 8 | A vulnerable component ships | S | An SBOM per release. Advisory scans weekly and on each lockfile change for every dependency tree. A watch list for what no lockfile records. Sources and licenses are gated | The time between an advisory and the next weekly scan |
| 9 | The host is made unusable from the network | N, I | Connection, stream and pending-pairing caps, handshake and body-rate timeouts, QUIC address validation. Slots are reserved for the host machine's own tools | A flood at a forwarded port. The product is not built to face the internet, and the documentation says so |
| 10 | A flaw in the Windows host gives full control of the PC | N, P, L | The service runs as SYSTEM to reach the secure desktop. Every driver is user-mode. Channels to the drivers are unnamed handles. Secrets are readable by SYSTEM and Administrators only | A compromised host process has SYSTEM rights. The documentation advises a gaming PC, not one with sensitive data |
| 11 | Another program on the machine reads the trust records | L | Files are owner-only (0600 in a 0700 directory, or an explicit ACL on Windows). A key planted before first start is quarantined, not adopted | On Linux and macOS a program running as the same user can read them, as it can read everything else of that user |
| 12 | Punktfunk disturbs other devices or the network | — | Streams go to one paired peer. Automatic bitrate follows the link. An unvalidated address gets a QUIC Retry, so the host can't be used to flood a third party. Discovery is mDNS on the local link. No UPnP, NAT-PMP or relay code exists | — |
| 13 | Data stays behind after the user stops using it | — | Unpairing removes a device at once. The uninstall pages name every file left behind and how to remove it | Removal is several manual steps: see Open items |
| 14 | The build or a signing key is compromised | S | CI actions are pinned by commit hash. A secret scan runs on every pull request. Release builds fail when the signing certificate is missing. Such an incident is reportable under Article 14, and the runbook covers it | Signing keys live in CI secrets |

## Annex I Part I

| Point | Requirement | How Punktfunk meets it | Evidence | State |
|---|---|---|---|---|
| (1) | Security appropriate to the risks | The treatments above. The intended purpose is limited to trusted networks, and the user documentation says so (guidance, Example 66) | This file | Met |
| (2)(a) | No known exploitable vulnerabilities | A release is cut only while the `audit` run on `main` is green | `releasing.md`, `audit.yml` | Met |
| (2)(b) | Secure by default, reset possible | Pairing required. GameStream, IPv6, browser streaming and the shared clipboard are off. The Windows firewall rules cover Private and Domain networks only. Removing the config directory returns the host to a fresh identity | `pf-host-config/src/registry.rs`, `serve_cli.rs`, uninstall pages | Met. A one-step reset is open |
| (2)(c) | Security updates, automatic by default, with opt-out, notice and postponing | The host and the Linux and Windows apps check a signed feed by default. The host shows a newer release in the console and the tray, the apps in a notice. **Later** postpones it and **Update now** installs it. The check can be turned off, in an app with a switch of its own. Store apps update through the store | `update.rs`, `pf-client-core/src/update.rs`, `pf-update-check`, updating page, client install page | Partly. See Open items |
| (2)(d) | Access control, and reports of unauthorised access | Pairing, pinned identities, access levels, the admin token, the console password. Pairing requests, wrong PINs and refused sessions are logged and raised as host events. A knock from the internet is marked as one. The console logs each sign-in, each wrong password and the lockout it arms | `native/pairing.rs`, `events.rs`, `mgmt/auth.rs`, `web/server/util/loginThrottle.ts` | Met |
| (2)(e) | Confidentiality | In transit: risk 2. Between Punktfunk peers the key exchange offers the hybrid SecP384r1MLKEM1024 group first, and X25519MLKEM768 to browsers and older peers. At rest: owner-only files, the console password as a hash only, a seat password wiped after its check | `punktfunk-core/src/crypto.rs`, `tls/kx.rs`, `quic/endpoint.rs`, `pf-paths` | Met |
| (2)(f) | Integrity, and reports of corruption | A packet that fails its tag is dropped. A feed, package or plugin that fails its signature or hash is refused, and the console says so | `crypto.rs`, `pf-update-check/src/sig.rs`, `plugin_host/store` | Met |
| (2)(g) | Data minimisation | No account, no cloud, no telemetry. No analytics or crash-reporting library is in any shipped dependency tree. The host and the Linux and Windows apps contact the update feed: a GET of a signed file, with the app and its version in the user agent. The host also contacts the plugin catalog and cover-art addresses when those are used. Logs stay on the machine | Lockfiles, `update.rs`, `pf-client-core/src/update.rs`, `plugin_host/store/sources.rs` | Met |
| (2)(h) | Availability, also after an incident | Risk 9. The services restart after a failure. A Windows update that crash-loops is rolled back to the previous version | `https.rs`, `native.rs`, service units | Met |
| (2)(i) | No harm to other devices or networks | Risk 12 | `quic/endpoint.rs`, `abr/` | Met |
| (2)(j) | Limited attack surface | Three listeners by default, the stream port, the management API and the console, plus mDNS discovery. The rest is off until turned on. The management API and the console listen on every interface because devices on the home network are their users. The console refuses addresses from the internet, and the installers offer to keep it on the host machine | `pf-host-config/src/listen.rs`, ports page | Met |
| (2)(k) | Exploitation mitigation | The host, the drivers and the protocol core are Rust, with CI gates on `unsafe` code. User-mode drivers. The Linux host runs as the user, and the unit that runs before login as a system user with no capabilities. One sandbox per plugin | `scripts/ci/check-unsafe-hygiene.sh`, driver `.inx` files, `sdk/src/sandbox.ts` | Met |
| (2)(l) | Security logging, with opt-out | Pairing and admission events, connection ceilings and each seat unlock go to the journal, or to rotated files on Windows, and so do the console's sign-in lines. `RUST_LOG` sets the host's level, and `PUNKTFUNK_UI_SIGNIN_LOG=0` turns the console's lines off | `native/pairing.rs`, `web/server/util/loginThrottle.ts`, configuration page | Met |
| (2)(m) | Removal of all data and settings | Risk 13 | Uninstall pages | Partly. See Open items |

## Annex I Part II

| Point | Requirement | How Punktfunk meets it | State |
|---|---|---|---|
| (1) | Components documented, SBOM | A CycloneDX SBOM on every release, with a hand-kept list for vendored and bundled parts | Met |
| (2) | Fix without delay, security updates apart from features | Patch releases on the stable channel carry a fix alone. Policy in `SECURITY.md` | Met |
| (3) | Regular tests and reviews | Weekly advisory scans, fuzzing and sanitizers. Tests on every pull request. Security reviews per subsystem | Met |
| (4) | Fixed vulnerabilities made public | The **Security** section of each release's notes: what the flaw allowed, how severe it was and which release fixed it. The four severities are defined on the docs page **Security Updates & Support** | Met from the first notes written by this rule. Notes up to 0.48.0 name no severity |
| (5) | Coordinated disclosure policy | `SECURITY.md`, with timelines and a safe harbor | Met |
| (6) | A contact address, and sharing with upstream | `security@punktfunk.com`, published in `security.txt`. An upstream flaw is reported to its maintainer | Met |
| (7) | Secure distribution of updates | Risk 7 | Partly. The Steam Deck plugin's own update |
| (8) | Free, without delay, with advice to the user | Policy in `SECURITY.md`. Release notes say what to do | Met |

## Open items

Each needs a change to the product, so each needs the maintainer's decision.

| Item | Point | Today | A way to close it |
|---|---|---|---|
| Automatic security updates | I (2)(c) | Nothing installs a fix without a click | Decide which installs apply a security release by themselves. A package manager or a store already owns that for most of them |
| Update notice in every app | I (2)(c) | The Mac app from a download and the Android APK never learn of a newer release | Let each app check the signed feed, as the Linux and Windows apps do |
| One-step reset | I (2)(b), (m) | Removing the host's data is several manual steps per platform | A `punktfunk-host reset` that removes identity, pairings and passwords |
| Steam Deck plugin update | II (7) | The plugin's updater trusts a checksum from a manifest that is only protected by HTTPS | Sign the manifest and check it in the frontend, or hand the update to the signed Linux app path |
