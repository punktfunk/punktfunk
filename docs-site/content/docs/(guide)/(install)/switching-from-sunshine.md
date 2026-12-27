---
title: Switching from Sunshine, Apollo or Vibeshine
description: Try Punktfunk while Sunshine stays installed, see what each Sunshine feature is called here, and move over for good.
---

Try Punktfunk while Sunshine or one of its forks (Apollo, Vibeshine, …) stays installed, then move
over for good.

## Can I keep Sunshine installed while I try it?

**Yes.** Both programs want to use the same port, **TCP 47990**, so Punktfunk has to take another one.
The guided installer and the Windows installer do that for you when they find another host that is
running or starts on its own. Then there is nothing to do.

If you installed another way, or added Sunshine later, move the port yourself. Put this line in
`~/.config/punktfunk/host.env`, or `%ProgramData%\punktfunk\host.env` on Windows:

```sh
PUNKTFUNK_MGMT_BIND=0.0.0.0:47991
```

Then restart the host: `systemctl --user restart punktfunk-host` on Linux,
`punktfunk-host service restart` on Windows, or **Restart Punktfunk Host** in the menu bar on a
Mac.

While both are installed:

- **Leave GameStream off in Punktfunk.** That is the setting for Moonlight. It uses the same ports as
  Sunshine, so only one of them can serve Moonlight. Try Punktfunk with
  [its own app](/docs/install-client) in the meantime.
- **On Linux, open the new port in the firewall.** `punktfunk-native` opens 47990 only:
  [Ports & firewall](/docs/ports). On Windows, `punktfunk-host service install` opens the port that is
  in `host.env`.
- **A host you added by its IP address** still uses the old port. Add it again from the host list in
  the app. Every other device finds the new port by itself.
- **On Windows, Punktfunk turns your other displays off while it streams**, and that includes Apollo's
  virtual display. To keep them on, set **Displays** → **Your monitors while streaming** to **Stay on**
  ([Your monitors while streaming](/docs/virtual-displays#topology)).

To see what is installed and which program has the port:

```sh
punktfunk-host detect-conflicts   # exits 1 only when another host runs or starts on its own
ss -lptn 'sport = :47990'         # Linux
netstat -ano | findstr :47990     # Windows
lsof -nP -iTCP:47990 -sTCP:LISTEN # macOS
```

Running both is fine for a trial. If something acts up, stop the other host first.

## What maps to what

| In Sunshine / Apollo | In Punktfunk |
|---|---|
| Web UI on 47990 | [Web console](/docs/web-console) on 47992 |
| PIN pairing | PIN pairing, or **Approve** in the console with no PIN ([Pairing](/docs/pairing)) |
| Moonlight clients | Work once you turn on [GameStream](/docs/moonlight); the [native apps](/docs/install-client) get every feature |
| A virtual display driver (SudoVDA, …) | Built in. Each device gets a display at its own resolution and refresh rate ([Monitors and virtual displays](/docs/virtual-displays)) |
| `apps.json` | The [game library](/docs/game-library), filled by launcher [plugins](/docs/plugins) and custom titles from the console |
| Per-app prep/undo commands | [Per-app prep/undo](/docs/automation#per-app-prepundo), plus events and hooks |
| `sunshine.conf` | `host.env` ([Configuration](/docs/configuration)) and the console |
| HDR through the virtual display | [HDR](/docs/hdr): Windows, macOS, and Linux on gamescope, or on Hyprland with the capture plugin |
| Clipboard, Wake-on-LAN | [Shared clipboard](/docs/clipboard), [Wake a sleeping host](/docs/wake-on-lan) |

## Migrating for good

1. **Install** Punktfunk ([Install the host](/docs/install)), and move the port if you have to. Install
   the [Punktfunk app](/docs/install-client) on a device, pair it and stream for a while.
2. **Bring your library over:** install the [plugin](/docs/plugins) for each launcher you had in
   `apps.json`, and add anything custom on the console's **Library** page.
3. **Remove the other host:** `systemctl --user disable --now sunshine` on Linux, or
   `sc stop SunshineService` and its uninstaller on Windows. On Windows, also remove its virtual
   display driver.
4. **Turn on GameStream** if you still use Moonlight clients ([Moonlight](/docs/moonlight)). They
   pair again, this time with Punktfunk.
5. **Move the port back** if you like: delete the `PUNKTFUNK_MGMT_BIND` line and restart the host.

Something not behaving?
[Troubleshooting → Another streaming host is installed](/docs/troubleshooting-connect#another-streaming-host-sunshine-apollo--is-installed).
