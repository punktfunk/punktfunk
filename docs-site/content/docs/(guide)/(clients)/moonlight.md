---
title: Connect with Moonlight
description: Stream from a Punktfunk host with any Moonlight app. Turn on GameStream, pair with a PIN and play.
---

[Moonlight](https://moonlight-stream.org/) is a free streaming app that runs on many devices. Use it
on a device that has no [Punktfunk app](/docs/install-client). Where there is a Punktfunk app, use that
instead: it has lower latency and more features.

## 1. Turn on GameStream

GameStream is the protocol Moonlight uses. It is off by default. In the
[web console](/docs/web-console), open **Host**, turn on **GameStream**, then click **Restart
Punktfunk**.

You can also turn it on in one of these ways:

| Where | How |
|---|---|
| Windows installer | Turn on **Moonlight support** |
| Guided installer (Linux, SteamOS) | Add `--gamestream` |
| NixOS | `services.punktfunk.host.gamestream = true;` (also opens the firewall) |
| `serve` by hand | `punktfunk-host serve --gamestream` |
| `host.env` | `PUNKTFUNK_GAMESTREAM=1`, then restart the host |

After an installer turned GameStream on, you can turn it off in the web console. NixOS,
`serve --gamestream` and the `host.env` line lock the setting in the console. To turn GameStream off
again, remove the option, the flag or the line.

**Use GameStream only on a network you trust.** Pairing isn't encrypted, and older Moonlight apps
encrypt your input with a weaker method
([Security](/docs/security#gamestream--moonlight-compatibility-is-the-weak-crypto-path)).

## 2. Add the host in Moonlight

Open Moonlight. The host usually appears by itself. If it doesn't, add it in Moonlight by its IP
address.

### Moonlight doesn't find the host

- **The ports are closed.** Open the GameStream ports listed on [Ports](/docs/ports). On Linux, the
  packages bring a firewall rule that you turn on:

  ```sh
  sudo ufw allow punktfunk-gamestream                               # ufw
  sudo firewall-cmd --permanent --add-service=punktfunk-gamestream  # firewalld
  sudo firewall-cmd --reload
  ```

  The Windows installer opens them on networks that Windows calls Private or Domain. For a Public
  network, turn on **Public-network firewall rules** in the installer.
- **Sunshine, Apollo or another host like them runs on the same computer.** They use the same ports.
  Run `punktfunk-host detect-conflicts` to list them, then
  [stop them](/docs/troubleshooting-connect#another-streaming-host-sunshine-apollo--is-installed).

## 3. Pair

1. In the web console, open **Devices**.
2. In Moonlight, select the host. It shows a 4-digit PIN.
3. The console lists **A Moonlight client is waiting for its PIN**. Click **Enter PIN**, type the
   PIN, name the device, enter your console password and click **Submit PIN**.

The device appears under **Paired devices**. You only do this once.

## 4. Stream

Moonlight lists **Desktop** and the games in the host's [library](/docs/game-library). Pick one to
start. The stream has the resolution and frame rate that you set in Moonlight's settings.

- **To go back to a stream you left**, choose **Resume** in Moonlight.
- **To end a stream from the host**, click **End stream** in the web console.
- **To show your own list instead**, put an `apps.json` file in the host's config folder:
  `~/.config/punktfunk`, or `%ProgramData%\punktfunk` on Windows. It replaces the whole list,
  **Desktop** too.

## Tips

- **Codec:** HEVC is a good choice. AV1 works if your device can decode it. Some versions of Moonlight
  can also use [PyroWave](/docs/pyrowave#from-a-moonlight-client) on a wired network.
- **HDR:** Moonlight only offers HDR when the host can
  [capture and encode it](/docs/hdr#the-chain). Pick HEVC or AV1. H.264 has no HDR.
- **Bitrate:** Moonlight's number covers the picture and the error correction together. Start with a
  medium value and raise it.
- **Statistics:** Moonlight's own overlay and Punktfunk's [stats overlay](/docs/stats) measure
  different things, so their numbers differ.

## Host settings for Moonlight

You find these under **Host** in the web console, after you click **Show advanced**. They apply after a
restart of Punktfunk.

| Setting | Default | What it does |
|---|---|---|
| **GameStream encryption** | **Offer** | **Offer** lets each Moonlight app decide. **Video only** offers it for the picture alone, and **Off** doesn't offer it. **Require** refuses an app that can't encrypt |
| **Moonlight adaptive bitrate** | On | Lowers the bitrate and adds error correction when Moonlight reports lost packets |

**Access level** and **Player** in the console don't work on a Moonlight stream. **Mute** works, but
Moonlight doesn't show that it's muted.
