# Technical documentation

The technical file for Punktfunk under Regulation (EU) 2024/2847, the Cyber Resilience Act
(CRA), in the order of its Annex VII. It is versioned with the code: the file at a release tag is
the file for that release, and the repository keeps every tag. The Regulation applies in full
from 2027-12-11. [Open items](#open-items) lists what is not done yet.

Reading notes: Commission guidance C/2026/6013 (OJ C, 17.11.2026) is cited as "guidance, point N".
The guidance is not binding.

## 1. The product

| | |
|---|---|
| Name | Punktfunk |
| Manufacturer | Enrico Bühler, trading as unom, Schroffenstraße 44, 78628 Rottweil, Germany |
| Versions | Each stable release: a tag `vX.Y.Z` of this repository |
| Intended purpose | Stream a computer's desktop and games, with audio and input, to the user's own devices |
| Intended environment | A network the user trusts: a home network or a VPN |
| Intended users | Consumers. Not intended for industrial or safety-critical use |
| User information (Annex II) | [Security Updates & Support](https://docs.punktfunk.unom.io/docs/security-updates), [Security & Safe Use](https://docs.punktfunk.unom.io/docs/security) |

### Parts

One release tag builds all of them.

| Part | Source |
|---|---|
| Host for Linux, Windows and macOS | `crates/`, `packaging/` |
| Web console and management API | `web/`, `api/` |
| Plugin runner, SDK and plugin kit | `sdk/`, `plugin-kit/` |
| Windows user-mode drivers | `packaging/windows/drivers/` |
| Apps for Apple, Android, Windows, Linux and the Steam Deck | `clients/` |
| Update feed, package repositories and plugin catalog that unom runs | `scripts/ci/publish-update-manifest.sh`, the packaging workflows, the `punktfunk-plugin-index` repository |

The last row is remote data processing in the sense of Article 3(2): distributing updates is a
function of the product (guidance, point 190), and unom builds the software that does it.

### Role and scope

- The copies sold on the App Store and Google Play are placed on the market. For them the
  manufacturer's obligations apply.
- Every other download is free and open source (`MIT OR Apache-2.0`). The guidance treats a free
  version beside a paid one as a separate product that is not placed on the market (points 52
  and 53). This file does not rely on that reading: a paid app does nothing without a host, and
  who operates a counterpart does not decide whether it belongs to the product (point 196).
- So one process covers every part: one risk assessment, one SBOM, one vulnerability policy.

### Classification

Default category. The core functionality (guidance, point 139) is showing a remote desktop and
sending input to it. That is none of the categories in Annex III or IV as described in
Implementing Regulation (EU) 2025/2392. The nearest ones were checked:

| Category | Why it is not Punktfunk |
|---|---|
| Products with the function of a VPN | Punktfunk carries its own stream and management calls, no other traffic |
| Identity management systems | Pairing admits devices to one host. It manages no identities for other systems |
| Physical and virtual network interfaces | The virtual devices are a display, gamepads and a pointer |
| Routers and network management systems | A Linux host can ask NetworkManager for a Wi-Fi hotspot. The network stays the operating system's |
| Operating systems, hypervisors, container runtimes | Plugins run in the sandbox the operating system provides |

The conformity assessment is internal control (module A, Annex VIII Part I) under Article 32(1).
As free and open-source software with this file public, the same procedure would hold under
Annex III (Article 32(5)).

Reassess the classification before a release adds one of these: traffic forwarding for other
programs, device management across a network, sign-in for other services, or a kernel-mode
driver.

## 2. Design, development, production and vulnerability handling

| Topic | Where |
|---|---|
| Architecture | [`architecture.md`](../docs-site/content/docs/developers/architecture.md), [`CONTEXT.md`](../CONTEXT.md), [`docs/adr/`](../docs/adr) |
| Build inputs | `rust-toolchain.toml` pins the compiler. Every dependency tree has a committed lockfile |
| Build and tests | `.gitea/workflows/ci.yml` on every pull request, one packaging workflow per platform |
| Release procedure | [`releasing.md`](../docs-site/content/docs/developers/releasing.md) |
| Signing and checksums | [`SECURITY.md`](../SECURITY.md#verifying-what-you-downloaded) |
| Components (SBOM) | `.gitea/workflows/sbom.yml` attaches `punktfunk-<version>.cdx.json` (CycloneDX) to each release. Parts no lockfile records: [`sbom/manual-components.cdx.json`](sbom/manual-components.cdx.json) |
| Dependency advisories | `.gitea/workflows/audit.yml`: weekly and on each lockfile change, for the Rust, JavaScript, Android and Swift trees |
| Vendored and bundled components | [`vendored-components.md`](vendored-components.md) |
| Dependency sources and licenses | [`deny.toml`](deny.toml), [`about.toml`](about.toml), both gates in `audit.yml` |
| Leaked secrets | `.gitea/workflows/secret-scan.yml` |
| Disclosure policy and contact | [`SECURITY.md`](../SECURITY.md), <https://punktfunk.unom.io/.well-known/security.txt> |
| Fixed vulnerabilities, made public | The **Security** section of each release's notes: `docs/releases/` |
| Update distribution | [Updating the Host](https://docs.punktfunk.unom.io/docs/updating). Feeds and packages are signed: [`SECURITY.md`](../SECURITY.md#verifying-what-you-downloaded) |
| Retention of old releases | [`vendored-components.md`](vendored-components.md), "Security-update availability" |
| Reporting under Article 14 | A runbook for the 24-hour, 72-hour and final reports to BSI and ENISA, kept privately |

## 3. Risk assessment

[`risk-assessment.md`](risk-assessment.md): the risks, how each is treated, and how each
requirement of Annex I applies.

## 4. Support period

At least five years for every stable release, counted to the end of the fifth calendar year after
its release. The dates users see are in
[Security Updates & Support](https://docs.punktfunk.unom.io/docs/security-updates).

How it was determined (Article 13(8)):

- **Expected use.** A release is in use until the next one. Updates are free and the console
  offers them, so an install has no reason to stay on an old release.
- **Nature of the product.** Software with no hardware of its own. Its lifetime follows the
  operating systems and GPU drivers it runs on, which change faster than five years.
- **The floor.** Nothing above points to a time under five years for the product as a whole, so
  the statutory minimum applies.

Fixes go into the newest release only. Article 13(10) allows that because every release is free
for every user of an earlier one and needs no new hardware (guidance, points 129 to 131).

## 5. Standards

No harmonised standard, common specification or certification scheme is applied.
[`risk-assessment.md`](risk-assessment.md) describes the solution for each requirement of Annex I
and names the specifications it builds on.

## 6. Test reports

| Test | Where it runs |
|---|---|
| Unit and integration tests, lints, the C ABI harness | `ci.yml`, every pull request |
| Fuzzing of the decoders a peer's bytes reach | `audit.yml`, job `fuzz`; targets in `fuzz/fuzz_targets/` |
| Miri, AddressSanitizer, ThreadSanitizer, std debug assertions | `audit.yml`, jobs `miri`, `c-abi-asan`, `tsan`, `careful` |
| Vulkan validation of the GPU paths | `scripts/vk-validation-tests.sh`, on a machine with a GPU |
| The record of one release | `punktfunk-<version>-checks.json` on the release: every check that ran on its commit, with result and run. `announce` attaches it. A run's log is not kept, and releases up to 0.48.0 have no record |
| Security reviews of the whole tree | Five between 2026-06-28 and 2026-08-31, then per subsystem. Reports are kept privately. Their fixes are in each release's **Security** section |

## 7. EU declaration of conformity

[`eu-declaration-of-conformity.md`](eu-declaration-of-conformity.md), a draft. It is not issued.

## 8. SBOM

A release asset: see section 2.

## Open items

Not met yet. Each is due before the first release after 2027-12-11.

| Item | Requirement | What is missing |
|---|---|---|
| Product changes | Annex I | Listed with their state in [`risk-assessment.md`](risk-assessment.md#open-items) |
| End of support, shown to the user | Article 13(19) | The date is in the docs, and the line for the store listings is written in `clients/apple/store/README.md`. The live listings do not carry it yet, and no app says when its support ends |
| Declaration and CE marking | Articles 28 and 30 | Signed and shown once the rows above are closed |
