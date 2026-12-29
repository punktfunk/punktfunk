# NixOS integration for punktfunk — the declarative equivalent of everything the RPM/deb do in
# their %install + %post (packaging/rpm/punktfunk.spec, packaging/debian/build-deb.sh):
# the systemd *user* service, the uinput/uhid/vhci udev rules, the vhci-hcd autoload, the 32 MB
# UDP socket-buffer sysctls, the firewall openers, the `input`- and `punktfunk`-group membership
# for virtual gamepads, the management web console (`services.punktfunk.web`, on by default with
# the host — the RPM/deb Recommends), and the plugin/script runner
# (`services.punktfunk.scripting`, likewise on by default — the game-library scanners are plugins),
# and the seat supervisor (`services.punktfunk.seats`, off by default).
#
# Usage (flake):
#   { inputs.punktfunk.url = "git+https://git.unom.io/unom/punktfunk?ref=nix-stable";
#     outputs = { punktfunk, nixpkgs, ... }: {
#       nixosConfigurations.myhost = nixpkgs.lib.nixosSystem {
#         modules = [ punktfunk.nixosModules.default
#                     { services.punktfunk.host.enable = true;
#                       services.punktfunk.host.users = [ "alice" ]; } ];
#       };
#     };
#   }
#
# The host is fundamentally a per-user, in-graphical-session service (it drives the live
# compositor, PipeWire and the desktop portals), so it ships as a `systemd.user` unit. The module
# starts host and console together: at every desktop login with `desktopSession = true`, at every
# login with `autoStart = true` (and `users.users.<u>.linger = true` for a headless appliance).
# Otherwise run `systemctl --user enable --now punktfunk-host punktfunk-web`.
self:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  inherit (lib)
    mkEnableOption
    mkOption
    mkIf
    mkMerge
    mkDefault
    types
    optional
    optionals
    literalExpression
    concatStringsSep
    mapAttrsToList
    genAttrs
    ;

  cfg = config.services.punktfunk;
  system = pkgs.stdenv.hostPlatform.system;

  # The host, client and gamescope load this system's GPU driver from /run/opengl-driver. A shared
  # library loads once per process, so the driver gets the binary's copy of each library both use.
  # The cached build serves when no such copy is older than the system's; else the system builds.
  sharedLibraries = p: [
    (lib.versions.majorMinor p.glibc.version) # glibc adds symbol versions per release, not per patch
    p.stdenv.cc.cc.version # libstdc++
    p.libdrm.version
    p.wayland.version
    (p.libxcb or p.xorg.libxcb).version
    p.expat.version
    p.zlib.version
    p.zstd.version
  ];
  pinnedLibraries = sharedLibraries self.lib.pinnedPkgs.${system};
  systemLibraries = sharedLibraries pkgs;
  driverLoadsCached = lib.all lib.id (
    lib.zipListsWith lib.versionAtLeast pinnedLibraries systemLibraries
  );
  # Gamescope's WSI layer also loads into the system's games, so its libraries must match exactly.
  layerLoadsCached = pinnedLibraries == systemLibraries;
  pick = cachedLoads: name: (if cachedLoads then self.packages.${system} else systemBuilt).${name};
  systemBuilt = self.lib.packagesWith pkgs;
  defaultText =
    rule: name:
    lib.literalMD "`punktfunk.packages.\${system}.${name}` (in the binary cache) when this system's shared libraries are ${rule} the pinned nixpkgs', else `(punktfunk.lib.packagesWith pkgs).${name}`";

  # host.env rendering: booleans → 1/0 (what PUNKTFUNK_* knobs expect), everything else verbatim.
  renderVal = v: if lib.isBool v then (if v then "1" else "0") else toString v;
  renderEnv =
    attrs: concatStringsSep "\n" (mapAttrsToList (k: v: "${k}=${renderVal v}") attrs) + "\n";

  hostSettingsFile = pkgs.writeText "punktfunk-host.env" (renderEnv cfg.host.settings);

  # The owner's row runs the owner's host from seat-session, not from the user unit, so it takes
  # the same settings and the `gamestream` flag as a file: seat-session reads it for the owner
  # alone (PUNKTFUNK_OWNER_ENV), so a seat of its own never sees them.
  ownerSettingsFile = pkgs.writeText "punktfunk-owner.env" (
    renderEnv (cfg.host.settings // lib.optionalAttrs cfg.host.gamestream { PUNKTFUNK_GAMESTREAM = true; })
  );

  # WHICH users' `systemd --user` instances may run these units — and why they need saying at all.
  #
  # `systemd.user.*` installs into EVERY user's manager; there is no per-user form of it in NixOS.
  # Combined with `autoStart` putting the units in `default.target`, that includes **root**, whose
  # `user@0.service` springs into existence the moment anybody so much as SSHes in as root. Root's
  # copy of the host then wins the race for the fixed ports and the desktop user's copy fails
  # forever on `bind RTSP 48010: Address already in use` — with every other listener in its log
  # having bound fine, so it reads like a clash with some unrelated program rather than a second
  # copy of itself.
  #
  # `host.users` is already documented as "the host runs as these users' systemd --user service",
  # so it is the right scope. When it is empty we cannot name the intended user, so fall back to
  # excluding system users — which is precisely what keeps root out — and leave the module header's
  # manual `systemctl --user enable --now punktfunk-host` route working for any normal login.
  #
  # ⚠ The `|` prefix is load-bearing: it makes each entry a TRIGGERING condition, and systemd ORs
  # those. Plain repeated `ConditionUser=` lines are ANDed, so a two-user list would match NOBODY.
  # Non-triggering conditions on the same unit (punktfunk-host's and punktfunk-web's
  # ConditionPathExists) still have to hold, which is the behaviour we want.
  userScope = if cfg.host.users == [ ] then [ "!@system" ] else map (u: "|${u}") cfg.host.users;

  # The gamescope a session starts: the wrapper with CAP_SYS_NICE for a user who may run it, else
  # the store build at normal priority. A user manager on a person's account lacks the group.
  gamescopeLauncher = pkgs.writeShellScriptBin "punktfunk-gamescope" ''
    w=${config.security.wrapperDir}/punktfunk-gamescope
    [ -x "$w" ] && exec "$w" "$@"
    exec ${cfg.host.gamescopePackage}/bin/punktfunk-gamescope "$@"
  '';

  # What the seat supervisor, seat-session and the door helper run: useradd/groupadd/usermod,
  # setpriv/runuser, setfacl, loginctl/systemctl, pkill, a compositor. The system
  # profile carries kwin if the desktop has it; the patched gamescope is the same one the host
  # unit puts on its PATH.
  seatPath = [
    config.system.path
    pkgs.bash
    pkgs.coreutils
    pkgs.util-linux
    pkgs.shadow
    pkgs.acl
    pkgs.gawk
  ]
  ++ optional cfg.host.gamescopeHdr gamescopeLauncher;

  # Native punktfunk ports (QUIC control and media + discovery + mgmt API).
  nativeTCP = [ 47990 ]; # mgmt/library REST API (HTTPS + mTLS)
  nativeUDP = [
    9777
    9778
    5353
  ]; # QUIC control plane + browser streaming (closed until switched on) + mDNS
  # GameStream/Moonlight-compat fixed ports (opt-in with `host.gamestream`).
  gamestreamTCP = [
    47984
    47989
    48010
  ];
  gamestreamUDP = [
    47998
    47999
    48000
  ];
in
{
  options.services.punktfunk = {
    host = {
      enable = mkEnableOption "the punktfunk streaming host (systemd --user service + system wiring)";

      package = mkOption {
        type = types.package;
        default = pick driverLoadsCached "punktfunk-host";
        defaultText = defaultText "no newer than" "punktfunk-host";
        description = ''
          The punktfunk-host package (bundles punktfunk-host + punktfunk-tray). The cached build
          when it can load this system's GPU driver, else built from this system's nixpkgs.
        '';
      };

      gamestream = mkOption {
        type = types.bool;
        default = false;
        description = ''
          Advertise the GameStream/Moonlight-compatible planes (`serve --gamestream`) so a stock
          Moonlight client can pair, and open their firewall ports. OPT-IN (default `false`,
          matching every other package route): Moonlight pairs over plain HTTP, so the default is
          the native-only host — Punktfunk clients only. Enable only on a trusted LAN.
        '';
      };

      autoStart = mkOption {
        type = types.bool;
        default = false;
        description = ''
          Start the host automatically in every user's graphical session (adds it to the user
          `default.target`). For a login-less appliance, also enable lingering for the host user
          (`users.users.<name>.linger = true`) so the user service comes up at boot.

          "Every user" is bounded by `host.users` via `ConditionUser=` — without that bound this
          option also starts a host in ROOT's user manager the moment anybody logs in as root, and
          that copy takes the ports from the real one. Set `host.users` on a multi-user box.
        '';
      };

      desktopSession = mkOption {
        type = types.bool;
        default = false;
        description = ''
          Bind the host to the DESKTOP LOGIN session's lifetime
          (`PartOf=`/`WantedBy=graphical-session.target`), so a Plasma/GNOME restart restarts the
          host with it.

          Turn this on for a machine somebody logs into. Without it, when the compositor restarts
          (a crash, a logout/login, "restart the shell") the host keeps running while holding a
          Wayland socket and a portal D-Bus connection that both died with the old compositor. It
          cannot recover either in-process, and the failure is silent: the host still listens,
          still answers, and every session it then serves fails at capture. A host that idles for
          days between sessions is exactly the shape that gets discovered at the worst moment.

          Leave it OFF for an appliance — a pinned `PUNKTFUNK_COMPOSITOR`, a headless KWin or a
          gamescope box. Those start their own compositor and may never reach
          `graphical-session.target` at all, and this would leave the host permanently stopped.

          No effect under sway/Hyprland or any session not managed by systemd (they never reach
          that target either): there, start the host from the compositor's own config, after
          `systemctl --user import-environment`, so it dies and comes back with the session.

          This is the declarative equivalent of the `scripts/punktfunk-host-desktop-session.conf`
          drop-in the deb/rpm document for the same route.

          The web console starts with the host at every desktop login too (`web.enable`), but is
          not bound to the session: it keeps running through a compositor restart.
        '';
      };

      users = mkOption {
        type = types.listOf types.str;
        default = [ ];
        example = [ "alice" ];
        description = ''
          Users to add to the `input` and `punktfunk` groups — required for the virtual gamepads
          the host creates: `input` covers `/dev/uinput` and `/dev/uhid`, `punktfunk` covers the
          usbip/vhci nodes the virtual Steam Deck pad attaches through. The second is separate on
          purpose — it can emulate arbitrary USB hardware, so only list users you would trust with
          that. The host runs as these users' `systemd --user` service. The `CAP_SYS_NICE` encode
          worker runs only for them and seat users; any other account's host encodes at default
          GPU priority.

          This list ALSO scopes the units themselves: they carry a `ConditionUser=` for these
          users, so no other user's `systemd --user` instance can start them. That matters because
          `systemd.user.*` installs into every user's manager — including root's, which exists as
          soon as anyone logs in as root — and a second host silently wins the race for the fixed
          ports, leaving the real one restarting forever on "Address already in use". With
          `seats.enable`, the plugin runner also starts for the seats and the box's owner.

          Left empty, the units are merely refused to SYSTEM users (`ConditionUser=!@system`), so
          any normal login can still run the host by hand and root still cannot.
        '';
      };

      settings = mkOption {
        type = types.attrsOf (
          types.oneOf [
            types.str
            types.int
            types.bool
          ]
        );
        default = { };
        example = literalExpression ''
          {
            PUNKTFUNK_VIDEO_SOURCE = "virtual";
            PUNKTFUNK_COMPOSITOR = "kwin";
            PUNKTFUNK_444 = true;
            RUST_LOG = "info";
          }
        '';
        description = ''
          `host.env` key/value pairs passed to the service via `EnvironmentFile`. See
          `''${package}/share/punktfunk-host/host.env.example` for the full surface. Booleans render
          as `1`/`0`. A key the web console also offers (Host → Settings) is locked there while it
          is set here. Leave empty to rely on the host's per-connect auto-detection of the
          compositor + input backend. Secrets are REFUSED here (this renders to a world-readable
          store path) — use `environmentFile`, or let the host generate them.
        '';
      };

      environmentFile = mkOption {
        type = types.nullOr types.path;
        default = null;
        example = "/run/secrets/punktfunk-host.env";
        description = ''
          Extra `EnvironmentFile` layered AFTER `settings` (its values win), for values that must
          not reach the store. Loaded optionally (a missing file does not fail the unit). With
          seats on, the owner's background session reads it as the owner, so keep it readable by
          them there. The host
          keeps its own credentials in `~/.config/punktfunk/`, owner-only, and takes them out of its
          environment at startup so the games and hooks it launches cannot inherit them.
        '';
      };

      openFirewall = mkOption {
        type = types.bool;
        default = false;
        description = ''
          Open the host's inbound ports. Native punktfunk always: UDP 9777 (QUIC control and
          media), 9778 (browser streaming) + 5353 (mDNS), TCP 47990 (mgmt API). With
          `gamestream = true` also TCP 47984/47989/48010 and UDP 47998/47999/48000. With
          `services.punktfunk.seats.enable` also UDP 9779-9794, the seats a door redirects to and
          their browser streaming.
        '';
      };

      gamescopeHdr = mkOption {
        type = types.bool;
        default = true;
        description = ''
          Put `punktfunk-gamescope` — gamescope carrying punktfunk's `pipewire-hdr` patches — on
          the host service's PATH, so a 10-bit-capable client can stream true HDR10 (BT.2020 PQ)
          off a gamescope virtual output. HDR is attempted by default once the binary is present
          (`PUNKTFUNK_GAMESCOPE_HDR=0` in `settings`/`environmentFile` forces SDR).

          It does NOT replace the system's `gamescope`: the binary has its own name and the host
          prefers it only for the sessions it spawns itself. Costs a gamescope build from source
          — set `false` to skip that build; the host then stays SDR on the gamescope backend.
        '';
      };

      gamescopePackage = mkOption {
        type = types.package;
        default = pick layerLoadsCached "punktfunk-gamescope";
        defaultText = defaultText "the same as" "punktfunk-gamescope";
        description = ''
          The patched gamescope used when `gamescopeHdr = true`. The cached build when its WSI
          layer can also load into this system's games, else built from this system's nixpkgs.
        '';
      };
    };

    client = {
      enable = mkEnableOption "the native punktfunk Linux client";

      package = mkOption {
        type = types.package;
        default = pick driverLoadsCached "punktfunk-client";
        defaultText = defaultText "no newer than" "punktfunk-client";
        description = ''
          The punktfunk-client package (bundles punktfunk-client + punktfunk-session). The cached
          build when it can load this system's GPU driver, else built from this system's nixpkgs.
        '';
      };

      openFirewall = mkOption {
        type = types.bool;
        default = false;
        description = "Open UDP 5353 (mDNS) so the client can auto-discover hosts on the LAN.";
      };
    };

    # The management web console (SPAKE2 PIN pairing + host status) — the browser UI every client
    # needs. Ships by DEFAULT alongside the host (mirrors the RPM's `Recommends: punktfunk-web` and
    # the .deb the host package pulls in), auto-wired to the host's mgmt token + identity cert.
    web = {
      enable = mkOption {
        type = types.bool;
        default = cfg.host.enable;
        defaultText = literalExpression "config.services.punktfunk.host.enable";
        description = ''
          Run the management web console as a `systemd --user` service on TCP 47992 (HTTPS). Enabled
          by default whenever the host is enabled — set to `false` for a console-less host. It
          auto-wires to `~/.config/punktfunk/{mgmt-token,cert.pem,key.pem}` (written by the host's
          `serve`) and generates a login password on first start.
        '';
      };

      package = mkOption {
        type = types.package;
        default = self.packages.${system}.punktfunk-web;
        defaultText = literalExpression "punktfunk.packages.\${system}.punktfunk-web";
        description = "The punktfunk-web package (the bun-built Nitro SSR console bundle).";
      };

      openFirewall = mkOption {
        type = types.bool;
        default = cfg.host.openFirewall;
        defaultText = literalExpression "config.services.punktfunk.host.openFirewall";
        description = ''
          Open TCP 47992 so the console is reachable from other devices on the LAN, and TCP 47993,
          the separate origin its plugin UIs are served from (without it, plugin interfaces do not
          load in the console).
        '';
      };

      bind = mkOption {
        type = types.str;
        default = "0.0.0.0";
        example = "127.0.0.1";
        description = ''
          The address the console listens on: `0.0.0.0` for every interface, `127.0.0.1` for this
          machine only, or one address such as a VPN interface. The plugin-UI origin on 47993
          follows it, always. On any bind the console answers only peers on the local network or a
          VPN (RFC 1918, link-local, IPv6 unique-local, Tailscale's or NetBird's 100.64/10), never
          the internet.

          This is the imperative install's `PUNKTFUNK_UI_BIND` in `host.env`; on NixOS the option
          is the source and `host.env` is not read by the console.
        '';
      };

      autoStart = mkOption {
        type = types.bool;
        default = cfg.host.autoStart;
        defaultText = literalExpression "config.services.punktfunk.host.autoStart";
        description = ''
          Start the console automatically in every user's graphical session (adds it to the user
          `default.target`). Follows the host's `autoStart` by default — for a login-less appliance,
          enable lingering for the user as well.

          Independent of this option, `host.desktopSession` starts the console at every desktop
          login, so a host that starts by itself always has its console.
        '';
      };
    };

    # The plugin/script runner — host automation on bun. Ships with the host (the RPM/deb Recommends
    # it) and, like them, runs by default: the game-library scanners are plugins, so a host with the
    # runner off has an empty library. Opt out with `scripting.autoStart = false` or, per user,
    # `systemctl --user mask punktfunk-scripting`.
    scripting = {
      enable = mkOption {
        type = types.bool;
        default = cfg.host.enable;
        defaultText = literalExpression "config.services.punktfunk.host.enable";
        description = ''
          Install the plugin/script runner and define its `systemd --user` unit
          (`punktfunk-scripting`). Enabled by default whenever the host is, and started by default
          too (see `autoStart`) — the game-library scanners are plugins, so a host without the
          runner has an empty library. It also runs whatever you put in
          `~/.config/punktfunk/scripts` or install as `punktfunk-plugin-*` under
          `~/.config/punktfunk/plugins`. A plugin auto-wires to the host's mgmt token + identity cert.
        '';
      };

      package = mkOption {
        type = types.package;
        default = self.packages.${system}.punktfunk-scripting;
        defaultText = literalExpression "punktfunk.packages.\${system}.punktfunk-scripting";
        description = "The punktfunk-scripting package (the bun-bundled Effect SDK runner).";
      };

      autoStart = mkOption {
        type = types.bool;
        default = cfg.scripting.enable;
        defaultText = literalExpression "config.services.punktfunk.scripting.enable";
        description = ''
          Start the runner automatically in every user's graphical session (adds it to the user
          `default.target`).

          ON by default, matching every other channel: the deb postinst and the RPM `%post` both
          run `systemctl --global enable punktfunk-scripting.service`, and the sysext image bakes
          in the `default.target.wants` symlink. It used to be opt-in here, on the reasoning that
          the runner does nothing until you add scripts or plugins — that stopped being true when
          the game-library scanners became plugins. A host whose runner is off now comes up with an
          empty library and no obvious reason why (design/library-scanner-plugins.md D9).

          It remains opt-OUT: set this to `false`, or per user
          `systemctl --user mask punktfunk-scripting`.
        '';
      };
    };

    # The seat supervisor: a root daemon that gives each profile its own user, logind session,
    # headless desktop and stock host. Off by default, unlike the packaged distros, where the
    # package installs it disabled and the console turns it on: here the option is that decision.
    seats = {
      enable = mkEnableOption "the punktfunk seat supervisor (a user, a session and a host per profile)";

      package = mkOption {
        type = types.package;
        default = self.packages.${system}.punktfunk-seats;
        defaultText = literalExpression "punktfunk.packages.\${system}.punktfunk-seats";
        description = "The punktfunk-seats package (the root daemon, its units and its tmpfiles rules).";
      };
    };
  };

  config = mkMerge [
    # --- shared: whenever either half is enabled -----------------------------------------------
    (mkIf (cfg.host.enable || cfg.client.enable) {
      assertions = [
        {
          # `settings` renders to a world-readable store path, and every value in it is inherited
          # by the games and hooks the host launches.
          assertion = !(lib.any (k: lib.hasInfix "TOKEN" k || lib.hasInfix "PASSWORD" k) (
            lib.attrNames cfg.host.settings
          ));
          message = ''
            services.punktfunk.host.settings must not carry a token or a password: it becomes a
            world-readable file in the Nix store. Use services.punktfunk.host.environmentFile, or
            let the host generate its own credentials in ~/.config/punktfunk/.
          '';
        }
        {
          assertion = system == "x86_64-linux";
          message = "services.punktfunk is x86_64-linux only (desktop NVENC host; no aarch64 build).";
        }
      ];
      # The GPU driver libs the binaries dlopen at runtime (libcuda / libnvidia-encode / libEGL /
      # the Vulkan ICD) live under /run/opengl-driver/lib — provided by hardware.graphics.
      hardware.graphics.enable = mkDefault true;

      # A WARNING, not `xdg.portal.enable = mkDefault true`: enabling the portal service without an
      # `extraPortals` backend is its own broken state, and only the operator knows which backend
      # their compositor needs. The desktop-manager modules (plasma6, gnome) already wire theirs, so
      # this fires exactly where it should — a headless/appliance or sway/Hyprland box assembled by
      # hand. It matters because the host reaches the desktop through portals on several backends:
      # Mutter's virtual output is ashpd ScreenCast/RemoteDesktop, and the libei input path's own
      # error message is "is xdg-desktop-portal-kde/gnome running and XDG_CURRENT_DESKTOP set?".
      warnings = optional (cfg.host.enable && !config.xdg.portal.enable) ''
        services.punktfunk.host is enabled but xdg.portal.enable is false. The host drives the
        compositor through xdg-desktop-portal on several backends (Mutter's ScreenCast/RemoteDesktop
        and the libei input path), so capture or input will fail there with a portal error. Set
        xdg.portal.enable = true and add the backend for your compositor, e.g.
        xdg.portal.extraPortals = [ pkgs.xdg-desktop-portal-kde ]   # or -gnome / -hyprland / -wlr
        (the KDE and GNOME desktop-manager modules already do this for you). The KWin backend's own
        virtual output uses the privileged zkde_screencast protocol and needs no portal.
      '';
      # 32 MB UDP socket buffers — without this the kernel clamps the host's SO_SNDBUF / client's
      # SO_RCVBUF and high-bitrate frames overflow (measured: 4 MB cap = 31.6 % loss at 2 Gbps).
      boot.kernel.sysctl = {
        "net.core.wmem_max" = mkDefault 33554432;
        "net.core.rmem_max" = mkDefault 33554432;
      };
    })

    # --- host ----------------------------------------------------------------------------------
    (mkIf cfg.host.enable {
      environment.systemPackages = [ cfg.host.package ];
      # 60-punktfunk.rules: /dev/uinput + /dev/uhid group access + the vhci sysfs perms.
      services.udev.packages = [ cfg.host.package ];
      # The vhci attach/detach rule shells out to chgrp/chmod (coreutils) — put them on udev's PATH.
      services.udev.path = [ pkgs.coreutils ];
      # uinput/uhid: the virtual X360 + DualSense nodes. vhci-hcd: the usbip transport that makes
      # the virtual Steam Deck a real USB device (Steam Input only adopts USB pads).
      boot.kernelModules = [
        "uinput"
        "uhid"
        "vhci-hcd"
      ];
      # A connected Steam Frame wireless adapter stays out of power save, which drops the headset
      # link. The dispatcher gives its scripts no PATH, so the hook gets the tools it names.
      networking.networkmanager.dispatcherScripts = mkIf config.networking.networkmanager.enable [
        {
          source = pkgs.writeShellScript "90-punktfunk-frame-adapter" ''
            export PATH=${
              lib.makeBinPath [
                pkgs.coreutils
                pkgs.gawk
                pkgs.iw
                pkgs.networkmanager
                pkgs.util-linux
              ]
            }
            exec ${pkgs.runtimeShell} ${cfg.host.package}/lib/NetworkManager/dispatcher.d/90-punktfunk-frame-adapter "$@"
          '';
        }
      ];

      # `input` group membership for the virtual-gamepad nodes (mirrors the RPM's usermod hint).
      #
      # `punktfunk` is the SECOND group 60-punktfunk.rules needs: it owns the usbip vhci
      # attach/detach nodes, and is deliberately not `input` because writing `attach` materialises
      # an arbitrary emulated USB device — a root-only kernel primitive that must not ride on the
      # group every gamepad guide tells you to join. Declaring the
      # group is not optional: the rule shells out to `chgrp punktfunk`, which fails outright if
      # nothing ever created it, leaving the nodes root-only and the virtual Steam Deck pad unable
      # to attach. Membership follows `host.users`, which is already the explicit "these users run
      # the host" list this option's description scopes to the usbip/vhci pad.
      users.groups.input = { };
      users.groups.punktfunk = { };
      users.users = genAttrs cfg.host.users (_: {
        extraGroups = [
          "input"
          "punktfunk"
        ];
      });

      networking.firewall = mkIf cfg.host.openFirewall {
        allowedTCPPorts = nativeTCP ++ optionals cfg.host.gamestream gamestreamTCP;
        allowedUDPPorts = nativeUDP ++ optionals cfg.host.gamestream gamestreamUDP;
      };

      # NO CAP_SYS_NICE wrapper for the HOST — deliberately, and note there is deliberately one for
      # the WORKER just below; the difference is the whole point. A `cap_sys_nice=ep` wrapper on
      # the host breaks desktop streaming on every KDE box.
      #
      # KWin advertises its restricted Wayland protocols (zkde_screencast_unstable_v1 for the
      # virtual output, org_kde_kwin_fake_input for input) only to a client it can IDENTIFY, by
      # resolving that client's /proc/<pid>/exe and matching it against an installed .desktop's
      # Exec= (packages.nix substitutes ours to the store path). The kernel refuses that readlink to
      # any reader whose effective set is not a superset of the target's PERMITTED set
      # (cap_ptrace_access_check), and KWin holds no capabilities.
      #
      # A NixOS wrapper does not dodge this. It raises the capability into its AMBIENT set before
      # exec'ing the store binary, precisely so the capability survives — which lands CAP_SYS_NICE
      # in the exec'd process's permitted set and fails the readlink identically. Measured: an
      # ambient-only grant (dumpable=1, CapPrm set) is refused exactly like a file capability. See
      # packaging/arch/punktfunk-host.install for the full matrix.
      #
      # The capability lives on the ENCODE WORKER instead — a different binary, and one nothing
      # ever has to identify.
      #
      # punktfunk-encode-worker is spawned per PyroWave session and per NVIDIA capture (the frame
      # convert), speaks one socketpair to its parent, and never connects to Wayland, D-Bus or
      # the network. Nothing resolves ITS
      # /proc/<pid>/exe, so the ambient grant a NixOS wrapper performs — the very thing that makes
      # a wrapper useless for the host — is exactly right here. (It must also stay a SEPARATE file:
      # a hardlink or a host subcommand would share the inode, hence the capability, and re-create
      # the breakage above on every file-capability channel.)
      #
      # A file capability cannot live on a store path (read-only, and shared by every generation),
      # so `security.wrappers` is the only mechanism NixOS has — which is why the unit below points
      # PUNKTFUNK_ENCODE_WORKER at `config.security.wrapperDir` rather than the store path. The
      # host's own ExecStart stays on the store path and must never move.
      #
      # Best-effort by construction: if the wrapper is absent, not this user's to run, or the
      # operator overrides the env, the host falls back to default GPU priority — one warn, never a
      # dead session. What the capability buys: PyroWave encodes on the GPU shader cores a game
      # saturates, and every driver tested (NVIDIA and RADV) refuses EVERY elevated
      # VK_KHR_global_priority class without CAP_SYS_NICE.
      #
      # Narrow: CAP_SYS_NICE permits raising scheduling priority only — no filesystem, network or
      # user-switching privilege, and the wrapper is capability-based, NOT setuid.
      security.wrappers.punktfunk-encode-worker = {
        source = "${cfg.host.package}/bin/punktfunk-encode-worker";
        capabilities = "cap_sys_nice=ep";
        owner = "root";
        # The store binary runs with AT_SECURE 0 and raises CPU and GPU queue priority: only the
        # host's users get it. `punktfunk` holds `host.users`; on a seats box `punktfunk-games`
        # holds them and every seat user, and each seat's unit carries it for its own session.
        # Readable: the host pins the wrapper's inode by fd.
        group = if cfg.seats.enable then "punktfunk-games" else "punktfunk";
        permissions = "u+rx,g+rx";
      };

      # gamescope takes a high-priority GPU queue with the same capability, and drops it before it
      # starts a child. Same group as the worker, for the same reason.
      security.wrappers.punktfunk-gamescope = mkIf cfg.host.gamescopeHdr {
        source = "${cfg.host.gamescopePackage}/bin/punktfunk-gamescope";
        capabilities = "cap_sys_nice=eip";
        owner = "root";
        group = config.security.wrappers.punktfunk-encode-worker.group;
        permissions = "u+rx,g+rx";
      };

      # CPU-side thread priority for the host's data-plane threads (capture/encode/send and the
      # audio loop) rides RealtimeKit: the host asks rtkit to renice the thread when a direct
      # setpriority() is refused — the same unprivileged broker PipeWire clients use, so nothing
      # ever enters the host's permitted set and the KWin identification above stays intact.
      # NixOS is the one distro family where rtkit is not a given, hence the default here;
      # mkDefault so an operator who runs without rtkit can turn it off (the host then keeps its
      # best-effort no-op, a pacing cost only).
      security.rtkit.enable = mkDefault true;

      # The unit is the package's own (scripts/punktfunk-host.service); this is its NixOS drop-in.
      systemd.packages = [ cfg.host.package ];
      systemd.user.services.punktfunk-host = {
        # Keep root (and every other system user) from starting a second host that steals the
        # fixed ports from the desktop user's — see `userScope`.
        unitConfig.ConditionUser = userScope;
        # `graphical-session.target` is IN ADDITION to `default.target`, never instead of it: the
        # host still comes up at login before the graphical session is ready — it listens without
        # touching the compositor and only opens one per client connect, so an early start costs
        # nothing. `partOf` is the half that matters, taking the host down with the session so the
        # next one gets a fresh compositor connection (see `desktopSession`).
        after = optional cfg.host.desktopSession "graphical-session.target";
        partOf = optional cfg.host.desktopSession "graphical-session.target";
        wantedBy =
          optional cfg.host.autoStart "default.target"
          ++ optional cfg.host.desktopSession "graphical-session.target";
        # Nested gamescope does `exec steam -gamepadui …`. bash/coreutils/pipewire alone cannot
        # see programs.steam on /run/current-system/sw, so the child exits and PipeWire dies.
        path = [
          config.system.path
          pkgs.bash
          pkgs.coreutils
          pkgs.pipewire
        ]
        # The HDR-capable gamescope, if enabled. On PATH rather than pinned through
        # PUNKTFUNK_GAMESCOPE_BIN so an operator's own override of that env still wins.
        ++ optional cfg.host.gamescopeHdr gamescopeLauncher
        # The plugin runner, if enabled. Package ops (`plugins add`, and the console's store jobs,
        # which run INSIDE this service) exec `punktfunk-scripting`; its resolution order is
        # PUNKTFUNK_SCRIPTING -> beside the host binary -> PATH -> the /usr and ~/.local layouts.
        # On NixOS only the PATH rung can ever match: the runner is a derivation of its OWN, so it
        # is never beside the host binary and nothing lands in /usr. `environment.systemPackages`
        # covers an operator's interactive shell but NOT this unit, whose PATH is exactly this
        # list — without it the console reports a running, enabled runner as "not installed".
        ++ optional cfg.scripting.enable cfg.scripting.package
        # Host diagnostics look for the sandbox's programs on THIS unit's PATH, not the runner's.
        ++ optionals cfg.scripting.enable [
          pkgs.bubblewrap
          pkgs.passt
          pkgs.util-linux
        ];
        # Point the host at the WRAPPED encode worker (see `security.wrappers` above). The host's
        # own resolution order is PUNKTFUNK_ENCODE_WORKER -> alongside /proc/self/exe -> PATH, and
        # on NixOS the sibling of the store binary is the UNCAPPED store copy — it would run, and
        # be refused every priority class, silently. This env is the whole reason the override
        # exists. `config.security.wrapperDir` rather than a hard-coded /run/wrappers/bin so an
        # operator who has moved it is still correct.
        #
        # An `EnvironmentFile=` value beats `Environment=`, so `settings`/`environmentFile` can
        # still override this (`off` forces the in-process encoder).
        environment.PUNKTFUNK_ENCODE_WORKER = "${config.security.wrapperDir}/punktfunk-encode-worker";
        # Where our Vulkan WSI layer's manifest lives. The host defaults to the FHS path every
        # distro package uses, which no NixOS box has — here the layer travels inside the gamescope
        # derivation, so point at it. Without this a game nested under the compositor gets no HDR10
        # swapchain at all: that layer is the only route to one, and the host falls back to
        # disabling the system layer, which is HDR-less by construction.
        # An operator's `settings` still wins, as above.
        environment.PUNKTFUNK_GAMESCOPE_WSI_LAYER_DIR = mkIf cfg.host.gamescopeHdr
          "${cfg.host.gamescopePackage}/lib/punktfunk/vulkan/implicit_layer.d";
        serviceConfig = {
          # The store path DIRECTLY — not a capability wrapper. /proc/<pid>/exe then resolves to the
          # very path packages.nix substituted into io.unom.punktfunk.host.desktop's Exec=, which is
          # what lets KWin identify the host (see the note above the firewall block). The empty
          # entry clears the packaged ExecStart.
          ExecStart = mkIf cfg.host.gamestream [
            ""
            "${cfg.host.package}/bin/punktfunk-host serve --gamestream"
          ];
          # `settings` and `environmentFile` stand in for host.env, which NixOS does not read. The
          # empty entry clears the packaged list; the seat env stays last, so the owner row wins.
          EnvironmentFile = [
            ""
          ]
          ++ (optional (cfg.host.settings != { }) "${hostSettingsFile}")
          ++ (optional (cfg.host.environmentFile != null) "-${toString cfg.host.environmentFile}")
          ++ [ "-/run/punktfunk/seats/%u.env" ];
        };
        # No PUNKTFUNK_GAMESCOPE_HDR here: the host defaults it on, and the capability probe on
        # the resolved binary keeps a build-less box SDR. `gamescopeHdr` only controls whether
        # the patched binary is on PATH; `settings`/`environmentFile` can still set =0 to force SDR.
      };

      # A switch reloads user managers but never restarts a user service. A changed package
      # reloads this unit instead, which restarts the running host, console and runner.
      systemd.services.punktfunk-restart-user-units = {
        description = "Restart the punktfunk user services after a package change";
        wantedBy = [ "multi-user.target" ];
        reloadTriggers =
          [ cfg.host.package ]
          ++ optional cfg.web.enable cfg.web.package
          ++ optional cfg.scripting.enable cfg.scripting.package;
        serviceConfig = {
          Type = "oneshot";
          RemainAfterExit = true;
          ExecStart = "${pkgs.coreutils}/bin/true";
          ExecReload = "${pkgs.runtimeShell} ${../linux/restart-user-units.sh}";
        };
      };
    })

    # --- client --------------------------------------------------------------------------------
    (mkIf cfg.client.enable {
      environment.systemPackages = [ cfg.client.package ];
      # 70-punktfunk-client.rules: the seated user's DualSense hidraw and Switch 2 USB nodes (SDL).
      # The rule is uaccess-tagged, so the active-seat user gets it with no group membership.
      services.udev.packages = [ cfg.client.package ];

      networking.firewall = mkIf cfg.client.openFirewall {
        allowedUDPPorts = [ 5353 ];
      };
    })

    # --- web console ---------------------------------------------------------------------------
    # The declarative equivalent of the punktfunk-web .deb / RPM subpackage: its two systemd --user
    # units (the console + its pre-start), auto-wired to the host's per-user mgmt token + identity
    # cert, plus the firewall opener.
    (mkIf cfg.web.enable {
      environment.systemPackages = [ cfg.web.package ];

      networking.firewall = mkIf cfg.web.openFirewall {
        # 47992 = the console itself. 47993 = the SEPARATE ORIGIN its plugin UIs are served from
        # (console port + 1): same host and certificate, different port, so the browser's same-origin
        # policy keeps a plugin from acting as the logged-in operator. Leaving it closed does not
        # degrade gracefully — every plugin interface is simply an empty panel from any other device.
        # Keep in step with packaging/linux/punktfunk-web.xml and punktfunk.ufw.
        allowedTCPPorts = [
          47992
          47993
        ];
      };

      # The units are the package's own (scripts/punktfunk-web{,-init}.service); these are their
      # NixOS drop-ins. Same scoping as the host: root's instance would take 47992 from the real one.
      systemd.packages = [ cfg.web.package ];
      systemd.user.services.punktfunk-web-init.unitConfig.ConditionUser = userScope;
      systemd.user.services.punktfunk-web = {
        unitConfig.ConditionUser = userScope;
        # Wherever the module starts the host, it starts the console. Wanted only: it holds no
        # compositor connection, so it is not `partOf` the session as the host is.
        wantedBy =
          optional cfg.web.autoStart "default.target"
          ++ optional cfg.host.desktopSession "graphical-session.target";
        # Where both listeners bind (`web.bind`).
        environment.PUNKTFUNK_UI_BIND = cfg.web.bind;
        # The packaged list starts with host.env, where web-init.sh writes a PUNKTFUNK_UI_BIND that
        # would beat `web.bind`. The empty entry clears the list; the rest is the packaged order.
        serviceConfig.EnvironmentFile = [
          ""
          "%h/.config/punktfunk/mgmt-token"
          "-%h/.config/punktfunk/web-password"
          "-%h/.config/punktfunk/mgmt-endpoint"
        ];
      };
    })

    # --- plugin/script runner ------------------------------------------------------------------
    # The deb/rpm punktfunk-scripting subpackage: the runner and its `systemd --user` unit, with the
    # unit's own sandbox. Started unless `scripting.autoStart` is off.
    (mkIf cfg.scripting.enable {
      environment.systemPackages = [
        cfg.scripting.package
        pkgs.bubblewrap
        pkgs.passt
      ];

      # The unit is the package's own (scripts/punktfunk-scripting.service); this is its drop-in.
      systemd.packages = [ cfg.scripting.package ];
      systemd.user.services.punktfunk-scripting = {
        # Same scoping as the host: a root-side runner would talk to the wrong session's mgmt API.
        # With seats on, a made seat's account runs this unit too. That is a system user no list
        # names, so its group lets it in; `|` on both lines means either is enough.
        unitConfig =
          if cfg.seats.enable then
            {
              ConditionUser = if cfg.host.users == [ ] then "|!@system" else userScope;
              ConditionGroup = "|punktfunk-games";
            }
          else
            { ConditionUser = userScope; };
        wantedBy = optional cfg.scripting.autoStart "default.target";
        # Each plugin runs inside its own `bwrap` sandbox, built by the runner. A network plugin's
        # namespace comes from `unshare` and is connected by pasta.
        path = [
          pkgs.bubblewrap
          pkgs.passt
          pkgs.util-linux
        ];
      };
      # A seat on a person's own account: its host starts this as that person.
      systemd.user.services."punktfunk-scripting-seat@".path = [
        pkgs.bubblewrap
        pkgs.passt
        pkgs.util-linux
      ];
    })

    # --- seat supervisor -----------------------------------------------------------------------
    # The units and tmpfiles rules are the same files the other packages ship; the package
    # rewrites their /usr/libexec paths to the store. NixOS layers the PATH and the install target
    # on top as drop-ins, because a unit from `systemd.packages` has neither. The door's units are
    # in the same package.
    (mkIf cfg.seats.enable {
      assertions = [
        {
          # Every seat runs the host, and `users.groups.punktfunk` is declared with it.
          assertion = cfg.host.enable;
          message = "services.punktfunk.seats needs services.punktfunk.host.enable: each seat runs the host.";
        }
        {
          # The supervisor creates a seat's user with useradd, which rewrites /etc/passwd.
          assertion = config.users.mutableUsers;
          message = "services.punktfunk.seats needs users.mutableUsers = true: the supervisor creates seat users with useradd.";
        }
      ];

      systemd.packages = [ cfg.seats.package ];
      systemd.tmpfiles.packages = [ cfg.seats.package ];
      # The udev rule for seat pads; its helper resolves the seat user with getent.
      services.udev.packages = [ cfg.seats.package ];
      services.udev.path = [ pkgs.getent ];
      # Each seat's /dev/uinput is a CUSE device the supervisor makes through /dev/cuse.
      boot.kernelModules = [ "cuse" ];

      systemd.services.punktfunk-seats = {
        wantedBy = [ "multi-user.target" ];
        path = seatPath;
      };
      # packaging/linux/punktfunk-seats-user.conf: a lingering owner's units wait for the contract.
      systemd.services."user@".after = [ "punktfunk-seats.service" ];

      # The login helper's PAM service: the box's own `login` stack. The wallet lines name
      # modules by bare name, which NixOS doesn't resolve, so they are skipped here; a `login`
      # with the wallet enabled brings it.
      security.pam.services.punktfunk-seat.text = builtins.readFile ../linux/punktfunk-seat.pam;

      systemd.services."punktfunk-seat@" = {
        path = seatPath;
        # seat-session starts this host; the packaged default is /usr/bin/punktfunk-host.
        environment.PUNKTFUNK_HOST_BIN = "${cfg.host.package}/bin/punktfunk-host";
        # The owner's settings and `environmentFile`, for the owner's row only (see
        # ownerSettingsFile). An `environmentFile` the owner can't read is skipped there.
        environment.PUNKTFUNK_OWNER_ENV = concatStringsSep " " (
          [ "${ownerSettingsFile}" ] ++ optional (cfg.host.environmentFile != null) (toString cfg.host.environmentFile)
        );
        # Every seat's host encodes: the capped worker and the WSI layer, as the user unit has them.
        environment.PUNKTFUNK_ENCODE_WORKER = "${config.security.wrapperDir}/punktfunk-encode-worker";
        # The wrapper runs for `punktfunk-games` alone, and a seat on a person's own account is in
        # no group of ours: the unit gives each seat's session that group, and no account changes.
        serviceConfig.SupplementaryGroups = [ "punktfunk-games" ];
        environment.PUNKTFUNK_GAMESCOPE_WSI_LAYER_DIR = mkIf cfg.host.gamescopeHdr
          "${cfg.host.gamescopePackage}/lib/punktfunk/vulkan/implicit_layer.d";
        # A switch must not end a seat's session. Seats survive an update on every other package.
        restartIfChanged = false;
      };

      # A person's seat inside the login they have open at the desk: the seat's host, in their own
      # user manager. The leading empty ExecStart clears the packaged /usr path.
      systemd.user.services."punktfunk-seat-desk@" = {
        path = seatPath;
        environment.PUNKTFUNK_ENCODE_WORKER = "${config.security.wrapperDir}/punktfunk-encode-worker";
        environment.PUNKTFUNK_GAMESCOPE_WSI_LAYER_DIR = mkIf cfg.host.gamescopeHdr
          "${cfg.host.gamescopePackage}/lib/punktfunk/vulkan/implicit_layer.d";
        serviceConfig.ExecStart = [
          ""
          "${cfg.host.package}/bin/punktfunk-host serve"
        ];
        restartIfChanged = false;
      };

      # The door ("Reachable without logging in"). Its host and console units name /usr/bin; the
      # leading empty ExecStart clears the packaged one. The door's ExecStartPre and both helper
      # templates already name the store path.
      systemd.services.punktfunk-door.serviceConfig.ExecStart = [
        ""
        "${cfg.host.package}/bin/punktfunk-host serve --door"
      ];
      systemd.services.punktfunk-web-door.serviceConfig.ExecStart = [
        ""
        "${cfg.web.package}/bin/punktfunk-web-server"
      ];
      # The door's console binds where `web.bind` says, as the user's does. The packaged list
      # holds the door's host.env copy, which would beat it: the empty entry clears the list.
      # The console reads the door's own files itself (the unit's PUNKTFUNK_ENV_FILES).
      systemd.services.punktfunk-web-door.environment.PUNKTFUNK_UI_BIND = cfg.web.bind;
      systemd.services.punktfunk-web-door.serviceConfig.EnvironmentFile = [ "" ];
      # NixOS ignores a packaged unit's [Install] and can't write its unit directory, so the
      # helper's `systemctl enable` has no effect. The units are wanted here, and their own
      # condition keeps them off without the owner record.
      systemd.services.punktfunk-door.wantedBy = [ "multi-user.target" ];
      systemd.services.punktfunk-web-door.wantedBy = [ "multi-user.target" ];
      # The door's ports: the two `host.settings` keys that move them, and no other host knob.
      # The host.env lines its ExecStartPre copies win over these.
      systemd.services.punktfunk-door.path = seatPath;
      systemd.services.punktfunk-door.environment = lib.mapAttrs (_: renderVal) (
        lib.filterAttrs (
          name: _:
          builtins.elem name [
            "PUNKTFUNK_MGMT_BIND"
            "PUNKTFUNK_NATIVE_PORT"
          ]
        ) cfg.host.settings
      );
      systemd.services."punktfunk-door-on@".path = seatPath;
      systemd.services."punktfunk-door-off@".path = seatPath;

      # Members of this group may start the helper templates; the helper refuses anyone else. The
      # polkit rule is the package's own file, which other distros read from /usr/share. Turning
      # seats on is the opt-in the other distros ask for with `usermod`, so `host.users` join it.
      users.groups.punktfunk-update = { };
      # Every seat user and the owner (the supervisor adds seat users at each start); it also
      # gates the encode-worker wrapper, and lets the plugin runner start for them.
      users.groups.punktfunk-games = { };
      users.users = genAttrs cfg.host.users (_: {
        extraGroups = [
          "punktfunk-update"
          "punktfunk-games"
        ];
      });
      # The door user's own group, in place of `punktfunk`, which owns the usbip attach nodes.
      users.groups.punktfunk-door = { };
      security.polkit.enable = mkDefault true;
      environment.etc."polkit-1/rules.d/49-punktfunk-door.rules".source =
        "${cfg.seats.package}/share/polkit-1/rules.d/49-punktfunk-door.rules";

      # The seats a door redirects a client to, then their browser planes. The xml and ufw
      # openers carry the same range.
      networking.firewall.allowedUDPPortRanges = mkIf cfg.host.openFirewall [
        {
          from = 9779;
          to = 9794;
        }
      ];
    })
  ];
}
