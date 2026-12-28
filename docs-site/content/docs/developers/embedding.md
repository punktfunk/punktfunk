---
title: Embed the core (C ABI)
description: Build a client for a platform without a Punktfunk app by linking the punktfunk-ffi C ABI — build, lifecycle, a minimal example and each plane.
---

Want Punktfunk on a device it has no app for? Link `punktfunk-ffi`, a library with a plain C
interface, into your own client. It speaks the whole protocol for you: the handshake, pairing,
encryption, the repair of lost packets, and the clock both ends share. What is left for you is the
part only your platform can do: decode the video, show it, play the audio and read the input.

```mermaid What the core does and what you write
graph LR
  HOST[Host] -->|encrypted packets| CORE[punktfunk-ffi] -->|frames, audio, feedback| APP[Your client]
```

Input goes the other way: you hand it to the core, and the core sends it to the host. "The core" is
`punktfunk-core`, the Rust crate behind the C interface.

The contract is
[`include/punktfunk_core.h`](https://git.unom.io/unom/punktfunk/src/branch/main/include/punktfunk_core.h):
every function in it is documented there, and this page is the map to it. If your client is written in
Rust, skip the C layer and depend on `punktfunk-core` with `features = ["quic"]`, as the Android
client does. What the core does on the wire is on
[How a session works](/docs/developers/sessions).

## Build and link

```sh
cargo build -p punktfunk-ffi --features quic --release
```

One build writes both library kinds to `target/release/`: `libpunktfunk_ffi.a` (static),
`libpunktfunk_ffi.so` / `.dylib` / `punktfunk_ffi.dll` (dynamic). `cargo run -p gen-headers`
regenerates the header from
[`punktfunk-ffi`](https://git.unom.io/unom/punktfunk/src/branch/main/crates/client/punktfunk-ffi/src/lib.rs)
with cbindgen; the header is checked in, and CI fails when it is stale.

Compile your code with `-DPUNKTFUNK_FEATURE_QUIC`. The whole client API (`punktfunk_connect*`,
`punktfunk_connection_*`, `punktfunk_pair*`, `punktfunk_probe`, `punktfunk_generate_identity*`) sits
behind that define. Without it the header declares only the version check, logging,
`punktfunk_wake_on_lan`, the decode helpers and the in-process loopback pair the tests use
(`punktfunk_test_loopback_pair`).

```sh
cc -std=c11 -DPUNKTFUNK_FEATURE_QUIC -I include -c myclient.c
cc myclient.o -L target/release -lpunktfunk_ffi -Wl,-rpath,"$PWD/target/release" -o myclient  # dynamic
NATIVE=$(cargo rustc -p punktfunk-ffi --features quic --release --lib --crate-type staticlib \
  -- --print native-static-libs 2>&1 | sed -n 's/.*native-static-libs: //p' | tail -1)
cc myclient.o target/release/libpunktfunk_ffi.a $NATIVE -o myclient     # static
```

To cross-compile, `rustup target add <triple>`, set `CC_<triple>` and
`CARGO_TARGET_<TRIPLE>_LINKER` to your SDK's compiler, and add `--target <triple>`. The QUIC build
compiles aws-lc (TLS) and libopus from C, so the target needs a working C compiler. Apple builds go
through `scripts/build-xcframework.sh`, which packs the C ABI into `PunktfunkCore.xcframework` with
`PUNKTFUNK_FEATURE_QUIC` already defined. Toolchain setup:
[Build from source](/docs/developers/build-from-source).

## Lifecycle

```mermaid A client's life, from first start to teardown
graph LR
  ID[Identity] --> ADM[Pair or approval] --> CON[Connect] --> RUN[Pull planes] --> END[Close]
```

1. **Check the version.** Before any other call:

   ```c
   if (punktfunk_abi_version() != PUNKTFUNK_ABI_VERSION) abort(); /* library ≠ header */
   ```

2. **Logs (optional).** `punktfunk_set_log_callback(3, cb, user)` hands the core's log lines to your
   function; `3` means info and up. It runs on the core's threads.
3. **Identity, once per install.** `punktfunk_generate_identity_mldsa87` writes the ML-DSA-87
   certificate and key that this device proves itself with, as PEM (16384-byte buffers).
   `punktfunk_generate_identity` writes a second, P-256 pair (4096-byte buffers): a host that paired
   this device before 1.0 still lists it by that certificate's fingerprint. Store both pairs securely
   and pass them to every pair and connect. A host of 1.0 or newer refuses a connect with the P-256
   pair alone (`REJECTED_WIRE_VERSION`). Hosts require pairing unless started with `--open`, so an
   anonymous connect gets refused.
4. **Getting let in.** The host has to accept your device once. Pick a way
   ([Pairing](/docs/pairing) shows them from the user's side):
   - Connect with the identity, and someone clicks **Approve** in the host's web console. The connect
     waits up to `timeout_ms`, or, with `on_pending` set, until the host decides: at most
     3 minutes plus `timeout_ms`.
   - Call `punktfunk_request_access_pq`, which waits for the same click but starts no stream.
   - Call `punktfunk_pair_pq` with the PIN the host shows. `CRYPTO` means a wrong PIN.

   `punktfunk_pair` and `punktfunk_request_access`, which knew the P-256 pair alone, are gone since
   ABI 114. Move to the `_pq` calls: they take both pairs in a `PunktfunkPairIdentity`.

   Store the host fingerprint you get back and pass it as `pin_sha256` on every later connect.
   Store the host's ML-DSA-87 pin as well, from `punktfunk_pair_pq` or
   `punktfunk_connection_pq_pin`, and pass it as `pq_pin_sha256` and `pq_pin_confirmed`.
5. **Connect** with [`punktfunk_connect_opts`](#connect), read what the host settled on, and start one
   thread for each plane you use. A plane is one kind of data in a session, such as video or rumble.
   On NULL, `status_out` says why.
6. **Tear down.** Stop your pull threads, call `punktfunk_connection_disconnect_quit` only when the
   user chose to stop (the host then drops the display instead of holding it for a reconnect), then
   `punktfunk_connection_close`, which joins the core's threads and frees the handle.

Discovery isn't part of the C ABI. Browse mDNS for `_punktfunk._udp` with the platform's API, or
let the user type an address. `punktfunk_probe` checks a known address; compare its
`observed_sha256_out` with the stored fingerprint, since any machine on that address answers.
`punktfunk_wake_on_lan` wakes a host from the MACs in its mDNS `mac` TXT record.

## Minimal example

This client connects, takes 600 access units, and quits. An access unit (AU) is the encoded data of
one picture.

```c
#include <stdio.h>
#include "punktfunk_core.h"

int main(int argc, char **argv) {
    if (argc < 2 || punktfunk_abi_version() != PUNKTFUNK_ABI_VERSION) return 1;
    static char cert[4096], key[4096]; /* generate both once, then load from storage */
    static char pq_cert[16384], pq_key[16384];
    if (punktfunk_generate_identity(cert, sizeof cert, key, sizeof key)) return 1;
    if (punktfunk_generate_identity_mldsa87(pq_cert, sizeof pq_cert, pq_key, sizeof pq_key)) return 1;

    PunktfunkConnectOpts o = {0};
    o.struct_size = sizeof o;
    o.host = argv[1]; o.port = 9777;
    o.width = 1920; o.height = 1080; o.refresh_hz = 60;
    o.video_codecs = PUNKTFUNK_CODEC_HEVC | PUNKTFUNK_CODEC_H264;
    o.client_cert_pem = cert; o.client_key_pem = key; o.device_name = "My Client";
    o.pq_cert_pem = pq_cert; o.pq_key_pem = pq_key;
    o.timeout_ms = 180000; /* long enough to click Approve in the console */

    uint8_t host_fp[32]; int32_t status = 0;
    PunktfunkConnection *c = punktfunk_connect_opts(&o, host_fp, &status);
    if (!c) { fprintf(stderr, "connect: status %d\n", status); return 1; }

    uint8_t codec = 0; punktfunk_connection_codec(c, &codec);
    PunktfunkFrame f;
    for (int n = 0; n < 600;) {
        PunktfunkStatus rc = punktfunk_connection_next_au(c, &f, 20);
        if (rc == PUNKTFUNK_STATUS_CLOSED) break;
        if (rc != PUNKTFUNK_STATUS_OK) continue;
        bool admit = true, hold = false;
        punktfunk_connection_recovery_on_frame(c, f.frame_index, true, 0, &admit, NULL);
        if (!admit) continue; /* behind an AU already taken */
        /* feed f.data / f.len to a decoder for `codec`, then for the picture it returns: */
        punktfunk_connection_recovery_on_decoded(
            c, f.flags, false, PUNKTFUNK_ANCHOR_EVIDENCE_UNAVAILABLE, 0, &hold, NULL);
        /* show the picture unless `hold` */
        n++;
    }
    punktfunk_connection_disconnect_quit(c);
    punktfunk_connection_close(c);
    return 0;
}
```

A real client also reports a refused AU and a stopped decoder, stores the identities, `host_fp` and
the host's ML-DSA-87 pin, and runs audio and feedback on their own threads. The Apple client drives
this same C ABI from Swift; for a complete example, read
[`PunktfunkConnection.swift`](https://git.unom.io/unom/punktfunk/src/branch/main/clients/apple/Sources/PunktfunkKit/Connection/PunktfunkConnection.swift).
`bash crates/client/punktfunk-ffi/tests/c/run.sh` proves the static library links from C on your machine.

## Rules for every call

| Rule | Detail |
|---|---|
| Status | Fallible calls return `PunktfunkStatus`: `PUNKTFUNK_STATUS_OK` is 0, errors are negative. In pull loops, `NO_FRAME` means nothing arrived before the timeout and `CLOSED` means the session ended. A Rust panic never crosses the boundary; it returns `PANIC` (`-99`). |
| Refusals | `-20` to `-39` (`PUNKTFUNK_STATUS_REJECTED_*`) is the host refusing you; show each as its own sentence. `punktfunk_connect_refusal`, read on the connecting thread right after the failed connect, gives the sentence the host sent, if any. `REJECTED_PROFILE_LOCKED` (`-37`) asks for the profile's password: prompt, then connect again with `unlock`. |
| One thread per plane | Video, audio, rumble, HID output, HDR metadata, host timing, cursor, clipboard and controller audio are separate queues. Pull each from at most one thread; different planes may run concurrently. |
| Borrowed buffers | `next_au`, `next_audio`, `next_audio_pcm`, `next_cursor_shape` and `next_clipboard` hand back pointers into core memory that stay valid until your next pull on the same plane. Decode or copy before you pull again. |
| Senders and setters | `send_*`, `set_*` and `request_*` enqueue and return, from any thread. |
| Blocking calls | `punktfunk_connect*`, `punktfunk_pair*`, `punktfunk_request_access*`, `punktfunk_probe`, `punktfunk_wake_on_lan`, `punktfunk_mgmt_request`, `punktfunk_https_request` and `punktfunk_connection_network_check` block on the network: keep them off your UI thread. |
| Struct sizes | Structs that start with `struct_size`, such as `PunktfunkConnectOpts` and `PunktfunkRichInputEx`, start as all zeros, then get `struct_size = sizeof(T)`; the core rejects a size below its minimum. Structs without one (`PunktfunkHidOutput`, `PunktfunkAudioPcm`) rely on the version check to stop an older binary passing a slot that is too small. |

The wire protocol is versioned apart from the ABI, by ALPN, and the core checks it against the
host itself. ABI changes per release:
[`CHANGELOG.md`](https://git.unom.io/unom/punktfunk/src/branch/main/CHANGELOG.md).

## Connect

Fill `PunktfunkConnectOpts`; zero means auto or unspecified for every field. Advertise only codecs
and caps you can decode and present: once you set a bit, the host may pick 10-bit, HDR, 4:4:4 or
AV1. `video_codecs = 0` means HEVC only.

| Field | Meaning |
| --- | --- |
| `host`, `port` | Required. The host's native port ([Ports](/docs/ports)). |
| `width`, `height`, `refresh_hz` | The mode the host creates its virtual display at. |
| `video_codecs`, `preferred_codec` | `PUNKTFUNK_CODEC_*` bits you decode; one bit to prefer. |
| `video_caps` | `PUNKTFUNK_VIDEO_CAP_10BIT` / `_HDR` / `_444`. |
| `audio_channels` | 2, 6 or 8. |
| `audio_rate_hz`, `audio_bits` | Leave 0/0 for Opus. Any non-zero pair asks for lossless PCM. |
| `gamepad`, `compositor` | `PUNKTFUNK_GAMEPAD_*` / `PUNKTFUNK_COMPOSITOR_*`; 0 lets the host pick. |
| `bitrate_kbps` | 0 = Automatic bitrate: the stream starts at the host's default and adapts. Any other value stays fixed. |
| `client_caps` | `PUNKTFUNK_CLIENT_CAP_CURSOR` only if you draw the cursor yourself. |
| `video_fit` | `PUNKTFUNK_VIDEO_FIT_*`: how your view fills when the frame's shape differs. |
| `preset_id`, `preset_name` | The settings preset the user picked. The host shows it and hands it to hooks; the stream doesn't change. |
| `pin_sha256`, `client_cert_pem`, `client_key_pem`, `device_name` | Trust and identity ([Lifecycle](#lifecycle)). |
| `pq_cert_pem`, `pq_key_pem`, `pq_pin_sha256`, `pq_pin_confirmed` | The ML-DSA-87 identity and the host's ML-DSA-87 pin ([Lifecycle](#lifecycle)). |
| `launch_id` | A library id, such as `steam:570`, to start that title. |
| `profile_id` | The profile to play as; null lets the host choose. `punktfunk_connection_profile` reads which it resolved. |
| `unlock` | A `PunktfunkProfileUnlock` for a profile on a person's own account: the password as typed, or a key proof signed over `punktfunk_profile_unlock_message`. It goes only to a pinned host: without `pin_sha256` the connect fails with `INVALID_ARG`. The core copies the secret; wipe yours after the call. |
| `prompts_unlock` | 1 if you ask for the password and connect again after `REJECTED_PROFILE_LOCKED`. A non-null `unlock` implies it. |
| `timeout_ms` | Bounds the whole connect, including a wait for approval unless `on_pending` is set. |
| `on_pending`, `on_pending_ctx` | Called once, on the connecting thread, when the host's operator is deciding about this device: show "waiting for approval". The connect then waits for the host's verdict, not `timeout_ms`. |

The header documents the other fields: more than one screen, a view smaller than the mode, a
refresh rate that isn't whole hertz, and the physical size of the picture. The positional
`punktfunk_connect` to `punktfunk_connect_ex12` stay for existing callers and are frozen; new
options land only in the struct.

After connect, build your decoder and presenter from what the host chose, never from your request:
`punktfunk_connection_codec`, `_color_info` (CICP; transfer 16 or 18 is HDR), `_chroma_format`,
`_mode`, `_audio_channels`, `_audio_sample_rate`, `_audio_bits`, `_gamepad`, `_host_caps`.

## Video

`punktfunk_connection_next_au` delivers complete access units in order, with parameter sets in
band. The first is an IDR, a picture that decodes on its own; after that every frame builds on earlier
ones. When a frame is lost, the core tells you to keep the last good picture on screen. It asks the
host for a repair, and asks again until one decodes. For that it has to know what your decoder sees,
so you report around every decode:

```mermaid The calls around one decode
graph TD
  A[next_au hands you an access unit] --> B[recovery_on_frame]
  B -->|admit| C[Your decoder]
  B -->|not admitted| DROP[Drop the access unit]
  C --> D[recovery_on_decoded]
  D -->|no hold| E[Present the picture]
  D -->|hold| KEEP[Keep the last good picture]
```

Each call below is `punktfunk_connection_recovery_*`, except the last.

| When | Call | What the answer means |
|---|---|---|
| Before you decode each AU, in the order `next_au` returned them | `on_frame`, with `complete = true`, and `decode_order = 0` unless your decoder numbers its decodes | `out_admit` false: drop the AU. It arrived behind one you already took and would rewind the decoder. `out_gap` is the number of frames lost ahead of it, and the `gap` that `punktfunk_au_admission_note` takes. |
| For every picture the decoder returns | `on_decoded`, with its AU's `flags`. Pass `keyframe = false`, `PUNKTFUNK_ANCHOR_EVIDENCE_UNAVAILABLE` and `decode_order = 0` unless your decoder reports them | `out_hold` true: keep the last good picture on screen and discard this one. `out_forgive` true: a decoder that tracks damaged references clears that record. |
| The decoder refused an AU or returned nothing for it | `on_no_output` | Nothing to read. Three in a row count as a loss. |
| A loss the frame index doesn't show: a stuck decoder, an AU you had to drop | `lost` | Nothing to read. The core asks for a keyframe. |
| The decoder stops while the session lives: you rebuild it, or you drain AUs undecoded in the background | `reset` | Without it the core keeps asking for a keyframe that nothing decodes. |
| Your decoder needs an IDR: it lost its state, or it has no parameter sets yet | `punktfunk_connection_request_keyframe` | Once a decoder reports, the core sends one ask per 100 ms at most, so you can call it for every AU you can't decode. |

The core watches for unrecoverable frames itself. `punktfunk_connection_frames_dropped` is only a
counter to show.

`punktfunk_connection_request_mode` switches resolution or refresh mid-session. When the host
accepts, the next AU is an IDR: rebuild the decoder from it.

`punktfunk_connection_set_video_paused` stops the video while nobody sees it, such as with your app in
the background, and starts it again. The first AU afterwards is an IDR, so ask for the video once your
decoder is ready. An older host answers `PUNKTFUNK_STATUS_UNSUPPORTED` and sends on: drain its AUs
undecoded, and ask for a keyframe when you decode again.

### Automatic bitrate and the statistics overlay

Automatic bitrate has to know when your decoder falls behind. If
`punktfunk_connection_wants_decode_latency` says true, call `punktfunk_connection_report_decode_us`
for each AU with the time from `next_au` to the decoded picture. Where your decoder says which frame
a picture belongs to, also call `punktfunk_connection_report_picture_out`.

The core also writes the statistics overlay, so every client shows the same numbers in the same
words. Report each frame with `punktfunk_connection_hud_decoded` and `_hud_displayed`, call
`_hud_drain` about once a second, and draw the lines `_hud_text` returns.

## Audio

Pick one of the two per connection. `punktfunk_connection_next_audio_pcm` decodes in the core to
interleaved f32 (`FL FR FC LFE RL RR SL SR`); open your device at `_audio_sample_rate`.
`punktfunk_connection_next_audio` hands you raw packets, for a client with a multistream Opus decoder.

## Input

Fill a `PunktfunkInputEvent` and call `punktfunk_connection_send_input`. What the fields mean depends
on `kind`, a `PUNKTFUNK_INPUT_KIND_*`:

| Kind | Fields |
| --- | --- |
| `KEY_DOWN`, `KEY_UP` | `code` = Windows virtual-key code of the key's place on a US keyboard. |
| `MOUSE_MOVE` | `x`/`y` = how far the mouse moved. |
| `MOUSE_MOVE_ABS`, `TOUCH_DOWN`/`_MOVE` | `x`/`y` in pixels, `flags = (width << 16) \| height`. An event with zero `flags` is dropped. |
| `MOUSE_BUTTON_DOWN`, `_UP` | `code` = 1 left, 2 middle, 3 right, 4 back, 5 forward. |
| `MOUSE_SCROLL` | `x` = signed distance, 120 per notch of the wheel; `code` 0 vertical, 1 horizontal. |
| `GAMEPAD_BUTTON` | `code` = `PUNKTFUNK_BTN_*`, `x` ≠ 0 pressed, `flags` = controller number, from 0. |
| `GAMEPAD_AXIS` | `code` = `PUNKTFUNK_AXIS_*`, `x` = value, `flags` = controller number. Sticks are i16 with +y up; triggers 0–255. |

Some input has a call of its own: `send_mic` (48 kHz Opus you encode), `send_rich_input2` (touchpads,
motion), `send_pen`, and `send_hid_report` (raw reports for a `PUNKTFUNK_GAMEPAD_STEAMCONTROLLER2`
controller).

Not every host takes everything. Read `punktfunk_connection_host_caps` before you use one of these:

| Input | The host must have |
| --- | --- |
| `send_pen` | `PUNKTFUNK_HOST_CAP_PEN` |
| `TEXT_INPUT` events | `PUNKTFUNK_HOST_CAP_TEXT_INPUT` |
| `GAMEPAD_STATE`, a whole controller in one event | `PUNKTFUNK_HOST_CAP_GAMEPAD_STATE` |

A Linux host can switch between Game Mode and its desktop during a stream, and what it takes changes
with it. To follow, set `PUNKTFUNK_REFORMAT_CAPS` in the connect options' `reformat` and read
`punktfunk_connection_caps_seq` each frame. When it moves, read `_host_caps`, `_host_caps2` and
`_compositor` again. Without the flag they keep the values from the connect.

## Feedback planes

| Pull | What you do with it |
| --- | --- |
| `next_rumble_cmd2` | Set the motors to these levels; the core also tells you when to stop them. `next_rumble`, `_rumble2` and `_rumble_cmd` read the same plane, so use exactly one. |
| `next_hidout` | Replay the light bar, player LEDs, adaptive triggers or raw HID on the real controller. |
| `next_hdr_meta` | Hand ST.2086 and content light level to your HDR display path. |
| `next_host_timing` | Split host and network latency in a statistics view of your own. |
| `next_cursor_shape` / `_state` | Draw the pointer. Only with `PUNKTFUNK_CLIENT_CAP_CURSOR`. |

After `CLOSED`, `punktfunk_connection_end_reason` says whether the session ended normally, and
`_end_reject` / `_end_reject_said` give the host's refusal and its sentence.
