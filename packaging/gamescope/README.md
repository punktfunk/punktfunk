# `punktfunk-gamescope` — gamescope with 10-bit HDR PipeWire capture

Upstream gamescope's built-in PipeWire node is SDR-only: `build_format_params()` offers `BGRx`
and `NV12`, and `paint_pipewire()` hardcodes a Gamma-2.2 composite with the SDR screenshot LUT
set. An HDR game therefore reaches every capture consumer already tone-mapped down — which is
why the punktfunk gamescope backend has always streamed 8-bit, even though games *can* render
HDR on a headless gamescope today (`--hdr-enabled --hdr-debug-force-support`).

The patches here add the missing half, and nothing else. See
`punktfunk-planning/design/gamescope-hdr-virtual-output.md` for the full design.

| Patch | What | Upstream? |
|---|---|---|
| `0001-pipewire-offer-10-bit-BT.2020-PQ-capture-formats-HDR.patch` | Offer SPA `xRGB_210LE`/`xBGR_210LE` with MANDATORY SMPTE ST.2084 + BT.2020 props, map them to `DRM_FORMAT_XRGB2101010`/`XBGR2101010`, and composite them with `g_ScreenshotColorMgmtLutsHDR` + `EOTF_PQ` | **Yes** — offered against [gamescope#2126](https://github.com/ValveSoftware/gamescope/issues/2126) |
| `0002-pipewire-optionally-composite-the-cursor-into-the-ca.patch` | `--pipewire-composite-cursor` (off by default): paint the pointer into the capture stream, using the same `MouseCursor::paint` call the scanout composite uses. Folded in, `0027`: With `--pipewire-composite-cursor`, the capture repaints on a shape change without motion (a busy cursor, the I-beam over text) and erases a cursor that hides without moving: `MouseCursor` counts its image rebuilds and the repaint test compares the count, and a hidden or empty image counts as not drawn, as in `MouseCursor::paint` | **Yes** — independently useful to any consumer with no cursor of its own |
| `0003-headless-advertise-the-virtual-display-s-mode-and-re.patch` | Give `CHeadlessConnector` a real `GetModes()` + `GetValidDynamicRefreshRates()` from the resolved `-W`/`-H`/`-r`, report `GAMESCOPE_SCREEN_TYPE_EXTERNAL` so `update_mode_atoms` publishes the list, and add `--custom-refresh-rates` | **Yes** — a headless session that cannot report its own mode is a plain bug |
| `0004-pipewire-composite-external-overlays-into-the-captur.patch` | `--pipewire-composite-external-overlay` (off by default) gates the external overlays upstream paints into the capture since 3.17.3: mangoapp's fps and stats readout and layer-shell overlays. Without the flag the node carries none of them. With it an X11 overlay such as mangoapp is repainted with the next game frame, and over a still picture after 100 ms: a frame for each redraw would double the game's rate | **No** — upstream paints them on every stream that follows no single app |
| `0005-punktfunk-stamp-the-version-banner-with-pfhdrN.patch` | Append `+pfhdr<N>` to the `--version` banner. It is the one patch that stamps: a new level edits its stamp line and adds one comment line above it | **No** — ours only, retired when the functional patches above land upstream |
| `0006-punktfunk-never-destroy-the-Vulkan-device-or-output-.patch` | Give `g_device` and `g_output` storage that is never destroyed, so their destructors cannot call a Vulkan driver glibc has already unloaded at `exit()` | **Yes** — a plain static-destruction-order bug, not punktfunk-specific |
| `0007-pipewire-never-leave-pw_buffer-user_data-pointing-at.patch` | Associate `pw_buffer->user_data` with its `pipewire_buffer` for every path out of `add_buffer`, clear it in `remove_buffer` (the last point both halves are known), and null-check the consumers — killing the use-after-free that aborted the session on every capture renegotiation | **Yes** — a plain use-after-free in the PipeWire buffer lifecycle |
| `0008-steamcompmgr-honor-GAMESCOPE_NO_FOCUS-such-windows-a.patch` | Honor `GAMESCOPE_NO_FOCUS` (set by hhd-ui and MangoHud, consumed by nobody): such windows are skipped by both focus-candidate collectors, so a mapped-but-unpainted overlay app can no longer win focus and turn the composite black. Compositing is untouched — only focus SELECTION is barred | **Yes** — the atom's setters already exist in the wild; some compositor has to keep the promise |
| `0009-pipewire-destroy-capture-textures-on-the-compositor-.patch` | Move capture-buffer destruction off the PipeWire thread: `remove_buffer`/stale-push queue the corpse (`bury_buffer`), steamcompmgr reaps on every vblank — including while the stream is paused, which is exactly the linger window. Without it, dropping the last `CVulkanTexture` ref on the PW thread races `vulkan_screenshot` on the same device and SIGSEGVs (NVIDIA `insertBarrier`), so a lingered display is dead and reconnect loses the session. Reported + written by luxus (punktfunk-overlay#9) | **Yes** — the race is upstream's `paint_pipewire` vs `destroy_buffer`; our patches only make the paint path heavier |
| `0010-wlserver-give-the-seat-s-stub-keyboard-the-compiled-.patch` | Set the compiled keymap on `wlserver.wlr.virtual_keyboard_device` too. gamescope builds a keymap from `XKB_DEFAULT_*` but only puts it on `keyboard_group`, while the SEAT carries the keymap-less stub that `wlserver_keyboardfocus()` re-binds on every focus change — so clients get no keymap and fall back to their own `us`, and a headless session (no libinput devices) never recovers | **Yes** — the stub's own comment says it exists "only to set the keymap"; it just never did |
| `0011-headless-support-adaptive-sync-paint-on-the-game-s-c.patch` | `CHeadlessConnector` advertises VRR (`SupportsVRR()` true; `IsVRRActive()` = `cv_adaptive_sync` — no scanout cycle to honor, so "supported" and "active" collapse into "asked for"), making `--adaptive-sync` paint — and publish to PipeWire — on the game's commit instead of the synthetic vblank tick. `PacesPresents()` (new, default true, headless false) keeps the VRR framerate limiter armed when the target equals the refresh: that skip defers to a display's own pacing, and a display that paces nothing must not be deferred to | **Yes** — a headless output is the ideal adaptive-sync display (its vblank is a fiction), and the tick-quantization loss it removes is measurable by any PipeWire consumer |
| `0012-steamcompmgr-keep-a-refresh-only-request-uncapped-un.patch` | Under `--framerate-limit`, a request that only changes refresh (Steam's "Disable Frame Limiter") stays uncapped, and the legacy `GAMESCOPE_FPS_LIMIT` atom at 0 falls back to the limit at once. Upstream keeps the limit as the cap for every other request for 0 (Steam's "Framerate limit: Off") since 3.17.3 | **Yes** — upstream caps a refresh-only request at the command-line value |
| `0013-pipewire-paint-the-held-base-under-the-Steam-overlay.patch` | In the capture a focus window with no finished commit shows the scanout's held base (refitted to the capture size) instead of nothing, and the composited cursor keeps a layer free. Upstream repaints on the Steam overlay's commits itself since 3.17.3 | **Yes** — a game that stops presenting under the overlay left the overlay over black |
| `0014-pipewire-pace-the-capture-push-to-the-consumer-s-max.patch` | `paint_pipewire` pushes at most `maxFramerate` frames a second — the consumer's wire rate — and leaves a skipped change pending for the next vblank, so a game at 190 fps no longer costs two 4K composites per wire frame under adaptive sync | **Yes** — upstream pushes on every commit whatever the consumer negotiated |
| `0015-pipewire-offer-a-P010-capture-format-BT.2020-PQ-4-2-.patch` | Offer SPA `P010_10LE` (MANDATORY BT.2020 + PQ, MANDATORY BT.2020 limited matrix) after the packed 10-bit formats, and write it with a new `cs_rgb_to_p010` pass: the PQ codes through the BT.2020 matrix into R16/RG16 plane views. An HDR consumer whose encoder takes 4:2:0 (VAAPI Main 10, Vulkan Video) then pays no conversion of its own. Folded in, `0030`: An NV12/P010 capture composites into a pooled RGB texture and converts from there. Allocate that capture pool in device memory; only the screenshot pool is read through a mapping. Upstream made every pooled texture mappable, which is system RAM on a discrete GPU: on an RTX 5070 Ti at 2560×1440 the planar capture moved 5.5 GB/s each way over PCIe and held the GPU at 85 % for a desktop | **Yes** — the 10-bit twin of the NV12 offer upstream already has |
| `0016-headless-report-HDR10-under-hdr-debug-force-support.patch` | With `--hdr-debug-force-support`, `CHeadlessConnector` reports an HDR10 connector (`bExposeHDRSupport`, PQ encoding, `SupportsHDR()` = `IsHDR10()`), so `GAMESCOPE_DISPLAY_SUPPORTS_HDR` and the `gamescope_control` HDR flag reach Steam. Without it Steam shows HDR as unavailable and games that follow Steam's setting cannot enable it. The composite is unchanged | **Yes** — the flag forces the WSI feedback but leaves Steam told there is no HDR |
| `0017-wlserver-bound-the-pointer-by-the-X-window-not-its-s.patch` | Bound the pointer by the input focus window's X geometry, which steamcompmgr reports on every focus pass, instead of the WSI override surface's extent. Pointer coordinates are the X window's; the override is the game's swapchain, so a swapchain smaller than the window fenced the pointer into its top-left and the right and bottom of the picture could not be reached. Folded in, `0028`: Forget the X window extent 0017 caches for the pointer bound when its `wlr_surface` is destroyed, so a surface allocated later at the same address never inherits the old window's bounds | **Yes** — upstream bounded by window geometry before its 2024 cursor rework |
| `0018-steamcompmgr-build-capture-LUTs-from-the-live-SDR-on.patch` | Build the capture and screenshot LUT sets from the live SDR-on-HDR luminance and rebuild them when it changes. SDR maps into the BT.2020 PQ container colorimetrically (wideness 0) instead of being stretched to 2020 primaries, so Steam's UI and SDR games no longer look oversaturated in an HDR stream; `--hdr-sdr-content-nits` and Steam's SDR brightness setting now reach the stream. PQ content in an 8-bit capture rolls onto SDR white with BT.2390 instead of clipping at 500 nits | **Yes** — the static LUTs ignore every live colour setting |
| `0019-color-extrapolate-the-inverse-shaper-past-its-range.patch` | `FindLutInv` continues the shaper's last segment instead of clamping, so 3D LUT grid points above a Gamma 2.2 → PQ shaper hold real colours. SDR white in a PQ output lands at 203 nits, not 181 | **Yes** — the same LUT pair drives HDR scanout of SDR content |
| `0020-shaders-site-4-2-0-capture-chroma-on-the-left-column.patch` | `cs_rgb_to_nv12` and `cs_rgb_to_p010` filter chroma [1 2 1] across the left luma column instead of averaging the 2×2 block, so the chroma sits where H.264/HEVC/AV1 decoders place it without a signalled location (type 0). AV1 cannot signal centre siting at all | **Yes** — every decoder that assumes the default shifted capture colour edges half a pixel |
| `0021-pipewire-recycle-a-pushed-buffer-the-PipeWire-thread.patch` | `push_pipewire_buffer` returns the buffer a push displaced from the one-slot hand-off, and `paint_pipewire` paints into it next. Upstream dropped it: still dequeued and still `copying`, it left the pool until the stream renegotiated, and a pool that keeps shrinking ends in a stream that reports streaming and delivers nothing. No paint is skipped and the newest frame still goes out at once | **Yes** — upstream loses a buffer on every push that beats the PipeWire thread |
| `0022-pipewire-make-the-capture-stream-reliable-and-keep-i.patch` | Set `node.reliable` on the capture stream and start a cycle whenever `paint_pipewire` gets no buffer. On an async link the stream reclaims each buffer a cycle after sending it, so a consumer that runs late receives one it already holds and can return it only once: that buffer stays busy for good, and a few of them freeze the stream. Reliable transport (PipeWire 1.6) hands a buffer back only when the consumer returns it, but needs a driver that cycles on its own, which gamescope was not: it only cycled on a push. Also drops the per-vblank `out of buffers` error, routine on a reliable stream | **Yes** — any consumer without `RT_PROCESS` hits it |
| `0023-headless-change-the-virtual-display-s-mode-at-runtim.patch` | `GAMESCOPE_SET_OUTPUT_MODE` (three root cardinals: width, height, refresh in mHz) re-resolves a headless output's mode while the session runs — output globals, the connector's mode and refresh lists, the nested resolution when it was derived from the output, and a framerate cap still equal to the refresh being left. `GAMESCOPE_OUTPUT_MODE_FEEDBACK` reports the mode in effect. Every other backend refuses through `IBackend`'s default | **Yes** — a virtual display whose mode the caller chose is the one display that can change it without hardware |
| `0024-pipewire-keep-dmabuf-capture-buffers-in-device-memor.patch` | Ask for a CPU mapping only when the capture buffer is **not** a dmabuf. Upstream marks every capture texture `bMappable`, which allocates it `HOST_VISIBLE \| HOST_COHERENT \| HOST_CACHED` — system RAM on a discrete GPU — although only the MemFd path ever reads the mapping. Every capture composite then crosses PCIe and the consumer's import crosses it back: on an RTX 5070 Ti at 5120×1440 / 240 Hz a `vkcube` was captured at 23 fps with the GPU at 100 % and 9.6 GB/s on the bus; with the patch 240 fps at 12 % and 0.06 GB/s. An APU shares one memory, which is why it goes unnoticed there | **Yes** — any discrete-GPU consumer of the dmabuf path pays it |
| `0025-pipewire-let-the-consumer-pick-a-tiled-modifier-for-.patch` | Offer the device's tiled modifiers for the packed RGB capture formats ahead of LINEAR, with `SPA_POD_PROP_FLAG_DONT_FIXATE`, and fixate the first one the consumer kept (the two-step handshake Mutter and KWin use). `vulkan_get_capture_modifiers` keeps single-plane modifiers that support storage images and dmabuf export; `createFlags::ulDrmModifier` allocates with exactly the negotiated one. A consumer that lists LINEAR alone still gets LINEAR, every third round in a row settles on LINEAR, and the planar formats stay LINEAR | **Yes** — upstream's one-value LINEAR choice fails the link for any consumer whose default is tiled |
| `0026-pipewire-export-a-planar-capture-s-chroma-plane-wher.patch` | Hand an NV12/P010 dmabuf capture buffer out as two PipeWire data blocks on the one buffer object, plane 0 and plane 1 each at the offset and stride the driver reports, and record those subresource layouts for every LINEAR two-plane image, not only a mappable one. Upstream exported one plane with a stride from a `COLOR_BIT` query (not a valid aspect for a two-plane image) and a chunk size that assumes chroma right after the luma rows, so every consumer had to guess where chroma starts; when the driver pads the first plane, the guess reads luma bytes as chroma | **Yes** — upstream's own TODO: "support multi-planar DMA-BUF export via PipeWire" |
| `0029-steamcompmgr-take-a-game-out-of-iconic-when-input-re.patch` | When input focus returns from an overlay to the focus window, set its `WM_STATE` back to Normal. A fullscreen game that minimized itself on losing input to the Steam overlay otherwise stays iconic: gamescope fakes the iconic state and clears it only on a focus-window change, Wine keeps the client window at 160x31, and the WSI layer stops bypassing Xwayland | **Yes** — upstream already clears it on a focus-window change |
| `0031-pipewire-offer-the-10-bit-capture-formats-as-SDR-too.patch` | Offer each 10-bit capture format (xBGR/xRGB 2:10:10:10, P010) a second time with BT.709 primaries and the sRGB-family transfer the SDR composite writes, after the PQ pod. `paint_pipewire` keys the PQ LUT set on the negotiated transfer function instead of the DRM format, and the P010 pass applies a 10-bit BT.709 matrix on the sRGB codes an SDR composite stores. Every YCbCr capture already composites through the 10-bit RGB intermediate, so a 10-bit SDR stream carries the composite's own precision | **Yes** — any consumer that wants 10-bit without PQ |
| `0033-protocol-read-wayland-scanner-s-path-from-any-depend.patch` | `protocol/meson.build` reads `wayland_scanner` with the generic `get_variable`, as wlroots does, so a wayland built as a subproject configures (the pkg-config-only lookup fails on its internal dependency) | **Yes** — any build that takes wlroots' `wayland` fallback hits it |
| `0035-pipewire-write-NVIDIA-s-planar-capture-into-a-buffer.patch` | On NVIDIA, a planar capture is an exportable storage buffer, not an image: luma rows, then chroma rows at the same pitch, exported as a two-plane LINEAR dmabuf. The NV12/P010 pass writes it word by word, so every byte sits where the export says. A pre-Turing card still striped `0035`'s LINEAR image for every importer. A driver that cannot export such a buffer keeps `0035`'s image. Folded in, `0034`: On NVIDIA, allocate a planar capture dmabuf with `DRM_FORMAT_MOD_LINEAR`, external memory, and its plane views listed. The plain LINEAR image gave no layout promise, and a pre-Turing card's page kind moved bytes under the consumer's LINEAR import: a striped picture. A driver that refuses the shape does not get NV12/P010 offered, so the consumer takes packed RGB. Also stamps `+pfhdr32` | **Yes** — upstream's planar export has the same fault |
| `0036-pipewire-give-a-streaming-host-a-private-capture-node.patch` | Publish a second capture node, `gamescope-capture`, that the `gamescope_pipewire` protocol never names. It is reliable and always shows the whole session. The announced node goes back to upstream's recycling. Steam's Game Recording links to that node when a game starts and sets its focus appid; PipeWire 1.6 hands a reliable frame to one link only, so a host sharing the node froze | No — upstream has one node and one reader |
| `0037-pipewire-repaint-the-capture-when-a-popup-or-subsurf.patch` | The capture's repaint test follows the focus window's xdg popups and subsurfaces: each one, its buffer and its position, plus a count of their commits. One that opens, changes or closes over a still window pushes a frame. Upstream paints them into the capture itself since 3.17.3, without waiting on their acquire points | **Yes** — upstream's capture repaints only on the commits it tracks |
| `0039-layer-report-the-window-as-an-X11-surface-s-extent-r.patch` | The WSI layer reports an X11 window's size as its surface's minimum, maximum and current extent, as an X11 driver does. It replaced only the current extent and left the Wayland surface's 1x1 minimum. Proton's fullscreen hack sizes its swapchain from the minimum and turns on for every DPI-scaled window, so a game in a prefix above 96 DPI drew into 1x1 and rebuilt its swapchain every frame | **Yes** — upstream's layer gives Proton the same 1x1 |
| `0041-steamcompmgr-run-a-refresh-that-has-a-fraction-to-th.patch` | `-r` reads a decimal, so 59.94 reaches the vblank timer as 59940 mHz. Under adaptive sync the frame limiter takes the refresh's own cycle for a target that divides it, where it built a whole-hertz cycle: 59.94 fps under a 59.94 Hz display | **Yes** — a client panel at 59.94 Hz drops a frame every 17 s against a 60 Hz session |
| `0047-pipewire-let-a-planar-capture-take-a-tiled-modifier-.patch` | On Intel, the NV12/P010 capture formats list the tiled modifiers the Vulkan driver has for them beside LINEAR, and the buffer takes the one the consumer kept, as `0025` does for packed RGB. Each plane is exported where the driver put it. Intel's full encode entrypoint reads its source as tiled: the media driver copies a LINEAR NV12 first and reads a LINEAR P010 as it lies, so a 10-bit capture came out as the picture repeated 32 times across. Folded in, `0043`: On Intel, a capture image exported under no modifier is created as external memory. It was a plain LINEAR image the driver was never told is shared, and since `0024` it lives in device memory. Intel's driver puts such an image in compressed memory from Xe2 (Lunar Lake, Battlemage), while the consumer imports `DRM_FORMAT_MOD_LINEAR` and reads the bytes as they lie: an Arc B580 streamed the NV12 capture as columns of noise. Folded in, `0045`: On Intel, an exported NV12/P010 capture image is allocated with its height rounded up to 16, so the driver lays the chroma plane on a 16-row boundary and the export names it there. Intel's encoder reads an imported picture's chroma from such a row whatever row the import names: at 1080 rows it read 8 chroma rows late, so colour sat 16 rows too high over a green bottom edge. The texture keeps the capture's height and the extra rows are never painted | **Yes** — any consumer that hands a planar capture to Intel's encoder |
| `0049-pipewire-let-an-HDR-P010-capture-write-full-range.patch` | The HDR P010 format offers full range beside limited, and a consumer that names full gets the BT.2100 full-range matrix. It pinned limited, so a host that encodes HDR at full range fell back to packed 10-bit and converted every frame itself. A consumer that names no range still gets limited | **Yes** — any consumer that encodes HDR at full range |
| `0051-layer-let-Proton-s-fullscreen-hack-scale-a-game-in-i.patch` | Proton's fullscreen hack scales a DPI-scaled window with a compute pass that views every game image as BGRA8 sRGB and writes an 8-bit BGRA swapchain. The layer offers more formats, so an HDR10 game came out as noise and an RGBA8 game with red and blue swapped. From that swapchain to its last view the layer corrects what Proton creates on the thread: an HDR colorspace gets the layer's own format, each view gets the game image's format, and where that has no sRGB view the pass stores what it samples. A 10-bit SDR game is still stored in Proton's 8 bits | **Yes** — upstream's layer gives Proton the same formats |
| `0053-wlserver-announce-the-modifiers-of-keys-injected-ove.patch` | A key from the EIS server reached the seat as a key alone, so the seat never announced Shift, Ctrl or Caps Lock for it. Xwayland up to 24.1 worked the modifiers out from the keys; Xwayland 26 takes them from the compositor alone, as 24.1.5 did, and every letter a remote client typed arrived lowercase. The EIS server has the seat's stub keyboard keep the state of its keys in the session keymap and announce each change | **Yes** — every EIS client types lowercase under Xwayland 26 |
| `0055-headless-take-the-size-of-the-screen-the-display-is-.patch` | `--output-size-mm 598x336` gives the headless output a physical size, and `GAMESCOPE_SET_OUTPUT_SIZE_MM` (two root cardinals, millimetres, zero for unknown) changes it while the session runs. `wl_output` and Xwayland's RandR output carry it, as they carry a real connector's EDID size. Steam reads it there and scales its interface for that screen; with no size it knows the resolution alone. Every other backend refuses through `IBackend`'s default | **Yes** — a headless display is shown on a screen its caller knows |
| `0057-steamcompmgr-keep-Steam-s-Xwayland-at-a-virtual-outp.patch` | In Game Mode Steam asks `GAMESCOPE_XWAYLAND_MODE_CONTROL` for a 1920x1080 server 0 on any external display larger than 1920x1200, then calls that size native, so its interface and every game at the default resolution are upscaled. A backend with a virtual output keeps server 0 at the output's size and acknowledges the request. Other servers and other backends are unchanged | **No** — a real external display keeps Valve's default |
| `0059-layer-pace-a-frame-limited-game-before-it-starts-a-f.patch` | With the frame limiter on, the WSI layer gave a game FIFO and the compositor held each finished commit until the limiter's next tick. The game had sampled its input before that wait and queued more frames behind it: at a 60 fps limit the capture showed input 70 ms late, 20 or 37 ms for a game that waits for presentation. The layer keeps the limiter's clock per swapchain and holds the game before its next frame, in `vkWaitForPresentKHR` when the game waits there and in `vkQueuePresentKHR` otherwise. The commit goes to the compositor as MAILBOX and is latched on arrival. Folded in, `0065`: `0059` adds a refresh cycle to a swapchain's release per present and relies on the game's wait for presentation to hold it there. A poll with a zero timeout holds nothing, nor does a wait for a present older than the eight the layer remembers: such a game ran past the limit while its release moved ahead, 40 s after a minute at 200 fps, and its next blocking wait or its first present without a wait slept all of it. The present call sleeps while the release is more than three cycles ahead | **Yes** — upstream's limiter adds the same wait on a real VRR panel |
| `0061-steamcompmgr-let-the-capture-push-schedule-fall-back.patch` | The push schedule of `0014` only moved later. After a compositor stall a game at exactly the consumer's rate sat ahead of it, and every frame from then on waited for the next vblank. Once a second an early frame is pushed and the schedule restarts from it | **No** — fixes `0014` |
| `0063-steamcompmgr-move-the-framerate-limit-fallback-with-.patch` | `--framerate-limit` is the cap Steam's "Off" falls back to, and `0023` moved only the overrides when the mode changed. A kept display started at 120 Hz and moved to 175 Hz fell back to 120 fps. The fallback now follows the mode when it equals the refresh left behind; any other limit stays | **No** — fixes `0023` |
| `0064-steamcompmgr-answer-a-no-op-ConfigureRequest-with-th.patch` | A ConfigureRequest that changes nothing is answered with a synthetic ConfigureNotify, and upstream 3.17.3 fills it from the window's cached geometry. The cache trails a resize of gamescope's own until that resize's ConfigureNotify is read, so a request already queued is answered with the size before the resize, after the real event. Steam's Big Picture window, created at 1280x800 and resized to the output, then lays its interface out at 1280x800. The no-op test and the reply read the geometry from the server | **Yes** — the reply states a size the window no longer has |
| `0065-rendervulkan-ask-for-high-not-realtime-queues-on-NVI.patch` | With `CAP_SYS_NICE` gamescope asks for realtime GPU queues. When a second process opens realtime queues on NVIDIA, the driver can fault (Xid 51) and refuse every new Vulkan device until the GPU is reset. A seat's gamescope beside the owner's Game Mode is that second process. On NVIDIA the queues ask for high priority; other vendors keep realtime. |
| `0066-rendervulkan-filter-a-picture-larger-than-the-captur.patch` | A game that renders above the output size, through Steam's per-game resolution or `-w`/`-h`, goes through two Lanczos-3 passes in the capture, the kernel the host's encoders and the clients shrink with. The blit takes one tap per pixel, so at half size it shows one texel of four, with jagged lines and text. Automatic; the Nearest and Pixel filters keep hard texels | **Yes** — but `vulkan_composite`, which paints a real screen, would need it too |
| `0067-steamcompmgr-let-a-client-keep-the-X-focus-on-its-ow.patch` | The FocusOut handler takes the X focus back when it leaves the keyboard target's window, and counts a menu of that same window as elsewhere. Steam's desktop client focuses each menu as it maps and closes one that loses focus, so its menus closed at once. The focus now stays on an override-redirect window of the same app and is taken back when the menu closes. Overlays, `GAMESCOPE_NO_FOCUS` windows (`0008`) and Proton's windows (`_WINE_HWND_STYLE`) keep upstream's rule | **Yes** — any client that focuses its own menus is affected |
| `0068-pipewire-paint-a-first-frame-for-a-consumer-that-att.patch` | The capture pushes a frame when a commit it shows changed since its last push, whoever that push went to. A host that came back to a kept session whose app stood still got no frame, took the display for dead and closed it, and the app with it. Each start of a stream now repaints once | **Yes** — upstream keeps the same memory across consumers |
| `0069-wlserver-scroll-at-the-pointer-after-Steam-s-cursor-.patch` | gamescope tells Steam the pointer is in the corner of its window when the cursor hides, so a scroll without a motion landed there and moved nothing. A wheel turn over Steam now gives it the real position first and shows the cursor, and scrolling keeps a visible cursor from hiding. A cursor hidden over a game stays hidden | **Yes** — upstream sends the wheel to that corner too |
| `0070-shaders-average-P010-capture-chroma-as-light.patch` | The P010 passes averaged a chroma sample's taps as the codes the composite holds. The mean of two PQ codes is far darker than the mean of their light, so thin coloured detail in an HDR stream lost its colour and coloured text got fringes. The taps are now decoded, averaged and encoded once, as the NV12 passes do through their sRGB view. The curve is the composite's own: PQ for HDR, sRGB for 10-bit SDR. A flat area keeps its codes | **Yes** — with `0015`, whose pass it corrects |
| `0071-rendervulkan-centre-BT.709-capture-chroma-on-the-mid.patch` | The BT.709 capture matrices centred chroma on 0.5, half a code below the neutral code: a grey in an SDR stream came out with a chroma of 127 or 128 as the driver rounds, and 127 decodes slightly green. The centre is now code 128, and 512 for 10-bit SDR at full range, which gets a matrix of its own | **Yes** — any consumer of the NV12 capture gets the same half code |
| `0072-steamcompmgr-space-the-frames-of-a-game-the-limiter-.patch` | Since `0059` a frame-limited game is latched when its frame is ready, one render time after the limiter started it. With no refresh grid, as on the headless output with adaptive sync, a render time that varies from frame to frame became the interval between frames: 7 to 15 ms at a 60 fps limit gave intervals of 8 to 25 ms, and a client shows them as they come. The layer tells the compositor when each paced frame is due: one cycle after the limiter let it start, which is the last present's release or the release of the present the game waited for. The compositor learns how long before that time a frame is ready and latches each no sooner than the eighth latest of the last 64 were. No latch falls in the last eighth of the cycle, so a game that waits for presentation starts its next frame on time, and no frame waits a cycle. A steady game is held a fraction of a millisecond, and a frame that is not ready when it is due not at all. On a refresh grid the request is ignored | **No** — needs `0059` |

### Why the headless patch matters

A headless gamescope is how a streaming host gives a game a display: the caller passes the
client's exact mode and expects the session to run at it. It *does* — but it never told anyone.
`CHeadlessConnector` returned an empty span from both `GetModes()` and
`GetValidDynamicRefreshRates()` and reported `GAMESCOPE_SCREEN_TYPE_INTERNAL`, so
`update_mode_atoms()` **deleted** `GAMESCOPE_DISPLAY_MODE_LIST_EXTERNAL` (no resolution list) and
`wlserver_send_gamescope_control()` fell through to a **one-entry** refresh list built from
`g_nOutputRefresh` (no refresh list). With `-r` absent that entry is `Init()`'s 60 Hz default, so a
client on a 120 Hz panel was told its display was 60 Hz — and games capped themselves to it. Field
report 2026-08-08: "gamescope only shows 60hz and there's no other option".

### Why the cursor patch matters more than it looks

gamescope keeps the pointer out of its PipeWire node — it lives on a hardware plane for scanout —
so punktfunk has always reconstructed it from XFixes and blended it into every frame host-side.
That blend is what forces the encode path onto its compute colour-conversion arm: the zero-copy
RGB-direct encode source (`VK_VALVE_video_encode_rgb_conversion`) hands the captured buffer to a
fixed-function front end with no blend stage. Painting the cursor into the node removes the reason
for the blend, and with it a full-frame pass per frame — a gamescope session becomes the first one
that can be genuinely zero-copy end to end.

### Why the buffer-lifetime patch is the one that made sessions unusable

Patch 0007 is not a refinement — without it a managed gamescope session dies on essentially every
client connect. The host sets the session to the client's mode, the mode change renegotiates the
PipeWire stream, and the renegotiation is exactly what trips upstream's dangling
`pw_buffer->user_data`. The signature to recognise:

```
punktfunk-gamescope: ../src/pipewire.cpp:88: void destroy_buffer(pipewire_buffer*):
  Assertion `false' failed.
#5  destroy_buffer(pipewire_buffer*).cold
```

It is a use-after-free wearing an `assert(false); // unreachable` as a disguise — `buffer->type`
is read out of freed memory and falls off the end of the `switch`. A zeroed slot gives the SIGSEGV
variant of the same fault instead. Two traps when triaging it:

* **It is not HDR-specific.** The abort was first seen right after a 10-bit stream negotiated, so
  it looked like the HDR path and `PUNKTFUNK_GAMESCOPE_HDR=0` looked like a workaround. It is not
  — the same abort reproduces on an SDR session with no `--hdr-enabled` in the command line.
  Check the failing process's actual argv before believing an HDR association.
* **`gamescope-session-plus` hides it.** When our binary crash-loops, the session script retries
  and eventually comes up on the *stock* `/usr/bin/gamescope` at its default 1920×1080. So the box
  lands in a working-looking game mode at the wrong resolution and without any of these patches.
  Read the banner in `~/.gamescope-stdout.log`, not the fact that a session exists.

### Why the teardown patch is what makes linger real

Patch 0007 keeps a session alive across renegotiations; patch 0009 keeps it alive across
*disconnects*. When the capture consumer leaves, `stream_handle_remove_buffer` used to destroy
idle buffers on the PipeWire thread — and `~CVulkanTexture` talks to the Vulkan device
(`vkDestroyImage`/`FreeMemory`/dmabuf fds) while steamcompmgr can still be inside
`vulkan_screenshot` on another buffer of the same 4-buffer pool. On NVIDIA that races to a SIGSEGV
in `CVulkanCmdBuffer::insertBarrier`, timed precisely at stream end — so the display the host
keeps lingering for a reconnect is already dead, and the "resumed" session silently becomes a
fresh compositor with the game lost. The journal signature: a linger line, then a coredump, then
`kept display was dead — recreating`. Found, fixed and proven live by luxus
([punktfunk-overlay#9](https://github.com/luxus/punktfunk-overlay/issues/9)) on 4K60 HDR + composited
cursor, the heaviest paint path we ship.

## Why the marker exists

punktfunk decides a session's shape **before** the virtual display exists: the bit depth at
handshake time (irrevocable — a PQ stream handed to an 8-bit encoder is a deliberate hard error),
and whether the host must composite the cursor before the encoder is even opened. Both answers
must therefore be static properties of the resolved binary, not optimistic negotiations. The host
runs `<gamescope> --version` once per boot and reads the revision — see `gamescope_patch_level()`
in `crates/host/pf-vdisplay/src/vdisplay/linux/gamescope/discovery.rs`.

The number is a **monotonic patch-set revision**, so one probe answers every capability:

| Level | Adds |
|---|---|
| `+pfhdr1` | 10-bit BT.2020/PQ capture formats |
| `+pfhdr2` | …and `--pipewire-composite-cursor` |
| `+pfhdr3` | …and the headless connector advertises its mode + `--custom-refresh-rates` |
| `+pfhdr4` | …and `--pipewire-composite-external-overlay` |
| `+pfhdr5` | …and the PipeWire buffer use-after-free is fixed (no new capability) |
| `+pfhdr6` | …and `GAMESCOPE_NO_FOCUS` windows are never focus candidates (no new capability) |
| `+pfhdr7` | …and PipeWire teardown cannot SIGSEGV a lingering compositor (no new capability) |
| `+pfhdr8` | …and the seat's keyboard carries the `XKB_DEFAULT_*` keymap, so the session follows the box's configured layout |
| `+pfhdr9` | …and headless adaptive sync paints on game commits, with software pacing at the refresh rate |
| `+pfhdr10` | …and `--framerate-limit` persists across paints without changing refresh; Steam can still replace or clear it |
| `+pfhdr11` | …and the Steam overlay repaints the capture on its own commits (no new capability) |
| `+pfhdr12` | …and the capture push honours the consumer's `maxFramerate` |
| `+pfhdr13` | …and a `P010` capture format (BT.2020 PQ, 4:2:0) |
| `+pfhdr14` | …and the headless connector reports HDR10 under `--hdr-debug-force-support`, so Steam's HDR setting can be turned on |
| `+pfhdr15` | …and the pointer reaches the whole window of a game whose swapchain is smaller (no new capability) |
| `+pfhdr16` | …and capture maps SDR into BT.2020 colorimetrically at the live SDR-on-HDR luminance, with left-sited 4:2:0 chroma (no new capability) |
| `+pfhdr17` | …and a capture push never drops a buffer the PipeWire thread has not taken (no new capability) |
| `+pfhdr18` | …and the capture stream is reliable and cycles while it waits for its consumer (no new capability) |
| `+pfhdr19` | …and `GAMESCOPE_SET_OUTPUT_MODE` changes a headless output's mode while the session runs, so one kept compositor serves any client mode |
| `+pfhdr20` | …and dmabuf capture buffers live in device memory, so a discrete GPU stops moving every captured frame across PCIe (no new capability) |
| `+pfhdr21` | …and a packed RGB capture dmabuf takes a tiled modifier its consumer accepts; the host offers them from this level |
| `+pfhdr22` | …and a planar (NV12/P010) capture dmabuf exports its chroma plane where the driver put it (no new capability: the host reads a second data block whenever one is there) |
| `+pfhdr23` | …and the composited cursor follows a shape change or a hide, and the pointer bound forgets a closed window (no new capability) |
| `+pfhdr24` | …and input back from an overlay takes the focused game out of iconic (no new capability) |
| `+pfhdr25` | …and a planar capture composites through device memory; NVENC hosts offer NV12/P010 from this level |
| `+pfhdr26` | …and the 10-bit capture formats are offered as BT.709 SDR too; a 10-bit SDR session takes P010 or packed 10-bit from this level instead of widening 8-bit |
| `+pfhdr27` | …and `--framerate-limit` is the floor a refresh-cycle request for 0 falls back to; Steam's "Off" no longer leaves a headless session unpaced |
| `+pfhdr28` | …and the WSI layer accepts its socket under a container alias and leaves a native Wayland app's surface alone (no new capability) |
| `+pfhdr29` | …and a focus re-apply keeps Steam's CEF browser subwindow focused, so Big Picture shows its focus highlight without pointer motion (no new capability) |
| `+pfhdr30` | …on upstream 3.16.31, which carries 28 and 29 itself (no new capability) |
| `+pfhdr31` | …and a planar (NV12/P010) capture carries a picture; `+pfhdr30` sends zeros on NVIDIA and Intel (no new capability) |
| `+pfhdr32` | …and a planar capture dmabuf on NVIDIA carries `DRM_FORMAT_MOD_LINEAR`'s layout; `+pfhdr31` stripes the picture on pre-Turing cards (no new capability) |
| `+pfhdr33` | …written into a storage buffer, so its bytes sit at that layout; `+pfhdr32` still stripes it on pre-Turing cards (no new capability) |
| `+pfhdr34` | …and a private `gamescope-capture` node beside the one Steam reads; the host captures it when present |
| `+pfhdr35` | …on upstream 3.17.0, which carries 31 itself, with a native Wayland app's popups and subsurfaces in the capture (no new capability) |
| `+pfhdr36` | …and a DPI-scaled Wine game draws at its window's size instead of 1x1 (no new capability) |
| `+pfhdr37` | …and a refresh with a fraction runs to the millihertz: `-r 59.94`, and the frame limiter paces off it |
| `+pfhdr38` | …and Intel is told a LINEAR capture image is exported; `+pfhdr37` hands an Xe2 card's compressed bytes out as LINEAR (no new capability) |
| `+pfhdr39` | …and on Intel a planar capture's chroma starts on a 16-row boundary; `+pfhdr38` streams 1080 rows with the colour 16 rows too high through Intel's encoder (no new capability) |
| `+pfhdr40` | …and on Intel a planar capture dmabuf takes a tiled modifier its consumer accepts; the host offers them from this level |
| `+pfhdr41` | …and an HDR P010 capture writes full range when its consumer names it; `+pfhdr40` hands an HDR session packed 10-bit (no new capability) |
| `+pfhdr42` | …and the WSI layer corrects Proton's fullscreen hack for a game that is not BGRA8; `+pfhdr41` shows such a game in a DPI-scaled prefix with wrong colours (no new capability) |
| `+pfhdr43` | …and a key injected over EIS carries its modifiers; under Xwayland 26 `+pfhdr42` types every letter lowercase (no new capability) |
| `+pfhdr44` | …and `--output-size-mm` with `GAMESCOPE_SET_OUTPUT_SIZE_MM`: the headless display reports the size of the client's screen; the host passes it from this level |
| `+pfhdr45` | …and in Game Mode Steam's own Xwayland keeps the headless output's size; `+pfhdr44` lets Steam draw itself and default its games at 1080p on a larger client (no new capability) |
| `+pfhdr46` | …and the frame limiter holds a game before it starts a frame; `+pfhdr45` holds the finished frame, which adds 20 to 70 ms to a game at the client's refresh rate (no new capability) |
| `+pfhdr47` | …and a kept display's `--framerate-limit` fallback follows a mode change; `+pfhdr46` keeps the first rate's cap when Steam's limit is Off (no new capability) |
| `+pfhdr48` | …and the WSI layer holds a present once the limiter's clock is three cycles ahead; on `+pfhdr46` and `+pfhdr47` a game that polls for presentation above the limit can stop showing frames for as long as it ran ahead (no new capability) |
| `+pfhdr49` | …and the capture no longer waits on the fence of a client's popup or subsurface; from `+pfhdr35` to `+pfhdr48` a native Wayland app that never signals it stops the compositor (no new capability) |
| `+pfhdr50` | …the same source in 44 patches: each stamp and nine corrections are folded into the patches they belong to (no new capability) |
| `+pfhdr51` | …on upstream 3.17.3 in 43 patches. Upstream carries the `--framerate-limit` cap, the Steam overlay repaint, the popup capture and the commit import order of `0060` itself; with `--pipewire-composite-external-overlay` the capture shows layer-shell overlays too (no new capability) |
| `+pfhdr52` | …and a no-op ConfigureRequest is answered with the window's size on the server; on `+pfhdr51` Steam's interface can stay at 1280x800 in the top left corner of a larger display, seen with Steam's system composer on NVIDIA (no new capability) |
| `+pfhdr53` | …and on NVIDIA the GPU queues ask for high priority; `+pfhdr52` asks for realtime, and beside another realtime gamescope that can leave the GPU refusing every new session until a restart (no new capability) |
| `+pfhdr54` | …and a shown mangoapp no longer adds frames to the capture; on `+pfhdr53` each game frame goes out twice, up to the client's refresh rate, and a VRR client cannot follow the game (no new capability) |
| `+pfhdr55` | …and a game that renders above the output size is filtered down in the capture; `+pfhdr54` takes one sample per pixel, with jagged lines and text (no new capability) |
| `+pfhdr56` | …and a client keeps the X keyboard focus on its own menu; on `+pfhdr55` the menus of Steam's desktop window close as they open (no new capability) |
| `+pfhdr57` | …and a capture that attaches again gets a frame of a window that stands still; on `+pfhdr56` a host coming back to a kept display could close the app in it (no new capability) |
| `+pfhdr58` | …and a scroll over Steam's interface reaches the page under the pointer after the cursor hid; on `+pfhdr57` it stops until the pointer moves (no new capability) |
| `+pfhdr59` | …and P010 chroma averages light, and a grey in a BT.709 capture is neutral; on `+pfhdr58` coloured text in an HDR stream has fringes and an SDR grey can turn slightly green (no new capability) |
| `+pfhdr60` | …and a frame-limited game is shown at even intervals when its render time varies; on `+pfhdr59` a 60 fps limit can show intervals of 8 to 25 ms (no new capability) |

Require `+pfhdr10` for headless `--adaptive-sync` with a CLI cap: `+pfhdr9` clears that cap
on the first paint unless Steam or a control command supplies an override. The Arch package is
`3.17.3.pfhdr60-1`; its build checks the complete upstream version and capability level.

Bump it whenever a patch adds or changes something the host must know about before it spawns.
The stamp is in `0005` alone: edit its `version_tag` line and add the level's comment line there.
The numbers in the file names have gaps since `+pfhdr50`, and a patch keeps its number.

A patch that only fixes a crash does **not** automatically bump it: `0006` (the exit-time Vulkan
teardown fix) changes nothing the host probes for, so it shipped as a `pkgrel` bump at `+pfhdr4` —
exactly the split the PKGBUILD's own comment describes. Since every host probe is `>=`, a bump for
a bugfix is safe but must earn its place: `0007` and `0008` moved the level anyway because their
absence is invisible until a stream fails (a crash-loop per connect; a composite lost to a
NO_FOCUS window), so field triage has to be able to read the difference off a box's banner.
Bumping without either reason would advertise a capability tier that does not exist.

⚠️ The two indirect spawn modes (the `GAMESCOPE_BIN` wrapper for gamescope-session-plus, and the
SteamOS PATH shim) pass these flags through `PF_HDR_ARGS`, so they share one dependency: if the
session ignores `GAMESCOPE_BIN`/`PATH` and execs the distro's gamescope, it gets neither the HDR
formats nor the cursor flag. HDR fails loudly there (the capture negotiation times out and latches
an SDR downgrade) — but a missing cursor would be silent, because the host was told the compositor
would paint the pointer and so painted none itself.

Both managed paths therefore **verify after spawn**: once the session's node appears,
`verify_managed_spawn_flags` reads the running compositor's `/proc/<pid>/cmdline` and refuses the
session if a flag we passed isn't there. The plan is fixed by then (`cursor_blend` feeds the encoder
open, which precedes the display), so the session cannot be corrected in place — instead the
capability is latched off for the process and the spawn fails, and the retry resolves a correct SDR
host-composited session. One rejected attempt per boot, then it converges.

The check fails **open** at every ambiguity: no flags expected, or no readable gamescope in
`/proc`, says nothing. Only a compositor we can see, missing a flag we can name, fails.

## Which binary the host runs

Resolution order, applied identically by the bare spawn, the `GAMESCOPE_BIN` wrapper
(gamescope-session-plus) and the SteamOS PATH shim:

1. `PUNKTFUNK_GAMESCOPE_BIN` — absolute path override
2. `punktfunk-gamescope` on `PATH`
3. `gamescope`

So installing this build under the name `punktfunk-gamescope` is enough; nothing replaces the
distro's `gamescope`.

## Building

Pinned upstream: `87b52b06af91aaf5339264a437ea97f070793c7e` (tag `3.17.3`).
All patches apply in filename order to that commit. Upstream's next four commits (`af9a0547` to
`f4e3e13c`) move the Wayland server onto another thread and another reference count, in no tagged
release yet: the pin stays below them.

Upstream's `vulkan_get_rgb10_capture_format()` falls back to `DRM_FORMAT_XBGR2101010` on devices
that cannot store linear `A2R10G10B10` — every NVIDIA. Our own 10-bit RGB node gets the same
outcome from patch `0001`, which offers `xBGR_210LE` first.

The vendored wlroots 0.20 needs wayland ≥ 1.24, libdrm ≥ 2.4.129, xkbcommon ≥ 1.8 and pixman ≥ 0.46.
Where the system is older (Debian 13: the `.deb` and the SteamOS box), the script builds the pinned
wraps in `subprojects/` and links them into the compositor statically; Arch and Fedora keep their
own. The WSI layer builds in a second pass that never bundles: it loads into every game beside the
game's own libwayland-client, and the script fails if the layer does not link the system one.
The layer also needs Vulkan-Headers ≥ 1.4.335; below that (Debian 13 again) it compiles against a
pinned copy of the headers, and links nothing from it.
Every library compiled in ships its notice under `share/doc/punktfunk-gamescope/`. Bump the wraps
with the pin; each names its release tag beside the commit.

Build into a staging directory on Linux. The system gamescope and file capabilities stay untouched:

```sh
PF=/absolute/path/to/punktfunk
STAGE="$PWD/gamescope-stage"
bash "$PF/packaging/gamescope/build-punktfunk-gamescope.sh" \
    --destdir "$STAGE" --prefix /usr --jobs "$(nproc)"
"$STAGE/usr/bin/punktfunk-gamescope" --version
```

The script requires the exact current capability marker before staging the binary. To retain
build logs, pass `--srcdir /path/to/gamescope` with a checkout at the pinned commit and its
submodules initialized. A reused checkout with an older marker is rejected; use a fresh checkout
to upgrade the patch set.

The package's banner regression cases run without a compiler or `makepkg`:

```sh
bash -c 'source "$1/packaging/gamescope/PKGBUILD"; check' _ "$PF"
```

### Build dependencies

They are gamescope's, not ours, and they vary by distro. Two shortcuts that work:

```sh
# Fedora / Bazzite (inside a toolbox/distrobox — the host is immutable)
sudo dnf install -y dnf-plugins-core meson ninja-build glslc
sudo dnf builddep -y gamescope
sudo dnf install -y xorg-x11-server-Xwayland-devel      # NOT pulled by builddep; wlroots needs it
sudo dnf install -y libstdc++-static                    # NOT pulled by builddep; see below

# Arch / SteamOS — see the makedepends in ./PKGBUILD
```

⚠️ `dnf builddep gamescope` resolves Fedora's *packaged* gamescope, which is older than the master
we pin, so it can come up short. `xorg-x11-server-Xwayland-devel` is the one that actually bit
(2026-07-28, Fedora 43): without it wlroots' configure fails with `Neither a subproject directory
nor a xserver.wrap file was found`, several minutes into an otherwise clean run. If a different
one surfaces, meson names it — install and re-run with `--srcdir` so the clone is not repeated.

⚠️ `libstdc++-static` is a **punktfunk** requirement, not gamescope's, so no builddep will ever pull
it: the build script links the C++ runtime statically on purpose (see the long comment beside
`LDFLAGS` in `build-punktfunk-gamescope.sh`). Without it meson fails at configure with a message
that names neither the flag nor the package (2026-08-10, Fedora 44):

```
ERROR: Compiler c++ cannot compile programs.
  /usr/bin/ld.bfd: cannot find -lstdc++
```

The cleanup trap deletes the temp checkout on failure, taking `meson-logs/meson-log.txt` with it —
so build with `--srcdir` when diagnosing, or the evidence is gone before you can read it.

`gamescope` needs `CAP_SYS_NICE` for a high-priority GPU queue. Without it, on AMD, a game that fills
the GPU slows the compositor and the capture with it. On NVIDIA the queue is high, not realtime
(`0065`). Every package grants it
(`packaging/linux/capabilities.txt`). Grant it yourself if you install a build system-wide:

```sh
setcap 'CAP_SYS_NICE=eip' /usr/bin/punktfunk-gamescope
```

## How each channel ships it

Four packaging paths, one build recipe — `build-punktfunk-gamescope.sh` — because the two things
that are easy to get wrong (which patches get applied, and whether wlroots is linked statically)
must not be decided twice.

| Channel | Built by | Notes |
|---|---|---|
| Bazzite / Fedora Atomic | `.gitea/workflows/rpm.yml` → `build-sysext.sh --gamescope` | Inside the matching Fedora container, per major — the binary is soname-coupled to its base exactly like the RPM |
| Arch / SteamOS | `.gitea/workflows/arch.yml` → `makepkg` on `./PKGBUILD` | Its own pkgbase in the same pacman repo; `punktfunk-host` depends on it |
| NixOS | `packaging/nix/gamescope.nix` (an `overrideAttrs` on nixpkgs' gamescope) | The one path that does NOT call the script — nixpkgs already solves the submodules, and a nix closure names every library it links |
| Anything else | the script, by hand | See *Building* above |

Both CI builds are **cached on `packaging/gamescope/**`**: this tree depends on nothing else in the
repo, so a normal push restores a binary instead of spending ten minutes on someone else's C++. A
failed build is never cached, so the next run retries. The Fedora build warns and lets the rest
publish. The Arch build is required: `punktfunk-host` depends on it, so a failure stops the publish.

Note what is NOT in that table: the `.deb`. Debian/Ubuntu boxes build it by hand for now.

## Verifying the patch on a box (P0 exit)

```sh
punktfunk-gamescope --version                    # version token ends in +pfhdr10
punktfunk-gamescope --backend headless -W 1920 -H 1080 -r 60 \
    --hdr-enabled --hdr-debug-force-support --pipewire-composite-cursor -- vkcube &
pw-dump | grep -A40 '"gamescope"'                # node offers xRGB_210LE / xBGR_210LE
```

The stream is only 10-bit once a **consumer** asks for it: the formats are listed last, so any
consumer that negotiates the 8-bit stream today keeps negotiating it bit-for-bit.

### Headless VRR limiter regression

With Linux Vulkan, Xwayland and Vulkan-tools' `vkcube`, run the staged binary without Steam or
`gamescopectl`. Both runs must take roughly four seconds plus startup for 240 FIFO frames at
60 FPS. A sub-3.5-second run fails the cap check. This checks pacing, not capture latency.
The WSI layers are disabled so an installed layer cannot mask the compositor's limiter behavior.
`vkcube` is pinned to `xcb`: left to pick Wayland it draws on the desktop's own compositor and
finishes in a fraction of a second. gamescope starts its child through `gamescopereaper`, so the
staged one goes on `PATH`.

```sh
PATH="$STAGE/usr/lib/punktfunk/gamescope:$PATH" \
python3 - "$STAGE/usr/bin/punktfunk-gamescope" <<'PY'
import os
import subprocess
import sys
import time

env = dict(os.environ, DISABLE_GAMESCOPE_WSI="1", PUNKTFUNK_GAMESCOPE_WSI_DISABLE="1",
           MESA_VK_WSI_PRESENT_MODE="fifo")
for adaptive_sync in (False, True):
    args = [sys.argv[1], "--backend", "headless", "-W", "1280", "-H", "720",
            "-r", "60", "--framerate-limit", "60"]
    if adaptive_sync:
        args.append("--adaptive-sync")
    start = time.monotonic()
    subprocess.run(args + ["--", "vkcube", "--wsi", "xcb", "--present_mode", "2", "--c", "240"],
                   env=env, check=True, timeout=30)
    elapsed = time.monotonic() - start
    print(f"adaptive_sync={adaptive_sync}: {elapsed:.2f}s")
    if elapsed < 3.5:
        raise SystemExit("FAIL: the CLI framerate limit did not pace FIFO presents")
PY
```

### Limiter clock regression

`check-present-pace.sh` cuts the WSI layer's limiter clock out of a patched gamescope tree and
runs it on a clock of its own: games that poll for presentation, wait on an old present or stop
waiting, at 200 fps under a 120 Hz limit. It needs a C++ compiler and no GPU. A tree below
`+pfhdr48` fails three lines, one with a sleep of 66 s.

```sh
sh "$PF/packaging/gamescope/check-present-pace.sh" /path/to/patched/gamescope
```

### Paced latch regression

`check-paced-latch.sh` runs the WSI layer's limiter clock and the compositor's latch together,
both cut from a patched gamescope tree, on made-up render times at a 60 and a 120 fps limit:
games that do not wait for presentation, and games that wait with a frame latency of 1 and 3.
It fails when a varied render time still shows as uneven intervals, when a steady game is held,
when a frame waits a cycle, or when the latch slows a game that runs near the limit. It needs a
C++ compiler and no GPU. A tree below `+pfhdr60` has no such latch and fails at once.

```sh
sh "$PF/packaging/gamescope/check-paced-latch.sh" /path/to/patched/gamescope
```

### Overlay capture rate regression

`check-overlay-capture-rate.sh` captures a 40 fps game with mangoapp hidden, then shown, then stops
the game. It fails when the shown overlay adds frames, or when the last readout never arrives.
`+pfhdr53` captures 230 frames in 3 s where the game drew 120. Run it in a user session with
PipeWire, a GPU, `vkcube`, MangoHud, bubblewrap and GStreamer's `pipewiresrc`:

```sh
bash "$PF/packaging/gamescope/check-overlay-capture-rate.sh" "$STAGE/usr/bin/punktfunk-gamescope"
```

### Capture downscale regression

`check-capture-downscale.py` fills a 2560x1600 screen with one-pixel stripes and captures it at
1280x800. A filter as wide as the ratio makes them an even grey; one sample per pixel does not. Its last
line is `FAIL` above a spread of 40, `ok` otherwise. It needs python-xlib, `pw-dump` and GStreamer's
`pipewiresrc`, and runs as the child of a headless gamescope:

```sh
"$STAGE/usr/bin/punktfunk-gamescope" --backend headless -w 2560 -h 1600 -W 1280 -H 800 -- \
    python3 "$PF/packaging/gamescope/check-capture-downscale.py"
```

### Injected modifiers regression

`check-injected-modifiers.py` presses Shift, Ctrl and Caps Lock over a session's EIS socket and
reads the modifier state its X server stamps on key events. It needs an X11 window with the
keyboard, so give the staged binary one. gamescope logs its Wayland display and its X display;
the EIS socket is the Wayland display's name with `-ei`:

```sh
PATH="$STAGE/usr/lib/punktfunk/gamescope:$PATH" "$STAGE/usr/bin/punktfunk-gamescope" \
    --backend headless -W 1280 -H 720 -r 60 -- vkcube --wsi xcb &
python3 "$PF/packaging/gamescope/check-injected-modifiers.py" \
    "$XDG_RUNTIME_DIR/gamescope-1-ei" :2
```

Under Xwayland 26 a build below `+pfhdr43`, and upstream's, fails every "sets" line.

### Configure reply regression

`check-configure-reply.py` maps a 1280x800 window with a game id, asks for fullscreen and sends a
position-only ConfigureWindow in the same flush. Its last line is `FAIL` when the last
ConfigureNotify names another size than the window has on the server, `ok` otherwise. It needs
python-xlib and runs as the child of a headless gamescope:

```sh
"$STAGE/usr/bin/punktfunk-gamescope" --backend headless -W 1920 -H 1200 -- \
    python3 "$PF/packaging/gamescope/check-configure-reply.py"
```

`+pfhdr51`, and upstream 3.17.3, tell the window 1280x800 after resizing it to 1920x1200.

### Menu focus regression

`check-menu-focus.py` opens menus over a window and focuses each as it maps, then switches between
menus under the pointer. It prints `FAIL` when a menu loses the X focus while it is open or the
window does not get it back after, `ok` otherwise. It needs python-xlib and runs as the child of a
headless gamescope:

```sh
PATH="$STAGE/usr/lib/punktfunk/gamescope:$PATH" "$STAGE/usr/bin/punktfunk-gamescope" \
    --backend headless -W 1280 -H 720 -- python3 "$PF/packaging/gamescope/check-menu-focus.py"
```

Every build without `0067` fails it, those on upstream 3.17.0 included. Run it five times after a
rebase: the switches are a race, and one run can miss a loss.

### Capture reattach regression

`check-capture-reattach.py` maps a window that never draws again, then lets five readers in turn
take one frame from the capture node. Its last line is `FAIL` when a reader gets none within
2.5 s, `ok` otherwise. It needs python-xlib, `pw-dump` and GStreamer's `pipewiresrc`, and runs as
the child of a headless gamescope:

```sh
"$STAGE/usr/bin/punktfunk-gamescope" --backend headless -W 1280 -H 720 -- \
    python3 "$PF/packaging/gamescope/check-capture-reattach.py"
```

### Scroll after the cursor hid

`check-scroll-hidden-cursor.py` scrolls over a window with Steam's app id, and over one with a game's,
without moving the pointer: first past the hide delay, then once after the cursor hid. Its last line
is `FAIL` when a wheel turn arrives anywhere else than under the pointer, when a visible cursor hides
meanwhile, or when the scroll brings back a cursor that was hidden over the game. It needs libei and
python-xlib, and runs as the child of a headless gamescope:

```sh
PATH="$STAGE/usr/lib/punktfunk/gamescope:$PATH" "$STAGE/usr/bin/punktfunk-gamescope" \
    --backend headless -W 1280 -H 720 --hide-cursor-delay 1000 -- \
    python3 "$PF/packaging/gamescope/check-scroll-hidden-cursor.py"
```

`+pfhdr57`, and Bazzite's own gamescope, send the wheel to (1279, 719).

### Capture chroma regression

`check-capture-chroma.sh` cuts the capture's matrices, the chroma average and its curves out of a
patched gamescope tree and runs them on the CPU in float32. It fails when a grey misses the neutral
chroma code, when P010 chroma is not the average of light, or when a flat area changes its code. It
needs a C++ compiler and no GPU:

```sh
sh "$PF/packaging/gamescope/check-capture-chroma.sh" /path/to/patched/gamescope
```

## Rebase policy

The functional patch is two files and mirrors code that already exists in-tree (the HDR AVIF
screenshot path), so it rebases cheaply. We pin the gamescope commit we ship; when upstream
takes it, both patches are dropped and the host's capability probe becomes a plain version
floor.
