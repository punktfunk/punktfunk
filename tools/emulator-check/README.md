# emulator-check

Launches each title of a list through a real host with the [`probe`](../../clients/probe/README.md)
client, then scores what reached the stream with ffmpeg:

- **Picture** passes when at least 120 frames (`PF_MOVING`) have contrast and differ from the
  frame before. The host's splash, a black screen, a frozen window and a static desktop all fail.
- **Sound** passes when at least 10 seconds (`PF_LOUD`) of decoded audio are above −50 dB RMS.
  One chime of the OS fails.

The probe declares an Xbox 360 pad that presses A and B in turn, one a second, and sweeps its
sticks, so a title gets past a screen that waits for a button. A Nintendo binding by position puts
its A on the pad's B. Before and after each title the script ends it
through the management API (`PF_MGMT`, the host's address on port 47990 by default): the host
would otherwise hand the next launch the copy still running. Quitting and relaunching are not
scored. It runs wherever the probe runs; the host can be another machine.

## Pair once

The probe keeps its identity in `PUNKTFUNK_CONFIG_DIR`. Arm a PIN on the host with its
management token, then pair:

```sh
curl -sk -X POST -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
  --data '{"ttl_secs":600}' https://HOST:47990/api/v1/native/pair/arm   # prints the pin
export PUNKTFUNK_CONFIG_DIR=$HOME/emulator-check-id
echo PIN | punktfunk-probe --connect HOST:9777 --pair - --name emulator-check
```

The last command prints the host's fingerprint: that is `PF_PIN`.

## Run

A list names one title per row: a label, the title's id from the host's `GET /api/v1/library`,
and how many seconds to stream (120 when left out). Pick titles whose title screen moves and
plays music.

```text
# label        library id                 seconds
cemu-wiiu      rom-manager:wiiu/1234      150
dolphin-gc     rom-manager:gc/88
```

```sh
PF_PROBE=punktfunk-probe PF_HOST=HOST:9777 PF_PIN=<fingerprint> sh check.sh titles.txt out/
```

`out/results.tsv` holds one row per title; each title also leaves its stream (`.hevc`), its
decoded audio (`.f32`) and the probe's log. On a host that seats profiles, `PF_AS=<profile>`
plays as that profile and follows the host's redirect.
