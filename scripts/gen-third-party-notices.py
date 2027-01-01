#!/usr/bin/env python3
"""Generate THIRD-PARTY-NOTICES.txt for the Rust workspace.

Offline, dependency-free attribution generator. It reads `cargo metadata`, then for every
third-party crate (everything that is NOT a first-party workspace member) it pulls the crate's
*actual* LICENSE/COPYING/NOTICE text out of the local cargo registry cache (or the in-tree
vendored source for path deps), deduplicates identical license texts, and emits a single
notices file: a per-crate manifest followed by the verbatim license texts.

This satisfies the binary-distribution attribution duty for the permissive (MIT/BSD/ISC/Zlib/
Apache/Unicode/etc.) crates linked into shipped punktfunk artifacts. `cargo about` (see
about.toml) is only the CI licence gate: it sees Cargo dependencies and omits VENDORED_TREES, so
this generator writes the committed files (scripts/gen-third-party-notices.sh).

By default it covers the WHOLE workspace, which is what the root file must be (the host ships
out of it). A repeated `--manifest` adds another workspace's crates:
the root file also names the seat keeper's, a separate workspace the Windows host installer
ships. `--packages <name>[,<name>…]` restricts one workspace to the transitive
dependency closure of the named workspace members instead — the Apple and Android clients link
exactly one Rust crate each (`punktfunk-client-apple`, and the JNI bridge over the core), so a
workspace-wide copy attributed them things they do not contain: the NVENC SDK, GTK, windows-rs.
Listing a dependency that is not there is not a licence violation, but it is a false statement in
a file whose entire job is to be true.

Usage:  python3 scripts/gen-third-party-notices.py [--out THIRD-PARTY-NOTICES.txt]
                                                   [--manifest Cargo.toml …]
                                                   [--packages punktfunk-core,…]
"""
import argparse
import hashlib
import json
import os
import subprocess
import sys

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "ci"))
from cargo_graph import closure  # noqa: E402

LICENSE_GLOBS = ("license", "licence", "copying", "notice", "unlicense", "copyright")


def find_license_files(pkg_dir):
    out = []
    try:
        names = sorted(os.listdir(pkg_dir))
    except OSError:
        return out
    for n in names:
        low = n.lower()
        if any(low == g or low.startswith(g + ".") or low.startswith(g + "-") or g in low for g in LICENSE_GLOBS):
            p = os.path.join(pkg_dir, n)
            if os.path.isfile(p):
                try:
                    with open(p, "r", encoding="utf-8", errors="replace") as f:
                        txt = f.read().strip()
                    if txt:
                        out.append((n, txt))
                except OSError:
                    pass
    return out


# SPDX for a crate that ships license-mit/license-apache-2.0 files but has no `license` field in
# its Cargo.toml, so `cargo metadata` reports none. windows-reactor-setup at the pinned rev
# declares one, so this entry is currently unused.
LICENSE_OVERRIDES = {
    "windows-reactor-setup": "MIT OR Apache-2.0",
}


# Third-party source trees VENDORED inside first-party workspace crates — the
# workspace-member skip in main() hides them from `cargo metadata`, so they are listed
# here explicitly: (label, license file relative to the repo root, source URL). A fourth field names
# the workspace crate that holds the tree: a `--packages` file lists it only if it links that crate.
VENDORED_TREES = [
    ("Lucide 0.462.0 (icon path data, crates/client/pf-console-ui)",
     "crates/client/pf-console-ui/LUCIDE-LICENSE",
     "https://lucide.dev"),
    ("Kenney Input Prompts 1.5 (controller outlines, crates/client/pf-console-ui)",
     "crates/client/pf-console-ui/KENNEY-LICENSE",
     "https://kenney.nl/assets/input-prompts"),
    ("pyrowave (vendored, crates/codec/pyrowave-sys)",
     "crates/codec/pyrowave-sys/vendor/pyrowave/LICENSE",
     "https://github.com/Themaister/pyrowave"),
    ("Granite subset (vendored, crates/codec/pyrowave-sys)",
     "crates/codec/pyrowave-sys/vendor/pyrowave/Granite/LICENSE",
     "https://github.com/Themaister/Granite"),
    ("volk (vendored, crates/codec/pyrowave-sys)",
     "crates/codec/pyrowave-sys/vendor/pyrowave/Granite/third_party/volk/LICENSE.md",
     "https://github.com/zeux/volk"),
    ("Vulkan-Headers (vendored, crates/codec/pyrowave-sys)",
     "crates/codec/pyrowave-sys/vendor/pyrowave/Granite/third_party/khronos/vulkan-headers/LICENSE.md",
     "https://github.com/KhronosGroup/Vulkan-Headers"),
    # The upscale and sharpen shader headers, compiled into the presenter's committed SPIR-V.
    ("AMD FidelityFX Super Resolution 1.0 (vendored, crates/client/pf-client-video)",
     "crates/client/pf-client-video/shaders/vendor/fsr1/LICENSE",
     "https://github.com/GPUOpen-Effects/FidelityFX-FSR", "pf-client-video"),
    # PS VR2 protocol, head tracker and controllers, copied as source into crates/client/pf-psvr2.
    # Halliday's files carry what it took from Monado and GAV PSVR2 Player, so those notices
    # travel too.
    ("Halliday (copied source, crates/client/pf-psvr2)",
     "crates/client/pf-psvr2/src/vendor/halliday/LICENSE",
     "https://github.com/ThiagoTelho/halliday"),
    ("Monado psvr2 and pssense drivers (through Halliday, crates/client/pf-psvr2)",
     "crates/client/pf-psvr2/src/vendor/halliday/LICENSE-MONADO",
     "https://gitlab.freedesktop.org/monado/monado"),
    ("GAV PSVR2 Player (through Halliday, crates/client/pf-psvr2)",
     "crates/client/pf-psvr2/src/vendor/halliday/LICENSE-GAV",
     "https://github.com/GAVProject/gav-psvr2-player-mac"),
    # The hand solver, C++ compiled into the macOS client.
    ("Monado's Mac port, constellation tracker (vendored, crates/client/pf-psvr2)",
     "crates/client/pf-psvr2/vendor/monado/LICENSES/BSL-1.0.txt",
     "https://github.com/NikNakk/monado", "pf-psvr2"),
    ("PS VR2 Sense light table, data read out of Sony's PC driver "
     "(through Monado's Mac port, crates/client/pf-psvr2)",
     "crates/client/pf-psvr2/vendor/monado/LICENSES/BSL-1.0.txt",
     "https://github.com/NikNakk/monado", "pf-psvr2"),
    ("Eigen 3.4.0 headers (vendored, crates/client/pf-psvr2)",
     "crates/client/pf-psvr2/vendor/eigen/COPYING.MPL2",
     "https://gitlab.com/libeigen/eigen/-/tree/3.4.0", "pf-psvr2"),
    ("Eigen 3.4.0, BFloat16.h (vendored, crates/client/pf-psvr2)",
     "crates/client/pf-psvr2/vendor/eigen/COPYING.APACHE",
     "https://gitlab.com/libeigen/eigen/-/tree/3.4.0", "pf-psvr2"),
    ("Eigen 3.4.0, Intel's BLAS, LAPACKE and MKL bridges (vendored, none of their code is compiled: it needs "
     "EIGEN_USE_BLAS, EIGEN_USE_LAPACKE or EIGEN_USE_MKL, crates/client/pf-psvr2)",
     "crates/client/pf-psvr2/vendor/eigen/COPYING.BSD",
     "https://gitlab.com/libeigen/eigen/-/tree/3.4.0", "pf-psvr2"),
    ("Eigen 3.4.0, notices inside three headers (vendored, crates/client/pf-psvr2)",
     "crates/client/pf-psvr2/vendor/eigen/NOTICES-IN-HEADERS.txt",
     "https://gitlab.com/libeigen/eigen/-/tree/3.4.0", "pf-psvr2"),
    # The PS VR2 lens model and its table, ported to Swift for the Mac client's VR presenter.
    ("Halliday lens model (Swift port, clients/apple/Sources/PunktfunkKit/VR/vendor)",
     "clients/apple/Sources/PunktfunkKit/VR/vendor/LICENSE-HALLIDAY",
     "https://github.com/ThiagoTelho/halliday"),
    ("Monado psvr2 lens model (through Halliday, clients/apple/Sources/PunktfunkKit/VR/vendor)",
     "clients/apple/Sources/PunktfunkKit/VR/vendor/LICENSE-MONADO",
     "https://gitlab.freedesktop.org/monado/monado"),
    # The OpenVR driver header, copied into drivers/steamvr for the SteamVR driver's C++ shim.
    ("OpenVR SDK driver header (copied source, drivers/steamvr)",
     "drivers/steamvr/openvr/LICENSE",
     "https://github.com/ValveSoftware/openvr"),
    # OS brand marks for the host-card OS icon (assets/os-icons/, CC BY 4.0 / CC0 /
    # Apache-2.0 — see assets/os-icons/README.md; clients embed per-platform derivatives).
    ("Font Awesome Free brand icons (vendored, assets/os-icons)",
     "assets/os-icons/LICENSES/font-awesome-brands.txt",
     "https://fontawesome.com"),
    ("Simple Icons (vendored, assets/os-icons)",
     "assets/os-icons/LICENSES/simple-icons.txt",
     "https://simpleicons.org"),
    ("Bazzite logo (vendored, assets/os-icons)",
     "assets/os-icons/LICENSES/bazzite.txt",
     "https://github.com/ublue-os/bazzite"),
    # Launcher brand marks for the library's launcher tiles (assets/launcher-icons/, CC BY 4.0 /
    # CC0 / MIT — see assets/launcher-icons/README.md). A separate registry from the OS marks
    # above, with its own sources, so it carries its own notices even where a vendor overlaps.
    ("Font Awesome Free brand icons (vendored, assets/launcher-icons)",
     "assets/launcher-icons/LICENSES/font-awesome-brands.txt",
     "https://fontawesome.com"),
    ("Simple Icons (vendored, assets/launcher-icons)",
     "assets/launcher-icons/LICENSES/simple-icons.txt",
     "https://simpleicons.org"),
    ("Playnite logo (vendored, assets/launcher-icons)",
     "assets/launcher-icons/LICENSES/playnite.txt",
     "https://github.com/JosefNemec/Playnite"),
    ("Hydra Launcher logo (vendored, assets/launcher-icons)",
     "assets/launcher-icons/LICENSES/hydra.txt",
     "https://github.com/hydralauncher/hydra"),
]


# The apps show this file on their licenses page, so the trademark notice travels in it. A mark
# whose owner is not listed falls under the last line. The "trademarks or registered trademarks"
# wording follows Fedora's trademark guidelines.
TRADEMARKS = """\
Punktfunk is an independent project. It is not affiliated with, endorsed by, or
sponsored by any company or project whose name or logo it shows. Those names and
logos only identify the operating system, launcher, controller or protocol they
belong to.

The following are trademarks or registered trademarks of their owners in the
United States and/or other countries:

  Apple, macOS — Apple Inc.
  Windows, Xbox — the Microsoft group of companies
  Steam, SteamOS and the Steam logo — Valve Corporation
  PlayStation, DualSense, DualShock — Sony Interactive Entertainment Inc.
  Nintendo Switch, Joy-Con — Nintendo
  NVIDIA, GameStream — NVIDIA Corporation
  Linux — Linus Torvalds
  Ubuntu — Canonical Ltd.
  Fedora and the Fedora logo — Red Hat, Inc., or its subsidiaries
  openSUSE — SUSE LLC
  Debian — Software in the Public Interest, Inc.
  Epic Games — Epic Games, Inc.
  GOG.com — GOG sp. z o.o.
  Ubisoft — Ubisoft Entertainment

All other names and logos belong to their respective owners."""


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", default="THIRD-PARTY-NOTICES.txt")
    ap.add_argument("--manifest", action="append", default=[],
                    help="a workspace manifest; repeat to merge workspaces (default Cargo.toml)")
    ap.add_argument(
        "--packages",
        default="",
        help="comma-separated workspace member names; restrict the notices to their transitive "
             "dependency closure instead of the whole workspace",
    )
    args = ap.parse_args()

    # `--all-features` is what makes `--packages` a GUARANTEE rather than a coincidence. Without
    # it, cargo resolves the workspace with default features and unifies them across members, so a
    # scoped closure can pick up a crate only because some OTHER member turned the feature on —
    # and, worse, can MISS one when no member does. punktfunk-core's `quic` is exactly that case:
    # it is not a default feature, and quinn/opus/rustls reach the Apple file today only through
    # the workspace-wide union. Resolving every feature over-approximates instead, which is the
    # safe direction for an attribution file: listing a crate that is not linked is untidy,
    # omitting one that is is the failure this file exists to prevent.
    manifests = args.manifest or ["Cargo.toml"]
    if args.packages.strip() and len(manifests) > 1:
        ap.error("--packages scopes one workspace; pass a single --manifest with it")
    metas = [json.loads(subprocess.check_output(
        ["cargo", "metadata", "--format-version", "1", "--offline", "--all-features",
         "--manifest-path", m],
        text=True)) for m in manifests]
    meta = metas[0]
    ws_members = set()
    by_id = {}
    for m in metas:
        ws_members.update(m.get("workspace_members", []))
        for p in m["packages"]:
            by_id.setdefault(p["id"], p)

    # No --filter-platform either: a `cfg(windows)` crate stays listed for a Linux build, the
    # safe direction for an attribution file.
    keep = None
    if args.packages.strip():
        keep = closure(meta, [n.strip() for n in args.packages.split(",") if n.strip()])

    pkgs = []
    for p in by_id.values():
        if p["id"] in ws_members:
            continue  # first-party (covered by the root LICENSE-MIT / LICENSE-APACHE)
        if keep is not None and p["id"] not in keep:
            continue
        pkgs.append(p)
    pkgs.sort(key=lambda p: (p["name"].lower(), p["version"]))

    # Group license texts: text-hash -> {text, name, crates[]}
    texts = {}
    no_text = []
    for p in pkgs:
        pkg_dir = os.path.dirname(p["manifest_path"])
        files = find_license_files(pkg_dir)
        label = f'{p["name"]} {p["version"]}'
        if not files:
            no_text.append(p)
            continue
        for fname, txt in files:
            h = hashlib.sha256(txt.encode("utf-8", "replace")).hexdigest()
            ent = texts.setdefault(h, {"text": txt, "filename": fname, "crates": set()})
            ent["crates"].add(label)

    repo_root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    vendored = []
    linked = None if keep is None else {by_id[i]["name"] for i in keep}
    for label, lic_path, url, *owner in VENDORED_TREES:
        if owner and linked is not None and owner[0] not in linked:
            continue
        full = os.path.join(repo_root, lic_path)
        try:
            with open(full, encoding="utf-8", errors="replace") as f:
                txt = f.read().strip()
        except OSError:
            print(f"WARNING: vendored license missing: {lic_path}", file=sys.stderr)
            continue
        vendored.append((label, url))
        h = hashlib.sha256(txt.encode("utf-8", "replace")).hexdigest()
        ent = texts.setdefault(
            h, {"text": txt, "filename": os.path.basename(lic_path), "crates": set()}
        )
        ent["crates"].add(label)

    lines = []
    w = lines.append
    w("THIRD-PARTY SOFTWARE NOTICES")
    w("=" * 76)
    w("")
    w("Punktfunk (https://git.unom.io/unom/punktfunk) is licensed under MIT OR Apache-2.0.")
    w("The binaries it ships statically/dynamically link the third-party Rust crates listed")
    w("below. Each is distributed under its own permissive license; the full license texts")
    w("follow the manifest. This file is generated by scripts/gen-third-party-notices.py")
    w("(or `cargo about`, see about.toml) — do not edit by hand.")
    if keep is not None:
        w("")
        w(f"Scope: the Rust crates linked by {args.packages} — not the whole punktfunk workspace.")
    w("")
    w(f"Total third-party crates: {len(pkgs)}")
    w("")
    w("-" * 76)
    w("TRADEMARKS")
    w("-" * 76)
    w(TRADEMARKS)
    w("")
    if vendored:
        w("-" * 76)
        w("VENDORED THIRD-PARTY SOURCE (inside first-party crates)")
        w("-" * 76)
        for label, url in vendored:
            w(f"  {label} — {url}")
        w("")
    w("-" * 76)
    w("MANIFEST (crate version — SPDX license — source)")
    w("-" * 76)
    for p in pkgs:
        lic = p.get("license") or LICENSE_OVERRIDES.get(p["name"]) or (("file: " + p["license_file"]) if p.get("license_file") else "UNKNOWN")
        repo = p.get("repository") or ""
        w(f'  {p["name"]} {p["version"]} — {lic}' + (f' — {repo}' if repo else ""))
    w("")

    if no_text:
        w("-" * 76)
        w("Crates whose package did not embed a license file (SPDX + source only)")
        w("-" * 76)
        for p in no_text:
            lic = p.get("license") or LICENSE_OVERRIDES.get(p["name"]) or "UNKNOWN"
            repo = p.get("repository") or ""
            w(f'  {p["name"]} {p["version"]} — {lic}' + (f' — {repo}' if repo else ""))
        w("")

    w("=" * 76)
    w("FULL LICENSE TEXTS (deduplicated)")
    w("=" * 76)
    # Stable order: by first crate name covered.
    for h, ent in sorted(texts.items(), key=lambda kv: sorted(kv[1]["crates"])[0].lower()):
        crates = ", ".join(sorted(ent["crates"]))
        w("")
        w("-" * 76)
        w(f"The following license ({ent['filename']}) applies to: {crates}")
        w("-" * 76)
        w(ent["text"])
        w("")

    text = "\n".join(lines) + "\n"
    with open(args.out, "w", encoding="utf-8") as f:
        f.write(text)
    print(f"wrote {args.out}: {len(pkgs)} crates, {len(texts)} distinct license texts, "
          f"{len(no_text)} without embedded text", file=sys.stderr)


if __name__ == "__main__":
    main()
