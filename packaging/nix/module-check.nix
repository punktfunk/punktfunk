# Does the NixOS module actually evaluate, and does it still render the drop-ins we decided on?
# The units under them are the packages' own (scripts/*.service, packaging/linux/*.service);
# vm-test.nix runs them.
#
# WHY THIS FILE EXISTS. `nix flake check` does NOT evaluate `nixosModules`. Nix 2.24+ only forces
# the value, and Determinate Nix 3.23 (CI's) only checks it is a function or an attribute set.
# MEASURED: a flake whose `nixosModules.default` sets a nonexistent OPTION, references a
# nonexistent `pkgs` attribute AND calls a nonexistent `lib` function passes clean, printing the
# thoroughly reassuring
#
#     checking NixOS module 'nixosModules.default'... all checks passed!
#
# So every option name, type, `pkgs.*` reference and systemd directive in nixos-module.nix would
# be unverified by CI while reading as covered.
#
# HOW IT CLOSES THAT. Exposed as a flake `checks` output, so `nix flake check --no-build` — the leg
# CI already runs — must INSTANTIATE it, and instantiating forces the `assert` below. Every
# assertion is therefore pure Nix, evaluated at instantiation: a shell script inside the derivation
# would only run under a full `nix flake check`, which builds the hour-long Rust packages and is
# exactly what CI cannot afford. Keep it that way — if you add a check, add it to `results`, not to
# a `runCommand` body.
#
# STUB PACKAGES, on purpose. The real derivations would drag punktfunk-host, punktfunk-client and
# (via `gamescopeHdr`) a from-source gamescope into this check's closure, making the cheap leg
# expensive and coupling a module regression to a Rust build. What is under test here is the MODULE.
# ⚠ The stubs must be fake DERIVATIONS, not store-path strings: `types.package` accepts anything
# `isDerivation` as-is, but runs a store-path string through `builtins.storePath`, which demands the
# path actually exist and fails eval with "no substituter can build it".
{
  lib,
  runCommand,
  # The nixpkgs SOURCE. Interpolated rather than `nixpkgs + "/..."` because this is called with the
  # flake INPUT, which is an attribute set (coerced through its `outPath`) and not a path — the
  # difference only shows up as "expected a set but found a string" from whichever side is wrong.
  nixpkgs,
  system,
  module,
}:
let
  fakeDrv = name: {
    type = "derivation";
    inherit name;
    outPath = "/pf-stub/${name}";
    outputs = [ "out" ];
  };

  stubPackages =
    prefix:
    lib.genAttrs [
      "punktfunk-host"
      "punktfunk-client"
      "punktfunk-web"
      "punktfunk-scripting"
      "punktfunk-seats"
      "punktfunk-gamescope"
    ] (name: fakeDrv "${prefix}${name}");

  # A pinned nixpkgs reduced to the library versions the module compares.
  libsAt = v: {
    glibc.version = "${v}-1";
    stdenv.cc.cc.version = v;
    libdrm.version = v;
    wayland.version = v;
    libxcb.version = v;
    expat.version = v;
    zlib.version = v;
    zstd.version = v;
  };

  # `system-` marks the packages built from the system's nixpkgs.
  stubSelf = pinned: {
    packages.${system} = stubPackages "";
    lib.packagesWith = _: stubPackages "system-";
    lib.pinnedPkgs.${system} = pinned;
  };

  # A machine just complete enough for eval-config, plus the scenario under test. The pinned
  # libraries are older than the system's, so the defaults are the system build.
  evalWith = evalPinned (libsAt "0");
  evalPinned =
    pinned: scenario:
    (import "${nixpkgs}/nixos/lib/eval-config.nix" {
      inherit system;
      modules = [
        (module (stubSelf pinned))
        {
          boot.loader.grub.enable = false;
          fileSystems."/" = {
            device = "/dev/sda1";
            fsType = "ext4";
          };
          system.stateVersion = "24.11";
          nixpkgs.hostPlatform = system;
          # `host.users` adds group membership to an existing user; declare one so NixOS's own
          # "isNormalUser or isSystemUser" assertion is not what this check trips over.
          users.users.alice.isNormalUser = true;
        }
        scenario
      ];
    }).config;

  # Every scenario whose units are read keeps `gamescopeHdr = false`: its default would pull a
  # real (stub, here) gamescope onto the host unit's PATH, and nothing below is about that.
  # `scripting` is left at its default (on with the host) precisely BECAUSE the runner belongs
  # on that PATH — see the "not just in systemPackages" check.
  desktop = evalWith {
    services.punktfunk.host = {
      enable = true;
      users = [ "alice" ];
      # Explicit: gamestream defaults to false (opt-in on every route) — this fixture
      # is the one that proves opting IN still reaches the argv and the firewall.
      gamestream = true;
      gamescopeHdr = false;
      desktopSession = true;
    };
  };

  appliance = evalWith {
    services.punktfunk.host = {
      enable = true;
      autoStart = true;
      openFirewall = true;
      gamescopeHdr = false;
    };
  };

  nativeOnly = evalWith {
    services.punktfunk.host = {
      enable = true;
      openFirewall = true;
      gamestream = false;
      gamescopeHdr = false;
    };
  };

  # A host that has opted out of the runner — the negative half of the PATH check.
  noScripting = evalWith {
    services.punktfunk.host = {
      enable = true;
      gamescopeHdr = false;
    };
    services.punktfunk.scripting.enable = false;
  };

  # A desktop host that opted out of the console.
  desktopNoWeb = evalWith {
    services.punktfunk.host = {
      enable = true;
      gamescopeHdr = false;
      desktopSession = true;
    };
    services.punktfunk.web.enable = false;
  };

  clientOnly = evalWith { services.punktfunk.client.enable = true; };

  hostAndClient = {
    services.punktfunk.host.enable = true;
    services.punktfunk.client.enable = true;
  };
  # Pinned libraries newer than the system's: the driver loads into the cached host and client,
  # but gamescope's layer would not load into the system's games.
  pinnedNewer = evalPinned (libsAt "999") hostAndClient;
  # The system runs the pinned nixpkgs: everything comes from the cache.
  pinnedSame = evalPinned (import "${nixpkgs}" { inherit system; }) hostAndClient;

  # The Steam Frame adapter hook rides on NetworkManager, which `desktop` leaves off.
  networkManager = evalWith {
    services.punktfunk.host = {
      enable = true;
      gamescopeHdr = false;
    };
    networking.networkmanager.enable = true;
  };

  # The seat supervisor, on a host. The other two are the refusals: no host to run in each seat,
  # and users the supervisor could not create with useradd.
  seats = evalWith {
    services.punktfunk.host = {
      enable = true;
      users = [ "alice" ];
      openFirewall = true;
      gamescopeHdr = false;
      settings.RUST_LOG = "info";
      settings.PUNKTFUNK_MGMT_BIND = "0.0.0.0:47991";
    };
    services.punktfunk.web.bind = "127.0.0.1";
    services.punktfunk.seats.enable = true;
  };
  seatsWithoutHost = evalWith { services.punktfunk.seats.enable = true; };
  seatsImmutableUsers = evalWith {
    services.punktfunk.host.enable = true;
    services.punktfunk.seats.enable = true;
    users.mutableUsers = false;
  };
  # Seats with no user named, so the units refuse system users, and a made seat is one.
  seatsUnnamed = evalWith {
    services.punktfunk.host.enable = true;
    services.punktfunk.host.gamescopeHdr = false;
    services.punktfunk.seats.enable = true;
  };

  unit = cfg: name: cfg.systemd.user.units."${name}.service".text;
  has =
    cfg: name: infix:
    lib.hasInfix infix (unit cfg name);
  # The same for a system unit, which a `systemd.services` entry renders under `systemd.units`.
  hasSys =
    cfg: name: infix:
    lib.hasInfix infix cfg.systemd.units."${name}".text;
  # A module's own failed assertions, as messages.
  failedAssertions = cfg: map (a: a.message) (lib.filter (a: !a.assertion) cfg.assertions);
  # A shipped unit's EnvironmentFile entries without host.env, which NixOS never reads. A drop-in
  # that clears the list must restate these, in this order.
  shippedEnvFiles =
    unitFile:
    lib.filter (f: !(lib.hasSuffix "/host.env" f)) (
      map (lib.removePrefix "EnvironmentFile=") (
        lib.filter (lib.hasPrefix "EnvironmentFile=") (lib.splitString "\n" (builtins.readFile unitFile))
      )
    );

  results = [
    # --- the module evaluates at all, in every shape an operator can ask for -------------------
    {
      name = "desktop scenario has no failing assertions";
      ok = failedAssertions desktop == [ ];
    }
    {
      name = "appliance scenario has no failing assertions";
      ok = failedAssertions appliance == [ ];
    }
    {
      name = "client-only scenario has no failing assertions";
      ok = failedAssertions clientOnly == [ ];
    }
    {
      # `drvPath` instantiates the wrapper, so every package it names must exist.
      name = "the Steam Frame adapter hook reaches NetworkManager, and only with it";
      ok =
        let
          hooks = networkManager.networking.networkmanager.dispatcherScripts;
        in
        failedAssertions networkManager == [ ]
        && lib.length hooks == 1
        && lib.hasInfix "90-punktfunk-frame-adapter" (lib.head hooks).source.drvPath
        && desktop.networking.networkmanager.dispatcherScripts == [ ];
    }

    # --- user scoping: the second-copy-steals-the-ports trap -----------------------------------
    # `systemd.user.*` installs into EVERY user's manager, root's included (user@0.service exists
    # as soon as anyone logs in as root), and `autoStart` puts these in default.target. Root's host
    # then wins the fixed ports and the desktop user's restarts forever on
    # `bind RTSP 48010: Address already in use` — every other listener in its log having bound
    # fine, so it reads like an unrelated program.
    {
      # `|` = TRIGGERING condition, which systemd ORs. Plain repeated ConditionUser= lines are
      # ANDed and would match nobody — the whole reason the prefix is there.
      name = "host.users scopes every user unit to those users, OR-ed";
      ok =
        let
          scoped = name: has desktop name "ConditionUser=|alice";
        in
        scoped "punktfunk-host"
        && scoped "punktfunk-web"
        && scoped "punktfunk-web-init"
        && scoped "punktfunk-scripting";
    }
    {
      # With no host.users to name, still keep SYSTEM users (root) out, while leaving the module
      # header's manual `systemctl --user enable --now punktfunk-host` working for a normal login.
      name = "with no host.users, the units still refuse system users (root)";
      ok =
        has appliance "punktfunk-host" "ConditionUser=!@system"
        && !(has appliance "punktfunk-host" "ConditionUser=|");
    }
    {
      # A made seat's plugins run in its account's own `punktfunk-scripting`. Both conditions need
      # the `|`: a plain one is ANDed and refuses the seat.
      name = "with seats on, the runner starts for seat accounts, and the host still does not";
      ok =
        has seats "punktfunk-scripting" "ConditionUser=|alice"
        && has seatsUnnamed "punktfunk-scripting" "ConditionUser=|!@system"
        && lib.all (
          cfg:
          has cfg "punktfunk-scripting" "ConditionGroup=|punktfunk-games"
          && !(has cfg "punktfunk-host" "ConditionGroup=")
        ) [ seats seatsUnnamed ]
        && !(has desktop "punktfunk-scripting" "ConditionGroup=");
    }

    # --- the KWin identification trap (packaging/arch/punktfunk-host.install) -------------------
    # The host MUST exec the plain store path. A capability wrapper here would put CAP_SYS_NICE in
    # the process's permitted set, and the kernel then refuses KWin the /proc/<pid>/exe readlink it
    # identifies the client by. The packaged ExecStart is that path; GameStream replaces it here.
    {
      # The empty line clears the packaged ExecStart: two on a simple service fail the unit.
      name = "gamestream=true runs the store binary with --gamestream, never a wrapper";
      ok =
        has desktop "punktfunk-host"
          "ExecStart=\nExecStart=/pf-stub/system-punktfunk-host/bin/punktfunk-host serve --gamestream\n"
        && !(has desktop "punktfunk-host" "ExecStart=/run/wrappers");
    }
    # ...while the ENCODE WORKER, which nothing ever has to identify, is pointed at the wrapper.
    {
      name = "host points PUNKTFUNK_ENCODE_WORKER at the capability wrapper";
      ok =
        has desktop "punktfunk-host"
          "PUNKTFUNK_ENCODE_WORKER=/run/wrappers/bin/punktfunk-encode-worker";
    }
    {
      name = "the encode-worker wrapper carries exactly cap_sys_nice=ep";
      ok = desktop.security.wrappers.punktfunk-encode-worker.capabilities == "cap_sys_nice=ep";
    }
    {
      name = "only the host's users run the encode-worker wrapper";
      ok =
        let
          w = desktop.security.wrappers.punktfunk-encode-worker;
        in
        w.permissions == "u+rx,g+rx"
        && w.group == "punktfunk"
        && seats.security.wrappers.punktfunk-encode-worker.group == "punktfunk-games"
        && lib.elem "punktfunk-games" seats.users.users.alice.extraGroups;
    }
    {
      name = "gamescope has a wrapper for the host's users, and only with gamescopeHdr";
      ok =
        let
          w = pinnedSame.security.wrappers.punktfunk-gamescope;
        in
        w.capabilities == "cap_sys_nice=eip"
        && w.permissions == "u+rx,g+rx"
        && w.group == "punktfunk"
        && !(desktop.security.wrappers ? punktfunk-gamescope);
    }
    {
      # A seat on a person's own account joins no group of ours; its unit carries the wrapper's.
      name = "every seat's unit carries the encode-worker wrapper's group";
      ok = hasSys seats "punktfunk-seat@.service" "SupplementaryGroups=punktfunk-games";
    }

    # --- the desktop-login route (scripts/punktfunk-host-desktop-session.conf) -----------------
    # Asserted on the evaluated LISTS, not the rendered text: systemd renders `After=` as one
    # space-separated line, so `hasInfix "After=graphical-session.target"` silently depends on
    # ordering.
    {
      name = "desktopSession binds the host to graphical-session.target";
      ok =
        let
          u = desktop.systemd.user.services.punktfunk-host;
        in
        lib.elem "graphical-session.target" u.after
        && lib.elem "graphical-session.target" u.partOf
        # IN ADDITION to default.target, never instead of it.
        && lib.elem "graphical-session.target" u.wantedBy;
    }
    {
      name = "desktopSession is NOT applied to the appliance route (it would stay stopped there)";
      ok =
        let
          u = appliance.systemd.user.services.punktfunk-host;
        in
        !(lib.elem "graphical-session.target" u.partOf) && lib.elem "default.target" u.wantedBy;
    }
    {
      # `desktop` has no autoStart: the host starts at the desktop login by itself, so the console
      # must too. Wanted only, never `partOf`: it holds no compositor connection.
      name = "desktopSession starts the console with the host, and does not bind it to the session";
      ok =
        let
          u = desktop.systemd.user.services.punktfunk-web;
        in
        lib.elem "graphical-session.target" u.wantedBy
        && !(lib.elem "default.target" u.wantedBy)
        && !(lib.elem "graphical-session.target" u.partOf);
    }
    {
      name = "without desktopSession or autoStart the console is wanted by no target";
      ok = nativeOnly.systemd.user.services.punktfunk-web.wantedBy == [ ];
    }
    {
      name = "web.enable = false leaves a desktopSession host without a console unit";
      ok =
        !(desktopNoWeb.systemd.user.services ? punktfunk-web)
        && lib.elem "graphical-session.target" desktopNoWeb.systemd.user.services.punktfunk-host.wantedBy;
    }

    # --- GameStream opt-out reaches both the argv and the firewall -----------------------------
    {
      name = "gamestream=false drops --gamestream and its firewall ports";
      ok =
        !(has nativeOnly "punktfunk-host" "--gamestream")
        && !(lib.elem 47984 nativeOnly.networking.firewall.allowedTCPPorts)
        && lib.elem 47990 nativeOnly.networking.firewall.allowedTCPPorts;
    }
    {
      # The DEFAULT is the secure native-only host — gamestream unset must behave like
      # gamestream=false (opt-in on every package route; the appliance fixture leaves it unset).
      name = "gamestream default (unset) is native-only";
      ok =
        !(has appliance "punktfunk-host" "--gamestream")
        && !(lib.elem 47984 appliance.networking.firewall.allowedTCPPorts);
    }
    {
      name = "openFirewall opens the console AND its plugin origin";
      ok =
        lib.elem 47992 appliance.networking.firewall.allowedTCPPorts
        && lib.elem 47993 appliance.networking.firewall.allowedTCPPorts;
    }

    # --- the console ---------------------------------------------------------------------------
    {
      # web-init.sh writes a PUNKTFUNK_UI_BIND into host.env; read, it would beat `web.bind`. The
      # rest is the shipped list as it stands, mandatory token included.
      name = "the console binds where web.bind says, never host.env";
      ok =
        let
          files = appliance.systemd.user.services.punktfunk-web.serviceConfig.EnvironmentFile;
        in
        lib.head files == ""
        && lib.tail files == shippedEnvFiles ../../scripts/punktfunk-web.service
        && has appliance "punktfunk-web" "PUNKTFUNK_UI_BIND=0.0.0.0";
    }

    # --- the packaged units and the runner's drop-in --------------------------------------------
    {
      # The module's units are drop-ins: without the packages there is no unit to extend.
      name = "the host, console and runner units come from their packages";
      ok =
        let
          p = appliance.services.punktfunk;
        in
        lib.all (pkg: lib.elem pkg appliance.systemd.packages) [
          p.host.package
          p.web.package
          p.scripting.package
        ];
    }
    {
      # Without bwrap on its PATH the runner starts no plugin at all, and the library is empty.
      name = "the plugin runner can build a sandbox";
      ok = builtins.any (p: lib.hasInfix "bubblewrap" (toString p)) (
        appliance.systemd.user.services.punktfunk-scripting.path or [ ]
      );
    }
    {
      # A network plugin's namespace comes from `unshare`, and pasta connects it. Without either
      # on PATH that plugin does not start; a seat's runner runs network plugins too.
      name = "the plugin runner can connect a network plugin";
      ok =
        lib.all
          (
            unit:
            lib.all (pkg: builtins.any (p: lib.hasInfix pkg (toString p)) (unit.path or [ ])) [
              "passt"
              "util-linux"
            ]
          )
          [
            appliance.systemd.user.services.punktfunk-scripting
            appliance.systemd.user.services."punktfunk-scripting-seat@"
          ];
    }
    {
      # The library scanners are plugins, so a runner that is off means an EMPTY LIBRARY and
      # no obvious reason why — which is why deb+rpm `systemctl --global enable` it.
      name = "the plugin runner is started by default, like every other channel";
      ok = has appliance "punktfunk-scripting" "WantedBy=default.target";
    }
    {
      # The runner has to be on the HOST unit's PATH, not merely in systemPackages. Package ops
      # (`plugins add`, and the console's store jobs, which run inside the host process) locate
      # `punktfunk-scripting` as an executable, and on NixOS PATH is the only rung that can ever
      # match — the runner is its own derivation, so it is never beside the host binary and never
      # under /usr. systemPackages covers an operator's shell and NOT this unit, so without the
      # PATH entry the console reports a running, enabled runner as "not installed".
      name = "the plugin runner is on the host unit's PATH, not just in systemPackages";
      ok =
        has appliance "punktfunk-host" "/pf-stub/punktfunk-scripting/bin"
        && has desktop "punktfunk-host" "/pf-stub/punktfunk-scripting/bin";
    }
    {
      name = "the host unit PATH includes the system profile so nested steam resolves";
      ok = has desktop "punktfunk-host" "system-path/bin";
    }
    {
      # The runner is on that PATH only when it is installed, so `scripting.enable = false` does
      # not put a package the machine never built onto a unit's PATH.
      name = "a host without the runner does not carry it on PATH";
      ok = !(has noScripting "punktfunk-host" "/pf-stub/punktfunk-scripting/bin");
    }

    # --- a switch that changes a package restarts the running user services --------------------
    {
      name = "a host package change reloads the unit that restarts the user services";
      ok =
        let
          u = desktop.systemd.services.punktfunk-restart-user-units;
        in
        lib.elem desktop.services.punktfunk.host.package u.reloadTriggers
        && lib.hasInfix "restart-user-units" u.serviceConfig.ExecReload;
    }

    # --- the seat supervisor -------------------------------------------------------------------
    {
      name = "the seat scenario has no failing assertions";
      ok = failedAssertions seats == [ ];
    }
    {
      # Both units and the tmpfiles rules come from the package; the module only adds what a
      # packaged unit lacks.
      name = "seats installs the package's units and tmpfiles rules";
      ok =
        lib.elem seats.services.punktfunk.seats.package seats.systemd.packages
        && lib.elem seats.services.punktfunk.seats.package seats.systemd.tmpfiles.packages;
    }
    {
      # `enable` is the operator's decision here, so the daemon starts at boot. The packaged
      # distros ship it disabled and let the console turn it on.
      name = "seats starts the supervisor at boot";
      ok = hasSys seats "punktfunk-seats.service" "WantedBy=multi-user.target";
    }
    {
      # A unit from `systemd.packages` has no PATH of its own, and useradd, setfacl and
      # loginctl are all looked up on it.
      name = "seats gives both units a PATH with the account tools";
      ok =
        let
          onPath = name: hasSys seats name "-shadow-" && hasSys seats name "-acl-";
        in
        onPath "punktfunk-seats.service" && onPath "punktfunk-seat@.service";
    }
    {
      # seat-session defaults to /usr/bin/punktfunk-host, which NixOS has not got.
      name = "seats points seat-session at the system's host build";
      ok =
        hasSys seats "punktfunk-seat@.service"
          "PUNKTFUNK_HOST_BIN=/pf-stub/system-punktfunk-host/bin/punktfunk-host";
    }
    {
      # The packaged unit names /usr/bin/punktfunk-host too.
      name = "seats points a desk login's host at the system's host build";
      ok = has seats "punktfunk-seat-desk@" "ExecStart=/pf-stub/system-punktfunk-host/bin/punktfunk-host serve";
    }
    {
      # The console turns the door on through the helper templates, which only this group starts.
      name = "seats put the host's users in punktfunk-update, and only with seats on";
      ok =
        lib.elem "punktfunk-update" seats.users.users.alice.extraGroups
        && !lib.elem "punktfunk-update" desktop.users.users.alice.extraGroups;
    }
    {
      name = "a switch leaves running seats up";
      ok = hasSys seats "punktfunk-seat@.service" "X-RestartIfChanged=false";
    }
    {
      # The owner's row runs its host from seat-session, so it takes the module's settings and
      # the gamestream flag from a file only the owner's branch reads, and every seat encodes
      # through the capped worker.
      name = "seats hand the owner's row the module's settings and every seat the capped worker";
      ok =
        let
          env = seats.systemd.services."punktfunk-seat@".environment;
        in
        lib.hasSuffix "-punktfunk-owner.env" env.PUNKTFUNK_OWNER_ENV
        && lib.hasSuffix "/punktfunk-encode-worker" env.PUNKTFUNK_ENCODE_WORKER;
    }
    {
      name = "seats refuses a box with no host";
      ok = lib.any (lib.hasInfix "seats needs services.punktfunk.host.enable") (
        failedAssertions seatsWithoutHost
      );
    }
    {
      name = "seats refuses immutable users";
      ok = lib.any (lib.hasInfix "seats needs users.mutableUsers = true") (
        failedAssertions seatsImmutableUsers
      );
    }
    {
      name = "a host without seats defines neither seat unit";
      ok =
        !(desktop.systemd.services ? punktfunk-seats) && !(desktop.systemd.services ? "punktfunk-seat@");
    }

    # --- the door: the box's host as a system service ------------------------------------------
    {
      # The packaged unit names /usr/bin/punktfunk-host. The empty line first clears it: a second
      # ExecStart on a simple service is an error.
      name = "the door runs the system's host build";
      ok =
        hasSys seats "punktfunk-door.service"
          "ExecStart=\nExecStart=/pf-stub/system-punktfunk-host/bin/punktfunk-host serve --door";
    }
    {
      name = "the door's console runs the module's web package";
      ok =
        hasSys seats "punktfunk-web-door.service"
          "ExecStart=\nExecStart=/pf-stub/punktfunk-web/bin/punktfunk-web-server";
    }
    {
      # The door verb behind the helpers and the door's ExecStartPre calls useradd and runuser
      # by name.
      name = "the door's helpers have a PATH with the account tools";
      ok =
        let
          onPath =
            name:
            hasSys seats name "-shadow-"
            && hasSys seats name "-util-linux-"
            && hasSys seats name "-gawk-";
        in
        onPath "punktfunk-door-on@.service"
        && onPath "punktfunk-door-off@.service"
        && onPath "punktfunk-door.service";
    }
    {
      name = "the door takes the port keys from settings and no other knob";
      ok =
        let
          env = seats.systemd.services.punktfunk-door.environment;
        in
        env.PUNKTFUNK_MGMT_BIND or null == "0.0.0.0:47991" && !(env ? RUST_LOG);
    }
    {
      # The helper's `systemctl enable` has nowhere to write on NixOS, so the units are wired
      # here. They start at boot only while the owner record exists and no off holds them: a
      # failed off can't disable them.
      name = "the door's units start at boot with the owner record and no hold";
      ok =
        let
          wired =
            name: unit:
            let
              text = builtins.readFile unit;
            in
            seats.systemd.services.${name}.wantedBy == [ "multi-user.target" ]
            && lib.hasInfix "\nConditionPathExists=/var/lib/punktfunk-seats/owner\n" text
            && lib.hasInfix "\nConditionPathExists=!/var/lib/punktfunk-seats/door-hold\n" text;
        in
        wired "punktfunk-door" ../linux/punktfunk-door.service
        && wired "punktfunk-web-door" ../linux/punktfunk-web-door.service;
    }
    {
      # A console limited to this machine stays so when the door takes over. host.env, which
      # carries the bind on other distros, is not read: the option is the source.
      name = "the door's console binds where web.bind says, never host.env";
      ok =
        let
          files = seats.systemd.services.punktfunk-web-door.serviceConfig.EnvironmentFile;
        in
        hasSys seats "punktfunk-web-door.service" "PUNKTFUNK_UI_BIND=127.0.0.1"
        && lib.head files == ""
        && lib.tail files == shippedEnvFiles ../linux/punktfunk-web-door.service;
    }
    {
      # polkit reads /etc/polkit-1/rules.d; the rule is the package's file, not a copy.
      name = "the door's polkit rule is the package's file";
      ok =
        seats.security.polkit.enable
        && seats.environment.etc."polkit-1/rules.d/49-punktfunk-door.rules".source
          == "/pf-stub/punktfunk-seats/share/polkit-1/rules.d/49-punktfunk-door.rules";
    }
    {
      # The rule and the helper both name this group.
      name = "the door's group exists";
      ok = seats.users.groups ? punktfunk-update;
    }
    {
      # The door's user has a group of its own. `punktfunk` owns the usbip attach nodes and
      # passes pf-dm-helper, which the door has no use for.
      name = "the door's units run in a group the module declares";
      ok =
        seats.users.groups ? punktfunk-door
        && lib.all (f: lib.hasInfix "\nGroup=punktfunk-door\n" (builtins.readFile f)) [
          ../linux/punktfunk-door.service
          ../linux/punktfunk-web-door.service
        ];
    }
    {
      name = "seats open the seat ports with the host's";
      ok = lib.elem {
        from = 9779;
        to = 9794;
      } seats.networking.firewall.allowedUDPPortRanges;
    }
    {
      # The packaged list starts with host.env, which NixOS does not read. The owner row's env
      # comes after `settings`, so its ports and the box's identity win.
      name = "the host reads settings, never host.env, and the seat env last";
      ok =
        let
          files = seats.systemd.user.services.punktfunk-host.serviceConfig.EnvironmentFile;
          shipped = shippedEnvFiles ../../scripts/punktfunk-host.service;
        in
        lib.head files == ""
        && lib.length files == 3
        && lib.hasInfix "punktfunk-host.env" (lib.elemAt files 1)
        && shipped == [ "-/run/punktfunk/seats/%u.env" ]
        && lib.last files == lib.last shipped;
    }
    {
      name = "a host without seats keeps its ports and units as they were";
      ok =
        appliance.networking.firewall.allowedUDPPortRanges == [ ]
        && !(desktop.systemd.services ? punktfunk-door)
        && !(desktop.users.groups ? punktfunk-update)
        && !(desktop.users.groups ? punktfunk-door);
    }

    # --- the client half must not drag the host's system wiring in -----------------------------
    {
      name = "a client-only machine defines no host/web/scripting units";
      ok =
        !(clientOnly.systemd.user.services ? punktfunk-host)
        && !(clientOnly.systemd.user.services ? punktfunk-web)
        && !(clientOnly.systemd.user.services ? punktfunk-scripting)
        && !(clientOnly.systemd.services ? punktfunk-restart-user-units);
    }

    # --- GPU-loading packages: cached where the system's driver loads into them ----------------
    {
      name = "with older pinned libraries, host, client and gamescope default to the system build";
      ok =
        let
          p = desktop.services.punktfunk;
        in
        p.host.package.name == "system-punktfunk-host"
        && p.host.gamescopePackage.name == "system-punktfunk-gamescope"
        && clientOnly.services.punktfunk.client.package.name == "system-punktfunk-client"
        && p.web.package.name == "punktfunk-web"
        && p.scripting.package.name == "punktfunk-scripting"
        && p.seats.package.name == "punktfunk-seats";
    }
    {
      name = "with newer pinned libraries, host and client come from the cache and gamescope does not";
      ok =
        let
          p = pinnedNewer.services.punktfunk;
        in
        p.host.package.name == "punktfunk-host"
        && p.client.package.name == "punktfunk-client"
        && p.host.gamescopePackage.name == "system-punktfunk-gamescope";
    }
    {
      name = "with the pinned nixpkgs, host, client and gamescope come from the cache";
      ok =
        let
          p = pinnedSame.services.punktfunk;
        in
        p.host.package.name == "punktfunk-host"
        && p.client.package.name == "punktfunk-client"
        && p.host.gamescopePackage.name == "punktfunk-gamescope";
    }
  ];

  failures = map (r: r.name) (lib.filter (r: !r.ok) results);
in
# The `assert` is what makes `--no-build` sufficient: instantiating this derivation forces it.
assert
  failures == [ ]
  || throw ''
    The punktfunk NixOS module no longer renders what packaging/nix/module-check.nix requires.
    Failing checks (${toString (lib.length failures)} of ${toString (lib.length results)}):
      - ${lib.concatStringsSep "\n    - " failures}
  '';
runCommand "punktfunk-nixos-module-check"
  {
    # Recorded in the output so a green run says what it actually covered.
    passed = toString (lib.length results);
  }
  ''
    echo "punktfunk NixOS module: $passed checks passed at eval time" > "$out"
  ''
