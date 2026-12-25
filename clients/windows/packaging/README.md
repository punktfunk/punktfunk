# punktfunk Windows client — packaging

Three artifacts, packed from one assembled layout by
[`windows-client.yml`](../../../.gitea/workflows/windows-client.yml) to Gitea's generic package
registry — canary on every `main` push that touches the client, stable on `vX.Y.Z` tags.

| Artifact | Notes |
|---|---|
| `punktfunk-client-setup_<arch>.exe` | **The default download.** Per-user, no-UAC, into `%LOCALAPPDATA%\Programs\Punktfunk`. |
| `punktfunk-client-windows_<arch>-portable.zip` | The same signed file set, nothing registered. |
| `punktfunk-client-windows_<arch>.msix` | The signed MSIX, for direct install. |
| `punktfunk-client-windows_<arch>_store.msix` | Unsigned, for Microsoft Store upload. Registry only, never on the Release. |

`pack-msix.ps1` assembles `layout/` and packs the MSIX; `pack-client-installer.ps1` consumes that
same layout for the installer and zip, signing the four exes individually — the MSIX only signs its
container.

**Why the installer exists at all.** The MSIX install shape breaks the top user-reported flows: the
exe lands under the ACL'd `C:\Program Files\WindowsApps`, which Steam's *Add a Non-Steam Game*
picker cannot browse, and alias/`shell:AppsFolder` activation defeats the Steam overlay's injection
and Big Picture launch. Steam must spawn the exe itself from a normal path. The installer re-creates
the MSIX manifest's declarative grants per-user: `punktfunk://` in HKCU Classes, Start shortcuts,
and `{app}` on the user PATH for the `punktfunk` CLI.

**Two architectures, one x64 runner.** `x86_64-pc-windows-msvc` builds natively and
`aarch64-pc-windows-msvc` cross-compiles, because the x64 MSVC toolset ships the ARM64 cross
compiler. Nothing in the package links FFmpeg, so neither arch needs a per-arch `FFMPEG_DIR` staged
on the runner. ARM64 builds `punktfunk-session` with the `ui` feature alone, without PyroWave.

**No FFmpeg DLLs, and no FFmpeg notice.** The client decodes natively, so shipping the LGPL notice
would claim a dependency the package does not have. The *host* installer is unchanged —
`packaging/windows/pack-host-installer.ps1` still ships those DLLs for its encode path.

**Why an "unpackaged" WinUI app packages cleanly.** windows-reactor resolves
`Microsoft.WindowsAppRuntime.2` (2.6.4 or newer) at start through a process-lifetime dynamic
package dependency. Under MSIX package identity the manifest's `<PackageDependency>` already
satisfies it. It is a full-trust Win32 app because it owns raw D3D11, Win32 low-level input hooks,
WASAPI and SDL3.

**Windows 10.** The dynamic package dependency API arrived with Windows 11, so the shell and the
wizard delay-load it. Unpackaged on Windows 10, the shell adds the runtime through
`Microsoft.WindowsAppRuntime.Bootstrap.dll` instead; the installer and the zip ship it.

## Versioning

MSIX requires a strictly 4-part numeric version:

- `vX.Y.Z` tag → `X.Y.Z.0`. Any `-rc` or `+meta` suffix is dropped. Published to the stable `latest/`
  alias and attached to the Gitea Release.
- `main` push or `workflow_dispatch` → `X.<Y+1>.<run_number>.0` — the minor *after* the latest `v*`
  tag, per `scripts/ci/pf-version.ps1`, climbing by run number. `canary/` alias.

File names, the registry and the app show that version. An MSIX field ends at 65535, so above that
run number the package identity alone differs: `0.50.65701.0` installs as `0.50.65535.165`, and
`1.1.65701.0` as `1.1.1.165` (`Get-IdentityVersion` in `pack-msix.ps1`).

## Signing

`pack-msix.ps1` and `pack-client-installer.ps1` pick a backend through
`packaging/windows/signing.ps1`, in this order:

1. **Azure Artifact Signing** when `AZURE_CODESIGNING_ENDPOINT` / `_ACCOUNT` / `_PROFILE` are all set
   (the workflow sets them; they are not secret). Credentials are the `punktfunk-ci-signing` service
   principal, which holds only the *Artifact Signing Certificate Profile Signer* role scoped to the
   `unom-io` profile. Keys are HSM-backed and never leave Azure — no `.pfx`, no `.cer` emitted, and
   the chain is publicly trusted so there is nothing for a user to import.
2. **`MSIX_CERT_PFX_B64` / `MSIX_CERT_PASSWORD`** — the older self-signed `CN=unom` cert, public half
   checked in as [`punktfunk-codesign.cer`](punktfunk-codesign.cer).
3. An **ephemeral** self-signed cert, for forks and local builds with no secrets.

Modes 2 and 3 emit a `.cer` to import into `Cert:\LocalMachine\TrustedPeople` first. On a `v*` tag a
build with no real signing backend **fails closed** rather than shipping a throwaway.

Two things about Azure mode are easy to get wrong:

- **Timestamping is mandatory, not best-effort.** Azure mints a leaf cert per request that expires in
  about three days, so an untimestamped signature stops verifying within days of release. The script
  refuses to retry without one.
- **The manifest `Publisher` must equal the signer's subject exactly**, because MSIX package identity
  is Name + Publisher. After signing, the script reads the signature back off the `.msix` and fails
  on any drift. Changing it makes a *different* package — existing installs must be uninstalled, not
  upgraded.

## Microsoft Store

The Store package is the same signed layout under the identity Partner Center assigns to the
reserved name. Copy the three values from **Product management → Product identity** into repo
variables; once all three are set, a pack also writes `_store.msix`, except for a canary whose run
number is above 65535:

| Repo variable | Partner Center field |
|---|---|
| `MSSTORE_IDENTITY_NAME` | Package/Identity/Name |
| `MSSTORE_PUBLISHER` | Package/Identity/Publisher (`CN=<GUID>`) |
| `MSSTORE_PUBLISHER_DISPLAY_NAME` | Package/Properties/PublisherDisplayName |

The Store signs the package on publish, so the container stays unsigned. The exes and SDL3.dll
inside keep their Azure signatures. The Store rejects a version whose first part is 0, so the Store
package's major is ours plus one: `v0.49.0` ships as `1.49.0.0`, `v1.0.0` as `2.0.0.0`.

Upload both arches' `_store.msix` from a tag run, from
`…/generic/punktfunk-client-windows/<version>/`, to one submission. The Store identity is a
different package from `io.unom.punktfunk`, so a direct MSIX install and a Store install sit side
by side as two apps. A Store install has the MSIX limits above: Steam
cannot add it as a non-Steam game or inject its overlay. The listing says so and links the
install docs.

The listing copy and the submission answers that stay the same between releases, such as the
capability justification and the category, are in [`../store/listing.md`](../store/listing.md).

## Building locally

On a Windows box with MSVC and the Windows SDK, after a release build:

```powershell
cargo build --release -p punktfunk-client-windows --target x86_64-pc-windows-msvc
pwsh -File clients/windows/packaging/pack-msix.ps1 `
  -Version 0.2.0.0 -TargetDir C:\t\x86_64-pc-windows-msvc\release -OutDir C:\t\msix

cargo build --release -p punktfunk-client-windows --target aarch64-pc-windows-msvc
pwsh -File clients/windows/packaging/pack-msix.ps1 `
  -Version 0.2.0.0 -Arch arm64 -TargetDir C:\t\aarch64-pc-windows-msvc\release -OutDir C:\t\msix
```

Pack, sign and `Add-AppxPackage` all work headless. The only step needing a real display is
*launching* the WinUI window.
