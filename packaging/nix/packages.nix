# punktfunk Nix packages — built with crane (github:ipetkov/crane).
#
# The host and client mirror the RPM's `punktfunk` / `punktfunk-client` split (packaging/rpm/
# punktfunk.spec) so a headless streaming host never drags in the GTK client closure:
#
#   * punktfunk-host   — the streaming host + status tray (punktfunk-host, punktfunk-tray).
#                        Built with the same feature set CI ships: the direct-SDK NVENC path
#                        (`nvenc`) + the raw Vulkan-Video HEVC encoder (`vulkan-encode`). Both are
#                        AMD/Intel-safe (NVENC/CUDA entry points are dlopen'd at RUNTIME, never
#                        link-imported), so ONE binary runs on NVIDIA, AMD and Intel.
#   * punktfunk-client — the native Linux client: the GTK4/libadwaita shell (punktfunk-client) plus
#                        the Vulkan/ash session streamer it execs (punktfunk-session).
#
# The tray, the seat supervisor, the web console and the plugin runner are derivations of their
# own, further down.
#
# Why crane and not rustPlatform.buildRustPackage:
#   * The lockfile carries `windows` crates from crates.io (0.62.x and 0.101.x) and from one pinned
#     microsoft/windows-rs git rev (0.100.x); crane vendors per source. (Those crates
#     are `cfg(windows)`-gated and never COMPILE on Linux — they only need to be vendored to
#     satisfy the lock.)
#   * Git checkouts have unpacked hashes so evaluation does not fetch GitHub. This keeps
#     `nix flake check --no-build` offline after its flake inputs are available.
#
# The whole workspace is built from real source (no crane dep-only "dummy" pre-build): pyrowave-sys
# runs CMake over its committed `vendor/pyrowave` tree in build.rs, which a dummy src would omit —
# so `cargoArtifacts = null` keeps deps + crate in one derivation.
{
  lib,
  fetchurl,
  craneLib,
  src,
  version,
  # Short commit of `src`; null when the tree is dirty on a Nix without `dirtyShortRev`.
  rev ? null,
  # native tooling
  pkg-config,
  cmake,
  nasm,
  perl,
  rustPlatform,
  addDriverRunpath,
  wrapGAppsHook4,
  # host + client shared libs
  pipewire,
  wayland,
  libxkbcommon,
  libGL,
  vulkan-loader,
  libva,
  # The seat daemon dlopens libpam.so.0 to check an adopted account's password.
  linux-pam,
  # gbm lives in `libgbm` on recent nixpkgs, `mesa` on older ones.
  libgbm ? null,
  mesa,
  # door-helper's interpreter: NixOS has no /bin/bash.
  bash,
  # client-only libs
  fontconfig,
  freetype,
  sdl3,
  gtk4,
  libadwaita,
  glib,
  librsvg,
  gsettings-desktop-schemas,
  adwaita-icon-theme,
  # web console (punktfunk-web): a bun-built Nitro SSR bundle, run on bun.
  bun,
  nodejs,
  makeWrapper,
  stdenvNoCC,
  # the SteamVR driver's link for glibc 2.31 (steamvrDriver below)
  zig,
  cargo-zigbuild,
  coreutils,
  # bun2nix (github:nix-community/bun2nix, pinned in flake.nix): `.fetchBunDeps` turns a generated
  # `bun.nix` into bun's global install cache, and `.hook` runs an offline `bun install` off it.
  bun2nix,
}:
let
  gbm = if libgbm != null then libgbm else mesa;

  # Build provenance stamped into the binary (build.rs reads PUNKTFUNK_BUILD_VERSION for
  # `--version` / mgmt /health). A main checkout keeps Cargo.toml's last stable version, so
  # only the commit tells two Nix builds apart. `+g<rev>` is the Deck's source-build shape:
  # no `ci` in it, so the update check never reads it as a CI run.
  buildVersion = "${version}-nix" + lib.optionalString (rev != null) "+g${rev}";

  # What every Rust package shares. Each sets its own `cargoExtraArgs` to scope `cargo build
  # --locked` to the crates it ships.
  commonArgs = {
    inherit src version;
    strictDeps = true;

    # One vendor tree for every package, built once and shared.
    cargoVendorDir = craneLib.vendorCargoDeps {
      inherit src;
      # Keyed by the whole `source` string in Cargo.lock. Evaluation clones a source with no entry
      # here, so scripts/ci/check-packaging-policy.py fails when the two differ.
      outputHashes = {
        "git+https://github.com/microsoft/windows-rs?rev=58217a690#58217a690d6256ee229044a174de67d72d28bc35" =
          "sha256-zarqTTlHYV0NYyBbVhe8UNHYpn8RFcfl8uBQF1T5Nqc=";
        "git+https://github.com/unom-io/hermir?rev=eb27825ec4afd57be8738c6215ac7f8e61231ead#eb27825ec4afd57be8738c6215ac7f8e61231ead" =
          "sha256-UNrtFTfTfgLjqxw0eK+K9L/+U3L9JKD2oDnrmR9m5TA=";
        "git+https://github.com/unom-io/omur?rev=18981af0cd66380b06cbf520ce340f51a195cc8c#18981af0cd66380b06cbf520ce340f51a195cc8c" =
          "sha256-RKpiC4Wod7drx9m+8Fsju8yUdcMqSpcjs4Yg6whN9kM=";
        "git+https://github.com/unom-io/usbfs-iso?rev=cb838399ad63c4c34bf47d8f1a920d9042274831#cb838399ad63c4c34bf47d8f1a920d9042274831" =
          "sha256-vsoJtTe8fL6FaLSAgHrOlMjm8yCOeRtApAUk7axZTSQ=";
      };
    };

    # crane's default is a two-derivation split (buildDepsOnly → buildPackage); disable it, because
    # the deps-only pass builds a "dummy" source tree that drops pyrowave-sys's `vendor/pyrowave`
    # CMake inputs and would fail its build.rs. One derivation compiles everything from real src.
    cargoArtifacts = null;

    # The workspace has hardware-bound tests (uinput, a real GPU); packaging builds never run them,
    # exactly like the deb/rpm/PKGBUILD paths.
    doCheck = false;

    nativeBuildInputs = [
      pkg-config
      cmake # pyrowave-sys (C++/Vulkan), the vendored libopus (opusic-sys), aws-lc-sys (rustls)
      nasm # libopus SIMD + OpenH264 (openh264 `source` feature)
      perl # aws-lc-sys asm generation (rustls' aws-lc-rs crypto provider)
      rustPlatform.bindgenHook # LIBCLANG_PATH + clang args for pyrowave-sys bindgen
      addDriverRunpath # provides the `addDriverRunpath` shell fn used in postFixup
    ];
  };

  meta = {
    homepage = "https://git.unom.io/unom/punktfunk";
    license = with lib.licenses; [
      mit
      asl20
    ];
    platforms = [ "x86_64-linux" ]; # NVENC desktop host; the RPM's ExclusiveArch also lists aarch64
    maintainers = [ ];
  };

  # The prebuilt Skia that skia-bindings otherwise downloads, which the sandbox forbids. Same archive
  # and sum as ci/skia-binaries.sh: bump them together with skia-safe.
  skiaKey = "92f4495fa0fd94959e3b-x86_64-unknown-linux-gnu-ganesh-jpegd-jpege-pdf-textlayout-vulkan";
  skiaArchive = fetchurl {
    url = "https://github.com/rust-skia/skia-binaries/releases/download/0.158.0/skia-binaries-${skiaKey}.tar.gz";
    hash = "sha256-7PgH12dS0UHzwrotANpyARttmTgs2blUpRKh3bbh+wE=";
  };

  # The Linux status tray, built in ISOLATION from the host — this is load-bearing, not tidiness.
  # Cargo unifies features across every package in a single `cargo build`, so co-building the tray
  # with the host would pull the host's `ashpd → zbus/tokio` onto the tray's SHARED `zbus`. The tray
  # deliberately runs zbus on `ksni`'s `async-io` executor with the `blocking` API and no tokio
  # runtime (see crates/install/punktfunk-tray/Cargo.toml), so a tokio-flavoured zbus panics at startup:
  # "there is no reactor running, must be called from the context of a Tokio 1.x runtime". A separate
  # invocation keeps the tray's zbus on async-io. (The host package copies this binary into its $out.)
  punktfunk-tray = craneLib.buildPackage (
    commonArgs
    // {
      pname = "punktfunk-tray";
      cargoExtraArgs = "--locked -p punktfunk-tray";
      PUNKTFUNK_BUILD_VERSION = buildVersion;
      # Pure-Rust leaf: ksni/zbus talk to the dbus socket, ureq+rustls(aws-lc-rs) + punktfunk-core
      # `tls` — nothing to link (no buildInputs) and no GPU driver runpath (it never dlopens
      # libcuda/EGL/vulkan).
      meta = meta // {
        description = "punktfunk host status tray (Linux StatusNotifierItem)";
        mainProgram = "punktfunk-tray";
      };
    }
  );

  # The SteamVR driver folder. vrserver loads it inside Steam's runtime container, which has glibc
  # 2.31, so it cannot be built by this nixpkgs' compiler: that binds dlopen and pthread_create at
  # GLIBC_2.34. zig links it against 2.31 by name, as every other channel does; installCheckPhase
  # runs the check the CI jobs run, so a build that drifts from the contract fails here.
  steamvrDriver = craneLib.mkCargoDerivation (
    commonArgs
    // {
      pname = "punktfunk-steamvr-driver";
      nativeBuildInputs = commonArgs.nativeBuildInputs ++ [
        zig
        cargo-zigbuild
        # buildPackage adds this hook; mkCargoDerivation does not. Without it the panic paths in
        # the library keep the whole vendor tree in the host package's closure.
        craneLib.removeReferencesToVendoredSourcesHook
      ];
      doInstallCargoArtifacts = false;
      # zig and cargo-zigbuild keep their caches under HOME.
      buildPhaseCargoCommand = ''
        export HOME="$TMPDIR"
        cargo zigbuild --locked --release -p punktfunk-vr-driver --target x86_64-unknown-linux-gnu.2.31
      '';
      installPhaseCommand = ''
        install -Dm0644 drivers/steamvr/driver.vrdrivermanifest "$out/driver.vrdrivermanifest"
        install -Dm0644 target/x86_64-unknown-linux-gnu/release/libdriver_punktfunk.so \
          "$out/bin/linux64/driver_punktfunk.so"
        cp -R drivers/steamvr/resources "$out/"
      '';
      doInstallCheck = true;
      installCheckPhase = "sh scripts/ci/check-steamvr-driver.sh \"$out\"";
      meta = meta // {
        description = "punktfunk SteamVR driver (loaded by vrserver in Steam's runtime container)";
      };
    }
  );
in
{
  inherit punktfunk-tray;

  punktfunk-host = craneLib.buildPackage (
    commonArgs
    // {
      pname = "punktfunk-host";
      # HOST + ENCODE WORKER — the tray is a separate derivation (see the note above; co-building
      # crashes it), but punktfunk-encode-worker belongs here: it is the capability-carrying half of
      # the PyroWave encode path, it shares the host's dependency graph by design, and host and
      # worker version-check each other over their socket, so they must be built and shipped
      # lockstep. It is a SEPARATE executable, never a hardlink or a host subcommand — on
      # file-capability channels a shared inode would share the capability and make the host
      # unidentifiable to KWin (see the note in nixos-module.nix). Without `-p` here crane never
      # builds it and `$out/bin` simply would not contain it.
      cargoExtraArgs =
        "--locked -p punktfunk-host -p punktfunk-encode-worker "
        + "--features punktfunk-host/nvenc,punktfunk-host/vulkan-encode";

      PUNKTFUNK_BUILD_VERSION = buildVersion;

      buildInputs = [
        pipewire # libpipewire-0.3 + libspa-0.2 (portal capture + the `pipewire` crate)
        wayland # libwayland-client (wlr / KWin fake_input backends)
        libxkbcommon # virtual-keyboard keymap build/validate
        libGL # pf-zerocopy's imp/egl/gl.rs `#[link(name = "GL")]`
        gbm # pf-zerocopy's imp/gbm.rs `#[link(name = "gbm")]`
        vulkan-loader # ash (Vulkan-Video encode + the dmabuf→VK bridge); loaded at runtime
        libva # pf-libva (native VAAPI encode); dlopen'd
      ];

      # KWin resolves a streaming client to a .desktop by matching /proc/<pid>/exe against `Exec`, so
      # the host's authorization .desktop must name the ACTUAL binary path (the store path here). The
      # tray/client .desktop Exec lines are rewritten for the same reason (menu launch / autostart).
      postInstall = ''
        # The status tray, built in its own derivation (see the punktfunk-tray note above) so its zbus
        # stays on async-io; ship it in the host's $out so the tray .desktop below resolves it.
        install -Dm0755 ${punktfunk-tray}/bin/punktfunk-tray "$out/bin/punktfunk-tray"

        # The user unit every channel ships, run from the store path itself: KWin identifies the
        # host by that path. The NixOS module adds its own settings as a drop-in.
        install -Dm0644 scripts/punktfunk-host.service "$out/lib/systemd/user/punktfunk-host.service"
        substituteInPlace "$out/lib/systemd/user/punktfunk-host.service" \
          --replace-fail "%h/punktfunk/target/release/punktfunk-host" "$out/bin/punktfunk-host"

        # The SteamVR driver folder, as a link to its own store path.
        mkdir -p "$out/lib/punktfunk"
        ln -s ${steamvrDriver} "$out/lib/punktfunk/steamvr"
        for f in LICENSE-MIT LICENSE-APACHE THIRD-PARTY-NOTICES.txt; do
          install -Dm0644 "$f" "$out/share/licenses/punktfunk-host/$f"
        done

        # udev: /dev/uinput + /dev/uhid (virtual gamepads) + the vhci sysfs perms for the virtual Deck.
        install -Dm0644 scripts/60-punktfunk.rules "$out/lib/udev/rules.d/60-punktfunk.rules"
        # NetworkManager hook: a connected Steam Frame wireless adapter stays out of power save.
        install -Dm0755 packaging/linux/90-punktfunk-frame-adapter \
          "$out/lib/NetworkManager/dispatcher.d/90-punktfunk-frame-adapter"
        # WirePlumber: hold a DualSense's sound card open + keep it off the graph clock.
        install -Dm0644 scripts/60-punktfunk-dualsense.conf "$out/share/wireplumber/wireplumber.conf.d/60-punktfunk-dualsense.conf"

        # KWin Desktop-mode authorization (zkde_screencast + fake_input). Point Exec at the store binary.
        install -Dm0644 packaging/linux/io.unom.punktfunk.host.desktop \
          "$out/share/applications/io.unom.punktfunk.host.desktop"
        substituteInPlace "$out/share/applications/io.unom.punktfunk.host.desktop" \
          --replace-fail "/usr/bin/punktfunk-host" "$out/bin/punktfunk-host"

        # The tray's launcher + hicolor status icons. The host writes its per-user autostart entry.
        install -Dm0644 packaging/linux/io.unom.punktfunk.starthost.desktop \
          "$out/share/applications/io.unom.punktfunk.starthost.desktop"
        substituteInPlace "$out/share/applications/io.unom.punktfunk.starthost.desktop" \
          --replace-fail "/usr/bin/punktfunk-tray" "$out/bin/punktfunk-tray"
        # Opens the web console signed in: a person's own inside their seat, the operator's elsewhere.
        install -Dm0644 packaging/linux/io.unom.punktfunk.webconsole.desktop \
          "$out/share/applications/io.unom.punktfunk.webconsole.desktop"
        substituteInPlace "$out/share/applications/io.unom.punktfunk.webconsole.desktop" \
          --replace-fail "/usr/bin/punktfunk-host" "$out/bin/punktfunk-host"
        for sz in 22x22 48x48; do
          for png in packaging/linux/icons/hicolor/$sz/apps/*.png; do
            install -Dm0644 "$png" "$out/share/icons/hicolor/$sz/apps/$(basename "$png")"
          done
        done

        # Reference material: headless session helpers, example env files, the OpenAPI doc.
        install -Dm0755 scripts/headless/run-headless-kde.sh  "$out/share/punktfunk-host/headless/run-headless-kde.sh"
        install -Dm0644 scripts/headless/kde-authorized       "$out/share/punktfunk-host/headless/kde-authorized"
        install -Dm0644 scripts/headless/punktfunk-sink.conf  "$out/share/punktfunk-host/headless/punktfunk-sink.conf"
        install -Dm0644 scripts/host.env.example              "$out/share/punktfunk-host/host.env.example"
        install -Dm0644 packaging/bazzite/host.env            "$out/share/punktfunk-host/host.env.bazzite"
        install -Dm0644 packaging/kde/host.env                "$out/share/punktfunk-host/host.env.kde"
        install -Dm0644 api/openapi.json                      "$out/share/punktfunk-host/openapi.json"
      '';

      # Run AFTER fixup, and add every dlopen'd library by hand. A `buildInputs` entry only reaches
      # RUNPATH when something DT_NEEDEDs it, and nothing links these: ash and volk dlopen
      # libvulkan.so.1, pf-libva dlopens libva.so.2. The driver link (`addDriverRunpath`) covers
      # libcuda.so.1 / libnvidia-encode.so.1 / libnvidia-ml.so.1 / libEGL.so.1 and the vendor ICD,
      # but carries neither the Khronos loader nor libva. A miss here is silent: the codepath just
      # reports "unavailable" and falls back.
      postFixup = ''
        # Both binaries dlopen the GPU stack; the worker owns the Vulkan devices for PyroWave and
        # the NVIDIA frame convert, and without it the host silently falls back to default
        # priority. The tray (its own derivation, copied in above) does not.
        for b in punktfunk-host punktfunk-encode-worker; do
          addDriverRunpath "$out/bin/$b"
          patchelf --add-rpath "${vulkan-loader.out}/lib" "$out/bin/$b"
          patchelf --add-rpath "${libva.out}/lib" "$out/bin/$b"
          # Assert each soname RESOLVES, not merely that a directory is listed: a package whose
          # default output is `dev` puts a lib-less path on RUNPATH and the dlopen still fails.
          for s in libvulkan.so.1 libva.so.2; do
            ok=""
            for d in $(patchelf --print-rpath "$out/bin/$b" | tr : ' '); do
              [ -e "$d/$s" ] && ok=1
            done
            [ -n "$ok" ] || { echo "$b: $s unresolvable from RUNPATH"; exit 1; }
          done
        done
      '';

      meta = meta // {
        description = "Low-latency desktop/game streaming host (Moonlight-compatible + native punktfunk/2)";
        mainProgram = "punktfunk-host";
      };
    }
  );

  # The seat supervisor: a root daemon, the helpers its units run, and those units and tmpfiles
  # rules with the /usr/libexec path rewritten to this store path. The NixOS module installs them
  # through `systemd.packages` and `systemd.tmpfiles.packages`. The door's files ride along: its
  # two host and console units still name /usr/bin, which the module points at its own packages.
  # No GPU runpath: it links pf-inject for the pads it builds, not the capture or encode stack.
  punktfunk-seats = craneLib.buildPackage (
    commonArgs
    // {
      pname = "punktfunk-seats";
      cargoExtraArgs = "--locked -p punktfunk-seats --bin punktfunk-seats";

      # bash is a host input so the fixup rewrites the helpers' shebangs to it.
      buildInputs = [
        libxkbcommon # pf-inject's keymap
        bash
      ];

      # Nothing links libpam, so a `buildInputs` entry never reaches RUNPATH: add it by hand, and
      # assert the soname resolves. A miss refuses every adopt of an existing account.
      postFixup = ''
        patchelf --add-rpath "${linux-pam}/lib" "$out/libexec/punktfunk/punktfunk-seats"
        ok=""
        for d in $(patchelf --print-rpath "$out/libexec/punktfunk/punktfunk-seats" | tr : ' '); do
          [ -e "$d/libpam.so.0" ] && ok=1
        done
        [ -n "$ok" ] || { echo "punktfunk-seats: libpam.so.0 unresolvable from RUNPATH"; exit 1; }
      '';

      postInstall = ''
        install -d "$out/libexec/punktfunk"
        mv "$out/bin/punktfunk-seats" "$out/libexec/punktfunk/"
        rmdir "$out/bin"
        for f in seat-session seat-reap; do
          install -Dm0755 "packaging/linux/$f" "$out/libexec/punktfunk/$f"
        done
        for f in punktfunk-seats.service punktfunk-seat@.service; do
          install -Dm0644 "packaging/linux/$f" "$out/lib/systemd/system/$f"
          substituteInPlace "$out/lib/systemd/system/$f" \
            --replace-fail /usr/libexec/punktfunk "$out/libexec/punktfunk"
        done
        # Its host is another package's: the module sets the store path.
        install -Dm0644 scripts/punktfunk-seat-desk@.service "$out/lib/systemd/user/punktfunk-seat-desk@.service"
        install -Dm0644 packaging/linux/punktfunk-seats.tmpfiles "$out/lib/tmpfiles.d/punktfunk-seats.conf"
        # A seat's pads: the rule runs `punktfunk-seats node-owner` from this store path.
        install -Dm0644 packaging/linux/65-punktfunk-seats.rules "$out/lib/udev/rules.d/65-punktfunk-seats.rules"
        substituteInPlace "$out/lib/udev/rules.d/65-punktfunk-seats.rules" \
          --replace-fail /usr/libexec/punktfunk "$out/libexec/punktfunk"
        install -Dm0755 packaging/linux/door-helper "$out/libexec/punktfunk/door-helper"
        substituteInPlace "$out/libexec/punktfunk/door-helper" \
          --replace-fail /usr/libexec/punktfunk "$out/libexec/punktfunk"
        for f in punktfunk-door.service punktfunk-door-on@.service punktfunk-door-off@.service; do
          install -Dm0644 "packaging/linux/$f" "$out/lib/systemd/system/$f"
          substituteInPlace "$out/lib/systemd/system/$f" \
            --replace-fail /usr/libexec/punktfunk "$out/libexec/punktfunk"
        done
        install -Dm0644 packaging/linux/punktfunk-web-door.service \
          "$out/lib/systemd/system/punktfunk-web-door.service"
        install -Dm0644 packaging/linux/49-punktfunk-door.rules \
          "$out/share/polkit-1/rules.d/49-punktfunk-door.rules"
        # seat-session seeds the portal grant and the virtual speaker from these two files. They
        # live in the package, not the host's, so the store path does not depend on the host build.
        for f in kde-authorized punktfunk-sink.conf; do
          install -Dm0644 "scripts/headless/$f" "$out/share/punktfunk/headless/$f"
        done
        substituteInPlace "$out/libexec/punktfunk/seat-session" \
          --replace-fail /usr/share/punktfunk/headless "$out/share/punktfunk/headless"
      '';

      meta = meta // {
        description = "punktfunk seat supervisor (a user, a session and a host per profile)";
      };
    }
  );

  punktfunk-client = craneLib.buildPackage (
    commonArgs
    // {
      pname = "punktfunk-client";
      cargoExtraArgs = "--locked -p punktfunk-client-linux -p punktfunk-client-session -p punktfunk-cli";

      # skia-bindings replaces `{key}` with the key it needs. A stale pin then names a missing file
      # and fails the build, where a literal path would unpack bindings of another Skia.
      SKIA_BINARIES_URL = "file://" + builtins.replaceStrings [ skiaKey ] [ "{key}" ] "${skiaArchive}";

      nativeBuildInputs = commonArgs.nativeBuildInputs ++ [ wrapGAppsHook4 ];

      # The client decodes natively (pf-vkdecode / pf-vaapi — libva is dlopen'd, never linked —
      # / openh264 + rav1d, both built from vendored source).
      buildInputs = [
        pipewire # PipeWire audio playback + mic capture
        fontconfig # Skia's system fonts (stats overlay + gamepad console)
        freetype
        sdl3 # window + gamepads (SDL3 HIDAPI: DualSense touchpad/motion/triggers)
        gtk4 # the GTK4 shell (clients/linux, relm4)
        libadwaita
        glib
        librsvg # gdk-pixbuf SVG loader for symbolic icons
        gsettings-desktop-schemas
        adwaita-icon-theme
        libxkbcommon
        libGL
        vulkan-loader # ash presenter + Vulkan-Video decode (loaded at runtime)
        libva # pf-vaapi decode; dlopen'd, so the postFixup below is what actually finds it
      ];

      # wrapGApp needs to run on the real ELF, and addDriverRunpath must run post-shrink — so disable
      # the hook's blanket auto-wrap and drive both by hand in postFixup (see the host note above).
      dontWrapGApps = true;

      postInstall = ''
        # hidraw access for the seated user's DualSense (SDL HIDAPI full-fidelity path).
        install -Dm0644 scripts/70-punktfunk-client.rules "$out/lib/udev/rules.d/70-punktfunk-client.rules"

        # The app icon the desktop entry (and the About dialog) name.
        install -Dm0644 packaging/linux/icons/hicolor/scalable/apps/io.unom.punktfunk.svg \
          "$out/share/icons/hicolor/scalable/apps/io.unom.punktfunk.svg"
        # The CamelCase icon name, which desktop entries users already have still name.
        ln -s io.unom.punktfunk.svg "$out/share/icons/hicolor/scalable/apps/io.unom.Punktfunk.svg"

        # Desktop launchers: the shell, and the gamepad console. Exec names the store binary
        # (wrapped below).
        for d in io.unom.punktfunk io.unom.punktfunk.console; do
          install -Dm0644 "packaging/linux/$d.desktop" "$out/share/applications/$d.desktop"
          substituteInPlace "$out/share/applications/$d.desktop" \
            --replace-fail "Exec=punktfunk-client" "Exec=$out/bin/punktfunk-client"
        done
      '';

      postFixup = ''
        # Same three runpath entries as the host: the driver link for the vendor ICD and libEGL,
        # vulkan-loader for the presenter and Vulkan-Video decode, libva for pf-vaapi decode.
        for b in punktfunk-client punktfunk-session; do
          addDriverRunpath "$out/bin/$b"
          patchelf --add-rpath "${vulkan-loader.out}/lib" "$out/bin/$b"
          patchelf --add-rpath "${libva.out}/lib" "$out/bin/$b"
          for s in libvulkan.so.1 libva.so.2; do
            ok=""
            for d in $(patchelf --print-rpath "$out/bin/$b" | tr : ' '); do
              [ -e "$d/$s" ] && ok=1
            done
            [ -n "$ok" ] || { echo "$b: $s unresolvable from RUNPATH"; exit 1; }
          done
        done
        # Only the GTK shell needs the GApps wrapper (GSETTINGS_SCHEMA_DIR, icon themes, typelibs);
        # the ash session binary is not a GTK app. Wrap last: it renames the ELF just patched.
        wrapGApp "$out/bin/punktfunk-client"
      '';

      meta = meta // {
        description = "Native Linux punktfunk/2 streaming client (GTK4 shell + Vulkan session)";
        mainProgram = "punktfunk-client";
      };
    }
  );

  # --- management web console (punktfunk-web) ------------------------------------------------------
  # The browser console every client needs for SPAKE2 PIN pairing + host status: a TanStack Start /
  # React app that vite builds into a Nitro SSR bundle, run on `bun` (the Nitro `bun` preset + a
  # custom Bun.serve TLS entry — node can't run it; web/nitro-entry/bun-https.mjs). This mirrors the
  # Debian punktfunk-web .deb (packaging/debian/build-web-deb.sh) and the RPM's `--with web`
  # subpackage, which the host package Recommends so a default install pulls the console too.
  #
  # Unlike apt/dnf — which have no bun in their repos and so VENDOR a bun binary into the package —
  # Nix has `pkgs.bun`, so the launcher just execs it from the store (no vendored runtime). The
  # systemd `--user` units ship here; the NixOS module adds its drop-ins and the firewall.
  punktfunk-web = stdenvNoCC.mkDerivation {
    pname = "punktfunk-web";
    inherit src version;
    # nodejs: `bun run codegen` ends in a literal `node tools/check-i18n.mjs`, so `node` must be on
    # PATH. (The JS CLIs' own `#!/usr/bin/env node` shebangs are already rewritten inside the
    # bun2nix cache.) bun is the RUNTIME — the launcher execs it; node is build-time only.
    nativeBuildInputs = [
      bun
      nodejs
      makeWrapper
      bun2nix.hook
    ];

    # node_modules, materialised offline. `bun.nix` (generated from web/bun.lock by the `bun2nix`
    # devDependency's postinstall hook, and committed) lists ONE `fetchurl` per package, keyed by
    # the lockfile's own integrity hash — including the @unom scope, whose tarball URLs the
    # lockfile records in full (web/.npmrc → https://git.unom.io/api/packages/unom/npm/, read-public,
    # the same anonymous pull CI's rpm/deb builds do). No aggregate deps hash to bump.
    bunDeps = bun2nix.fetchBunDeps { bunNix = src + "/web/bun.nix"; };
    # `src` is the whole repo; the console (and its lockfile) live in web/.
    bunRoot = "web";
    # bun 1.4.4 keys a registry with a path as `@@<host>__<hash of its URL>@@@1`. bun2nix 2.1.2
    # still writes `@@<host>@@@1`, so the offline install would miss the @unom scope. The hash is
    # bun's for the web/.npmrc URL: moving that URL, bun or bun2nix means checking it again.
    postBunSetInstallCacheDirPhase = ''
      grep -qx '@unom:registry=https://git.unom.io/api/packages/unom/npm/' web/.npmrc \
        || { echo "web/.npmrc registry moved: recheck the @unom cache name" >&2; exit 1; }
      # The hook's copy keeps the store's read-only modes.
      chmod u+w "$BUN_INSTALL_CACHE_DIR/@unom"
      for d in "$BUN_INSTALL_CACHE_DIR"/@unom/*@@git.unom.io@@@1; do
        if [ -e "$d" ]; then mv "$d" "''${d%@@git.unom.io@@@1}@@git.unom.io__4edaa278c5298c3a@@@1"; fi
      done
    '';
    # The install-time `prepare` codegen is run explicitly in buildPhase instead (below), matching
    # the deb/rpm builders — and the dependency lifecycle scripts stay off (playwright's would
    # try to download browsers).
    dontRunLifecycleScripts = true;
    # We drive the build/install ourselves; don't let the hook default them to `bun build`/`bun test`.
    dontUseBunBuild = true;
    dontUseBunCheck = true;
    dontUseBunInstall = true;
    # The hook's own patch phase would `patchShebangs .` over the ENTIRE repo checkout, rewriting
    # shell scripts we ship verbatim (scripts/web-init.sh). node_modules needs no patching — bun2nix
    # already patched each package's shebangs inside the cache.
    dontUseBunPatch = true;
    # …which also means setting HOME ourselves; bun writes there during install.
    preConfigure = ''
      export HOME=$TMPDIR
    '';

    # Everything past the deps fetch is offline: codegen + the vite build take every input from the
    # installed node_modules, the checked-in api/openapi.json, web/project.inlang and the
    # l10n/messages it names (`src` is the whole repo, so they are there).
    #
    # ⚠ "Offline" is load-bearing and NOT self-enforcing. inlang resolves the plugins in
    # web/project.inlang/settings.json `modules`, and a failed import is only a WARNING there:
    # paraglide then prints "Successfully compiled", exits 0, and emits ZERO messages, so the
    # console builds fine and dies at SSR time with every `m.foo()` undefined. The plugin is a
    # normal devDependency referenced by path, and `bun run codegen` ends in tools/check-i18n.mjs,
    # which fails the build on a remote module or a short message count. Keep both properties.
    buildPhase = ''
      runHook preBuild
      # node_modules is already in place: the bun2nix hook ran an offline `bun install` in web/
      # (bunRoot) off the store-fetched cache, before this phase.
      cd web
      # `codegen` = orval (a typed React-Query client from ../api/openapi.json) + paraglide-js i18n
      # compile; both write into src/ and are prerequisites of the build (normally the install-time
      # `prepare` hook, which `dontRunLifecycleScripts` skips above).
      bun run codegen
      # `build` = vite build ⇒ the Nitro `bun`-preset SSR bundle in .output (our Bun.serve TLS entry).
      bun run build
      # Guard: assert we produced the bun bundle, not a node one (same check the deb/rpm builders do).
      grep -q 'Bun\.serve' .output/server/index.mjs \
        || { echo "ERROR: web/.output is not a bun bundle (wrong nitro preset)" >&2; exit 1; }
      cd ..
      runHook postBuild
    '';

    installPhase = ''
      runHook preInstall
      # The SSR bundle + its static assets, plus the first-run helper and env sample.
      mkdir -p $out/share/punktfunk-web/.output
      cp -R web/.output/server $out/share/punktfunk-web/.output/server
      cp -R web/.output/public $out/share/punktfunk-web/.output/public
      install -Dm0755 scripts/web-init.sh $out/share/punktfunk-web/web-init.sh
      install -Dm0644 web/web.env.example $out/share/punktfunk-web/web.env.example

      # The user units every channel ships, pointed at this store path.
      install -Dm0644 scripts/punktfunk-web.service $out/lib/systemd/user/punktfunk-web.service
      install -Dm0644 scripts/punktfunk-web-init.service \
        $out/lib/systemd/user/punktfunk-web-init.service
      substituteInPlace $out/lib/systemd/user/punktfunk-web.service \
        --replace-fail /usr/bin/punktfunk-web-server $out/bin/punktfunk-web-server
      substituteInPlace $out/lib/systemd/user/punktfunk-web-init.service \
        --replace-fail /usr/share/punktfunk-web $out/share/punktfunk-web

      # PATH-stable launcher: run the SSR bundle on bun from the store (mirrors the deb/rpm
      # /usr/bin/punktfunk-web-server, minus the vendored-bun indirection).
      makeWrapper ${bun}/bin/bun $out/bin/punktfunk-web-server \
        --add-flags "$out/share/punktfunk-web/.output/server/index.mjs"
      runHook postInstall
    '';

    dontFixup = true;

    meta = meta // {
      description = "punktfunk management web console (Nitro SSR on bun + React)";
      mainProgram = "punktfunk-web-server";
    };
  };

  # --- plugin/script runner (punktfunk-scripting) --------------------------------------------------
  # The host's automation runner: the `@punktfunk/host` SDK's `punktfunk-scripting` CLI (built on
  # Effect), which discovers ~/.config/punktfunk/{scripts,plugins} and supervises each unit as an
  # Effect fiber. It runs on `bun` (it import()s the operator's `.ts` plugin files, which only bun
  # can do). Mirrors the Debian punktfunk-scripting .deb / the RPM's `--with scripting` subpackage,
  # which the host package Recommends. Its systemd --user unit ships here too.
  #
  # Like the deb/rpm we `bun build` the runner into one self-contained JS (effect inlined), but
  # the launcher execs `pkgs.bun` from the store instead of a vendored bun.
  punktfunk-scripting = stdenvNoCC.mkDerivation {
    pname = "punktfunk-scripting";
    inherit src version;
    nativeBuildInputs = [
      bun
      makeWrapper
      bun2nix.hook
    ];

    # Same bun2nix wiring as punktfunk-web, against sdk/bun.lock's generated sdk/bun.nix (kept in
    # step by the `bun2nix` devDependency's `prepare` script — `prepare`, not `postinstall`,
    # because sdk/ is the PUBLISHED @punktfunk/host package and a postinstall would then run on
    # every consumer's install). No aggregate deps hash to bump.
    bunDeps = bun2nix.fetchBunDeps { bunNix = src + "/sdk/bun.nix"; };
    bunRoot = "sdk";
    dontRunLifecycleScripts = true; # matches the deb/rpm/windows SDK builds' `--ignore-scripts`
    dontUseBunBuild = true;
    dontUseBunCheck = true;
    dontUseBunInstall = true;
    dontUseBunPatch = true;
    preConfigure = ''
      export HOME=$TMPDIR
    '';

    # `bun build --target=bun` bundles the runner CLI to ONE self-contained JS: effect + the SDK
    # are inlined, and the runner's dynamic `import()` of the operator's plugin files is left as a
    # runtime import (bun keeps unresolvable dynamic specifiers external). Fully offline.
    buildPhase = ''
      runHook preBuild
      # node_modules is already in place (bun2nix hook, offline `bun install` in sdk/).
      ( cd sdk && bun build src/runner-cli.ts --target=bun --outfile=$TMPDIR/runner-cli.js )
      grep -q 'attempt=' $TMPDIR/runner-cli.js \
        || { echo "ERROR: runner bundle missing the dynamic plugin import — wrong build" >&2; exit 1; }
      runHook postBuild
    '';

    installPhase = ''
      runHook preInstall
      install -Dm0644 $TMPDIR/runner-cli.js $out/share/punktfunk-scripting/runner-cli.js
      # Launcher: run the bundle on bun from the store (mirrors the deb/rpm /usr/bin/punktfunk-scripting).
      makeWrapper ${bun}/bin/bun $out/bin/punktfunk-scripting \
        --add-flags "$out/share/punktfunk-scripting/runner-cli.js"
      # The user unit every channel ships, sandbox included. NixOS has no /bin/mkdir.
      install -Dm0644 scripts/punktfunk-scripting.service \
        $out/lib/systemd/user/punktfunk-scripting.service
      install -Dm0644 scripts/punktfunk-scripting-seat@.service \
        $out/lib/systemd/user/punktfunk-scripting-seat@.service
      for unit in punktfunk-scripting.service punktfunk-scripting-seat@.service; do
        substituteInPlace $out/lib/systemd/user/$unit \
          --replace-fail /usr/bin/punktfunk-scripting $out/bin/punktfunk-scripting
      done
      substituteInPlace $out/lib/systemd/user/punktfunk-scripting.service \
        --replace-fail =+/bin/mkdir =+${coreutils}/bin/mkdir
      runHook postInstall
    '';

    dontFixup = true;

    meta = meta // {
      description = "punktfunk plugin/script runner (Effect SDK on bun)";
      mainProgram = "punktfunk-scripting";
    };
  };
}
