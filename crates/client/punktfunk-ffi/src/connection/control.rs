//! Steering a live session: compositor and bitrate, clock offset, mode, keyframe and
//! RFI requests, frame accounting, the stats HUD, decode-latency reports, the speed
//! test and teardown.

#[cfg(feature = "quic")]
use crate::*;

/// Compositor the stream runs on (`PUNKTFUNK_COMPOSITOR_*`) as it stands now: it moves with
/// [`punktfunk_connection_caps_seq`]. `AUTO` = a host that didn't say. Stock gamescope's
/// PipeWire node carries no cursor, so the host composites one in.
///
/// # Safety
/// `c` is a valid connection handle; `compositor` is writable (NULL is skipped).
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_compositor(
    c: *const PunktfunkConnection,
    compositor: *mut u32,
) -> PunktfunkStatus {
    conn_out!(c, compositor => c.inner.resolved_compositor().to_u8() as u32)
}

/// Video encoder bitrate (kbps) the host configured — the [`punktfunk_connect_ex3`]
/// request clamped to the host range, or its default when `0` was requested.
/// `0` = a host that didn't report it. Safe any time after connect.
///
/// # Safety
/// `c` is a valid connection handle; `bitrate_kbps` is writable (NULL is skipped).
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_bitrate(
    c: *const PunktfunkConnection,
    bitrate_kbps: *mut u32,
) -> PunktfunkStatus {
    conn_out!(c, bitrate_kbps => c.inner.resolved_bitrate_kbps)
}

/// Connect-time wall-clock offset, ns, host minus client. Add to a local
/// realtime stamp to express it in the host capture clock (`pts_ns`). `0` = none.
///
/// # Safety
/// `c` is a valid connection handle; `offset_ns` is writable (NULL is skipped).
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_clock_offset_ns(
    c: *const PunktfunkConnection,
    offset_ns: *mut i64,
) -> PunktfunkStatus {
    conn_out!(c, offset_ns => c.inner.clock_offset_ns)
}

/// Live wall-clock offset (updated by mid-stream re-sync). Use this for ongoing
/// latency math, not the frozen connect-time value.
///
/// # Safety
/// `c` is a valid connection handle; `offset_ns` is writable (NULL is skipped).
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_clock_offset_now_ns(
    c: *const PunktfunkConnection,
    offset_ns: *mut i64,
) -> PunktfunkStatus {
    conn_out!(c, offset_ns => c.inner.clock_offset_now_ns())
}

/// Request a live mode switch. On accept, the first new-mode AU is an IDR with
/// in-band parameter sets — rebuild the decoder from it. At the live size the host keeps the
/// view it scales to, so a rate change alone leaves its scale in place.
///
/// # Safety
/// `c` is a valid connection handle.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_request_mode(
    c: *const PunktfunkConnection,
    width: u32,
    height: u32,
    refresh_hz: u32,
) -> PunktfunkStatus {
    with_conn!(c => {
        status_of(c.inner.request_mode(punktfunk_core::config::Mode {
            width,
            height,
            refresh_hz,
            refresh_mhz: 0,
        }))
    })
}

/// [`punktfunk_connection_request_mode`] with the size this caller shows the picture at, when
/// smaller than the mode: the host scales the picture to it before encoding. `0` on either
/// view axis names none: the mode is encoded as it is, which is how a caller back at 1x
/// clears the view.
///
/// # Safety
/// `c` is a valid connection handle.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_request_mode_view(
    c: *const PunktfunkConnection,
    width: u32,
    height: u32,
    refresh_hz: u32,
    view_width: u32,
    view_height: u32,
) -> PunktfunkStatus {
    with_conn!(c => {
        let mode = punktfunk_core::config::Mode {
            width,
            height,
            refresh_hz,
            refresh_mhz: 0,
        };
        let view = (view_width > 0 && view_height > 0).then_some((view_width, view_height));
        status_of(c.inner.request_mode_view(mode, view))
    })
}

/// A mode switch at an exact rate: `refresh_mhz` is the rate in millihertz, `59940` for
/// 59.94 Hz, and the whole rate is its rounding. `keep_view` leaves the host's view in place
/// as [`punktfunk_connection_request_mode`] does, and the view arguments are not read; without
/// it they are [`punktfunk_connection_request_mode_view`]'s. A host that takes no fraction
/// switches to the whole rate; [`punktfunk_connection_refresh_mhz`] reads which.
///
/// # Safety
/// `c` is a valid connection handle.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_request_mode_exact(
    c: *const PunktfunkConnection,
    width: u32,
    height: u32,
    refresh_mhz: u32,
    keep_view: bool,
    view_width: u32,
    view_height: u32,
) -> PunktfunkStatus {
    with_conn!(c => {
        let mode = punktfunk_core::config::Mode::exact(width, height, refresh_mhz);
        if keep_view {
            return status_of(c.inner.request_mode(mode));
        }
        let view = (view_width > 0 && view_height > 0).then_some((view_width, view_height));
        status_of(c.inner.request_mode_view(mode, view))
    })
}

/// [`punktfunk_connection_request_mode_exact`] for a picture that changed size on the glass,
/// as a resized window or one moved to another screen does. `width_mm` and `height_mm` are
/// the size the picture has at this mode, in millimetres, measured as
/// `PunktfunkConnectOpts.display_width_mm` is: the host scales its desktop for that size. `0`
/// on either is glass of no known size, and the host forgets the size it holds. Another mode
/// on the same glass keeps its size: [`punktfunk_connection_request_mode_exact`] asks for that.
/// The host keeps the monitor size it holds: a caller that states one asks through
/// [`punktfunk_connection_request_mode_on_monitor`].
///
/// # Safety
/// `c` is a valid connection handle.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_request_mode_sized(
    c: *const PunktfunkConnection,
    width: u32,
    height: u32,
    refresh_mhz: u32,
    keep_view: bool,
    view_width: u32,
    view_height: u32,
    width_mm: u16,
    height_mm: u16,
) -> PunktfunkStatus {
    with_conn!(c => {
        let mode = punktfunk_core::config::Mode::exact(width, height, refresh_mhz);
        let shown = (view_width > 0 && view_height > 0).then_some((view_width, view_height));
        let view = (!keep_view).then(|| shown.unwrap_or((width, height)));
        let size = punktfunk_core::quic::DisplaySize::changed(Some((width_mm, height_mm)));
        status_of(c.inner.request_mode_sized(mode, view, size))
    })
}

/// [`punktfunk_connection_request_mode_sized`] that also states the monitor the picture is
/// now on: `monitor_width_mm` and `monitor_height_mm` are that whole monitor's size, measured
/// as `PunktfunkConnectOpts.monitor_width_mm` is. `0` on either is a monitor of no known size,
/// and the host forgets the one it holds.
///
/// # Safety
/// `c` is a valid connection handle.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_request_mode_on_monitor(
    c: *const PunktfunkConnection,
    width: u32,
    height: u32,
    refresh_mhz: u32,
    keep_view: bool,
    view_width: u32,
    view_height: u32,
    width_mm: u16,
    height_mm: u16,
    monitor_width_mm: u16,
    monitor_height_mm: u16,
) -> PunktfunkStatus {
    use punktfunk_core::quic::DisplaySize;
    with_conn!(c => {
        let mode = punktfunk_core::config::Mode::exact(width, height, refresh_mhz);
        let shown = (view_width > 0 && view_height > 0).then_some((view_width, view_height));
        let view = (!keep_view).then(|| shown.unwrap_or((width, height)));
        let size = DisplaySize::changed(Some((width_mm, height_mm)));
        let monitor = DisplaySize::changed(Some((monitor_width_mm, monitor_height_mm)));
        status_of(c.inner.request_mode_on_monitor(mode, view, size, monitor))
    })
}

/// Mode switches the host refused this session, counted. One more since an ask means the
/// stream keeps its mode. Safe any time after connect.
///
/// # Safety
/// `c` is a valid connection handle; `refusals` is writable (NULL is skipped).
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_mode_refusals(
    c: *const PunktfunkConnection,
    refusals: *mut u32,
) -> PunktfunkStatus {
    conn_out!(c, refusals => c.inner.mode_refusals())
}

/// The decoder needs an IDR; infinite GOP sends none unasked. With a decoder reporting
/// through `punktfunk_connection_recovery_*` the core arms the freeze and sends one ask per
/// 100 ms window. Before the first report, and after a reset, the ask goes at once: throttle.
///
/// # Safety
/// `c` is a valid connection handle.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_request_keyframe(
    c: *const PunktfunkConnection,
) -> PunktfunkStatus {
    with_conn!(c => {
        status_of(c.inner.request_keyframe())
    })
}

/// The device's network path changed: call from the platform's path monitor when an
/// interface comes up, goes down or takes over the default route. The host then follows
/// a roam within a round trip instead of the next keep-alive.
///
/// # Safety
/// `c` is a valid connection handle.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_path_changed(
    c: *const PunktfunkConnection,
) -> PunktfunkStatus {
    with_conn!(c => {
        c.inner.path_changed();
        PunktfunkStatus::Ok
    })
}

/// Ask the host to recover `[first_frame, last_frame]` by RFI (P-frame tagged
/// `USER_FLAG_RECOVERY_ANCHOR`) instead of a full IDR. Throttle; keyframe is the backstop.
///
/// # Safety
/// `c` is a valid connection handle.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_request_rfi(
    c: *const PunktfunkConnection,
    first_frame: u32,
    last_frame: u32,
) -> PunktfunkStatus {
    with_conn!(c => {
        status_of(c.inner.request_rfi(first_frame, last_frame))
    })
}

/// [`punktfunk_connection_recovery_on_decoded`]'s `evidence`: the lane has no parser.
pub const PUNKTFUNK_ANCHOR_EVIDENCE_UNAVAILABLE: u32 = 0;
/// The picture predicts only from references that decoded clean.
pub const PUNKTFUNK_ANCHOR_EVIDENCE_CLEAN: u32 = 1;
/// The picture predicts from a concealed one: its anchor flag does not lift the freeze.
pub const PUNKTFUNK_ANCHOR_EVIDENCE_DAMAGED: u32 = 2;

/// Report one AU before decode, in receive order; a sliced AU once, on its first part. On a
/// gap the core arms the freeze and asks the host for the lost range. `out_admit` false:
/// drop the AU, a straggler a reference decoder rewinds on or a partial a newer frame beat.
/// `out_gap` is the frames lost ahead of it, the `gap` [`punktfunk_au_admission_note`]
/// takes. `complete` false is a partial delivery. `decode_order` is the decoder's count so
/// far, 0 where it numbers none.
///
/// # Safety
/// `c` is a valid connection handle; the out pointers are writable or NULL.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_recovery_on_frame(
    c: *const PunktfunkConnection,
    index: u32,
    complete: bool,
    decode_order: u64,
    out_admit: *mut bool,
    out_gap: *mut u32,
) -> PunktfunkStatus {
    with_conn!(c => {
        let arrival = c.inner.recovery_on_au(index, complete, decode_order);
        // SAFETY: caller out-params, each null or writable for one value.
        unsafe {
            put(out_admit, arrival.admit);
            put(out_gap, arrival.gap);
        }
        PunktfunkStatus::Ok
    })
}

/// Report one decoded picture. `out_hold` true: keep the last good picture on glass
/// instead of this one. `flags` are the AU's wire flags; `keyframe` is the decoder's own
/// IDR bit, false where it flags none; `evidence` is a `PUNKTFUNK_ANCHOR_EVIDENCE_*`;
/// `decode_order` is this picture's decode count from 1, 0 where the decoder numbers none.
/// `out_forgive` true: the freeze lifted on an intra-refresh heal, so a reference-chain
/// ledger forgets its damage marks. An unknown `evidence` returns
/// [`PunktfunkStatus::InvalidArg`].
///
/// # Safety
/// `c` is a valid connection handle; the out pointers are writable or NULL.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_recovery_on_decoded(
    c: *const PunktfunkConnection,
    flags: u32,
    keyframe: bool,
    evidence: u32,
    decode_order: u64,
    out_hold: *mut bool,
    out_forgive: *mut bool,
) -> PunktfunkStatus {
    use punktfunk_core::reanchor::{AnchorEvidence, LocalRecovery};
    with_conn!(c => {
        let evidence = match evidence {
            PUNKTFUNK_ANCHOR_EVIDENCE_UNAVAILABLE => AnchorEvidence::Unavailable,
            PUNKTFUNK_ANCHOR_EVIDENCE_CLEAN => AnchorEvidence::ReferencesClean,
            PUNKTFUNK_ANCHOR_EVIDENCE_DAMAGED => AnchorEvidence::ReferencesDamaged,
            _ => return PunktfunkStatus::InvalidArg,
        };
        let shown = c.inner.recovery_on_decoded(punktfunk_core::client::Decoded {
            flags,
            keyframe,
            evidence,
            local: LocalRecovery::NONE,
            decode_order: (decode_order != 0).then_some(decode_order),
        });
        // SAFETY: caller out-params, each null or writable for one value.
        unsafe {
            put(out_hold, shown.hold);
            put(out_forgive, shown.forgive_chain);
        }
        PunktfunkStatus::Ok
    })
}

/// An AU produced no picture. Three in a row arm the freeze and ask for a keyframe.
///
/// # Safety
/// `c` is a valid connection handle.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_recovery_on_no_output(
    c: *const PunktfunkConnection,
) -> PunktfunkStatus {
    with_conn!(c => {
        c.inner.recovery_on_no_output();
        PunktfunkStatus::Ok
    })
}

/// A loss the frame index cannot show, such as a wedged decoder: arms the freeze and asks
/// for a keyframe.
///
/// # Safety
/// `c` is a valid connection handle.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_recovery_lost(
    c: *const PunktfunkConnection,
) -> PunktfunkStatus {
    with_conn!(c => {
        c.inner.recovery_lost();
        PunktfunkStatus::Ok
    })
}

/// The decoder is gone or parked (a restart, a background drain): drops the freeze.
/// Nothing asks until the next report, which starts a fresh one. Call it while draining
/// AUs undecoded: a freeze nothing reports to asks for a keyframe every half second.
///
/// # Safety
/// `c` is a valid connection handle.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_recovery_reset(
    c: *const PunktfunkConnection,
) -> PunktfunkStatus {
    with_conn!(c => {
        c.inner.recovery_reset();
        PunktfunkStatus::Ok
    })
}

/// Whether an intra-refresh wave heals the decoder in use; `true` until told otherwise.
/// `false` for a decoder the embedder keeps a wave's pictures off: the host then answers a
/// loss it cannot anchor with a keyframe. Say it for each decoder opened.
///
/// # Safety
/// `c` is a valid connection handle.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_set_wave_heals(
    c: *const PunktfunkConnection,
    heals: bool,
) -> PunktfunkStatus {
    with_conn!(c => {
        c.inner.set_wave_heals(heals);
        PunktfunkStatus::Ok
    })
}

/// Unrecoverable reassembler drops. For a client that reports through
/// `punktfunk_connection_recovery_*` the core watches it: a climb past a gap's credit
/// freezes and asks for a keyframe. Writes 0 on NULL.
///
/// # Safety
/// `c` is a valid connection handle; `out` is writable (NULL is skipped).
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_frames_dropped(
    c: *const PunktfunkConnection,
    out: *mut u64,
) -> PunktfunkStatus {
    guard(|| {
        // Write 0 on a NULL connection before the handle check (header contract).
        // SAFETY: the caller passes `out` null or writable for one value.
        unsafe { put(out, 0) };
        // SAFETY: caller handle or null; `as_mut`/`as_ref` never dereference null.
        let c = match unsafe { c.as_ref() } {
            Some(c) => c,
            None => return PunktfunkStatus::NullPointer,
        };
        // SAFETY: the caller passes `out` null or writable for one value.
        unsafe { put(out, c.inner.frames_dropped()) };
        PunktfunkStatus::Ok
    })
}

/// Facts only the embedder knows, for [`punktfunk_connection_hud_text`] and
/// [`punktfunk_connection_hud_panel`]. Zero-init, set `struct_size = sizeof(PunktfunkHudFacts)`,
/// then the fields you mean. Append only; bump ABI.
#[cfg(feature = "quic")]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PunktfunkHudFacts {
    /// `sizeof(PunktfunkHudFacts)` as this caller was compiled.
    pub struct_size: u32,
    /// The displayed stamps are true on-glass instants.
    pub on_glass: bool,
    /// Take the measured OS present floor off the Advanced end-to-end and display too (the
    /// Apple clients set it on every OS but macOS). Standard always leaves it out.
    pub shave_os_floor: bool,
    /// Decoded audio queued ahead of the speaker, ms, for an embedder that plays audio itself.
    /// `0` keeps the core's reading.
    pub audio_buffer_ms: u32,
    /// Where that buffer puts audio against the picture, ms; positive = audio behind.
    pub av_offset_ms: i32,
    /// NUL-terminated preset name, or null.
    pub preset: *const c_char,
    /// Embedder-only Advanced Detailed lines, `<role>\t<text>\n` each, or null.
    pub extras: *const c_char,
    /// The decoded picture's size, `0` = not known. A picture smaller than the mode is named
    /// beside the size the host renders.
    pub picture_width: u32,
    pub picture_height: u32,
}

#[cfg(all(feature = "quic", target_pointer_width = "64"))]
const _: () = assert!(core::mem::size_of::<PunktfunkHudFacts>() == 40);

/// The embedder's facts applied to a drained window.
///
/// # Safety
/// `facts` is null or points to at least its declared `struct_size` bytes, and its strings are
/// NUL-terminated or null.
#[cfg(feature = "quic")]
unsafe fn hud_with_facts(
    mut s: punktfunk_core::hud::StatsSnapshot,
    facts: *const PunktfunkHudFacts,
) -> Result<punktfunk_core::hud::StatsSnapshot, PunktfunkStatus> {
    if facts.is_null() {
        return Ok(s);
    }
    // SAFETY: `addr_of!` does not form a `&`; a shorter layout is rejected before the full read.
    let declared = unsafe { std::ptr::addr_of!((*facts).struct_size).read_unaligned() } as usize;
    if declared < std::mem::size_of::<PunktfunkHudFacts>() {
        return Err(PunktfunkStatus::InvalidArg);
    }
    // SAFETY: non-null, and `struct_size` covers this type. Fields are read one at a time and
    // the bools as bytes, so a binding that stores 2 cannot produce an invalid `bool`.
    let (on_glass, shave_os_floor, audio_buffer_ms, av_offset_ms, preset, extras, picture) = unsafe {
        use std::ptr::addr_of;
        (
            addr_of!((*facts).on_glass).cast::<u8>().read_unaligned() != 0,
            addr_of!((*facts).shave_os_floor)
                .cast::<u8>()
                .read_unaligned()
                != 0,
            addr_of!((*facts).audio_buffer_ms).read_unaligned(),
            addr_of!((*facts).av_offset_ms).read_unaligned(),
            addr_of!((*facts).preset).read_unaligned(),
            addr_of!((*facts).extras).read_unaligned(),
            (
                addr_of!((*facts).picture_width).read_unaligned(),
                addr_of!((*facts).picture_height).read_unaligned(),
            ),
        )
    };
    s.on_glass = on_glass;
    s.shave_os_floor = shave_os_floor;
    s.picture = Some(picture).filter(|&(w, h)| w > 0 && h > 0);
    if audio_buffer_ms > 0 {
        s.audio_buffer_ms = audio_buffer_ms;
        s.av_offset_ms = av_offset_ms;
    }
    // SAFETY: caller strings, NUL-terminated or null, borrowed for this call.
    let preset = unsafe { opt_cstr(preset) }.map_err(|()| PunktfunkStatus::InvalidArg)?;
    s.preset = preset.filter(|p| !p.is_empty()).map(str::to_owned);
    // SAFETY: as above.
    let extras = unsafe { opt_cstr(extras) }.map_err(|()| PunktfunkStatus::InvalidArg)?;
    s.extras
        .extend(extras.unwrap_or_default().lines().filter_map(|line| {
            let (code, text) = line.split_once('\t')?;
            Some(punktfunk_core::hud::Extra {
                text: text.to_owned(),
                tier: punktfunk_core::hud::StatsVerbosity::Detailed,
                advanced_only: true,
                role: punktfunk_core::hud::Role::from_code(code.parse().ok()?),
            })
        }));
    Ok(s)
}

/// Stats overlay: one frame left the decoder. `pts_ns` is its capture stamp; `received_ns` (the
/// AU's reassembly stamp) and `decoded_ns` are client `CLOCK_REALTIME`. A zero `received_ns`
/// counts the frame without a decode sample.
///
/// # Safety
/// `c` is a valid connection handle.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_hud_decoded(
    c: *const PunktfunkConnection,
    pts_ns: u64,
    received_ns: u64,
    decoded_ns: u64,
) -> PunktfunkStatus {
    with_conn!(c => {
        let hud = c.inner.hud();
        hud.note_decoded(pts_ns, decoded_ns);
        if received_ns > 0 && decoded_ns >= received_ns {
            hud.note_decode_us((decoded_ns - received_ns) / 1000, false);
        }
        PunktfunkStatus::Ok
    })
}

/// Stats overlay: one frame reached the screen at `displayed_ns`, client `CLOCK_REALTIME`.
///
/// # Safety
/// `c` is a valid connection handle.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_hud_displayed(
    c: *const PunktfunkConnection,
    pts_ns: u64,
    decoded_ns: u64,
    displayed_ns: u64,
) -> PunktfunkStatus {
    with_conn!(c => {
        c.inner
            .hud()
            .note_displayed(pts_ns, decoded_ns, 0, displayed_ns);
        PunktfunkStatus::Ok
    })
}

/// Stats overlay: Moonlight's frame queue delay and rendering time for one shown frame, client
/// `CLOCK_REALTIME`: the decoder returned at `returned_ns`, rendering started at `started_ns` and
/// the present call returned at `presented_ns`. Standard reads these as its display time.
///
/// # Safety
/// `c` is a valid connection handle.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_hud_rendered(
    c: *const PunktfunkConnection,
    returned_ns: u64,
    started_ns: u64,
    presented_ns: u64,
) -> PunktfunkStatus {
    with_conn!(c => {
        c.inner
            .hud()
            .note_moonlight_render(returned_ns, started_ns, presented_ns);
        PunktfunkStatus::Ok
    })
}

/// Stats overlay: one sample of the OS present pipeline's depth, ns: how far ahead of glass the
/// compositor takes a frame. Standard leaves it out of display; Advanced too when the facts ask.
///
/// # Safety
/// `c` is a valid connection handle.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_hud_os_floor(
    c: *const PunktfunkConnection,
    floor_ns: u64,
) -> PunktfunkStatus {
    with_conn!(c => {
        c.inner.hud().note_os_floor_us(floor_ns / 1000);
        PunktfunkStatus::Ok
    })
}

/// Stats overlay: the charge of the device this client runs on, for every window closed from now
/// on. `on_power` = external power feeds it, also when it is full. A negative `percent` = it has
/// no battery. The core decides when the figure shows.
///
/// # Safety
/// `c` is a valid connection handle.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_hud_battery(
    c: *const PunktfunkConnection,
    percent: i32,
    on_power: bool,
) -> PunktfunkStatus {
    with_conn!(c => {
        let battery = (percent >= 0).then_some(punktfunk_core::hud::Battery {
            percent: percent.min(100) as u8,
            charging: on_power,
        });
        c.inner.hud().set_battery(battery);
        PunktfunkStatus::Ok
    })
}

/// Close the stats overlay's window, about once a second. [`punktfunk_connection_hud_text`] and
/// [`punktfunk_connection_hud_panel`] read what this kept, as often as the tier changes.
///
/// # Safety
/// `c` is a valid connection handle.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_hud_drain(
    c: *const PunktfunkConnection,
) -> PunktfunkStatus {
    with_conn!(c => {
        *lock_recover(&c.hud_snap) = c.inner.hud_snapshot();
        PunktfunkStatus::Ok
    })
}

/// Writes the last drained window, with `facts` applied, as `show` words it. The out-params are
/// [`punktfunk_connection_hud_text`]'s.
///
/// # Safety
/// `facts` is null or valid per [`PunktfunkHudFacts`]; `out` is null or writable for `cap` bytes;
/// `needed` is null or writable.
#[cfg(feature = "quic")]
unsafe fn write_hud(
    c: &PunktfunkConnection,
    facts: *const PunktfunkHudFacts,
    out: *mut c_char,
    cap: usize,
    needed: *mut usize,
    show: impl FnOnce(&punktfunk_core::hud::StatsSnapshot) -> String,
) -> PunktfunkStatus {
    let snap = lock_recover(&c.hud_snap).clone();
    // SAFETY: the caller's `facts` contract, checked inside.
    let snap = match unsafe { hud_with_facts(snap, facts) } {
        Ok(s) => s,
        Err(status) => return status,
    };
    let text = show(&snap);
    // SAFETY: the caller passes `needed` null or writable for one value.
    unsafe { put(needed, text.len() + 1) };
    // SAFETY: `out` is null or writable for `cap` bytes, per this function's contract.
    if !unsafe { write_cstr(out, cap, &text) } {
        return PunktfunkStatus::InvalidArg;
    }
    PunktfunkStatus::Ok
}

/// The last drained window as overlay lines, `<role>\t<text>\n` each (role 0 primary, 1 detail,
/// 2 muted, 3 warning), NUL-terminated into `out`. `tier` is 0 off to 3 detailed; `advanced`
/// picks the Advanced vocabulary; `facts` may be null. When `cap` is too small nothing is
/// written and the status is `InvalidArg`; `*needed` (when non-null) always holds the size.
///
/// # Safety
/// `c` is a valid connection handle; `out` is writable for `cap` bytes; `facts` is null or
/// valid per [`PunktfunkHudFacts`]; `needed` is null or writable.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_hud_text(
    c: *const PunktfunkConnection,
    tier: u32,
    advanced: bool,
    facts: *const PunktfunkHudFacts,
    out: *mut c_char,
    cap: usize,
    needed: *mut usize,
) -> PunktfunkStatus {
    use punktfunk_core::hud;
    with_conn!(c => {
        let tier = hud::StatsVerbosity::from_index(tier);
        let show = |s: &hud::StatsSnapshot| hud::encode_lines(&hud::format(s, tier, advanced));
        // SAFETY: this function's contract is `write_hud`'s.
        unsafe { write_hud(c, facts, out, cap, needed, show) }
    })
}

/// The last drained window as the structured overlay, with the minute before it in its charts:
/// one record per line, a tag and its tab-separated fields. The format is the comment of
/// `hud::encode_panel` in the core. Takes and answers what [`punktfunk_connection_hud_text`]
/// does and closes no window, so one drain serves both. Empty at Off and before the first drain.
///
/// # Safety
/// As [`punktfunk_connection_hud_text`].
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_hud_panel(
    c: *const PunktfunkConnection,
    tier: u32,
    advanced: bool,
    facts: *const PunktfunkHudFacts,
    out: *mut c_char,
    cap: usize,
    needed: *mut usize,
) -> PunktfunkStatus {
    use punktfunk_core::hud;
    with_conn!(c => {
        let show = |s: &hud::StatsSnapshot| {
            let history = c.inner.hud().history();
            hud_panel(s, &history, hud::StatsVerbosity::from_index(tier), advanced)
        };
        // SAFETY: this function's contract is `write_hud`'s.
        unsafe { write_hud(c, facts, out, cap, needed, show) }
    })
}

/// [`punktfunk_connection_hud_panel`]'s text. Empty where there is no panel.
#[cfg(feature = "quic")]
fn hud_panel(
    s: &punktfunk_core::hud::StatsSnapshot,
    history: &punktfunk_core::hud::History,
    tier: punktfunk_core::hud::StatsVerbosity,
    advanced: bool,
) -> String {
    if history.samples().len() == 0 {
        return String::new();
    }
    punktfunk_core::hud::panel(s, history, tier, advanced)
        .map(|p| punktfunk_core::hud::encode_panel(&p))
        .unwrap_or_default()
}

/// Decode-stage latency in µs: AU leave [`next_au`] to decoded output. Include
/// decoder-input backlog; exclude vsync wait. Feeds Automatic bitrate. Skip if
/// [`punktfunk_connection_wants_decode_latency`] is false.
///
/// # Safety
/// `c` is a valid connection handle.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_report_decode_us(
    c: *const PunktfunkConnection,
    us: u32,
) -> PunktfunkStatus {
    with_conn!(c => {
        c.inner.report_decode_us(us);
        PunktfunkStatus::Ok
    })
}

/// The decoder gave the picture of frame `frame_index` (`PunktfunkFrame::frame_index`) back at
/// `decoded_ns`, client `CLOCK_REALTIME`: the stamp [`punktfunk_connection_hud_decoded`] takes.
/// Goes into the frame report the host's Automatic bitrate reads. Call it once per picture, from
/// any thread, whatever [`punktfunk_connection_wants_decode_latency`] says. A decoder that cannot
/// name the picture's frame calls nothing. A time more than a second old is not reported.
///
/// # Safety
/// `c` is a valid connection handle.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_report_picture_out(
    c: *const PunktfunkConnection,
    frame_index: u32,
    decoded_ns: u64,
) -> PunktfunkStatus {
    with_conn!(c => {
        c.inner.report_picture_out(frame_index, decoded_ns);
        PunktfunkStatus::Ok
    })
}

/// Whether [`punktfunk_connection_report_decode_us`] is worth calling: writes true
/// only when Automatic bitrate is armed (non-PyroWave). Skip the per-frame
/// measurement otherwise. Constant for the session. Writes false on a NULL connection.
///
/// # Safety
/// `c` is a valid connection handle; `out` is writable (NULL is skipped).
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_wants_decode_latency(
    c: *const PunktfunkConnection,
    out: *mut bool,
) -> PunktfunkStatus {
    guard(|| {
        // Write false on a NULL connection before the handle check (uninitialized is not a bool).
        // SAFETY: the caller passes `out` null or writable for one value.
        unsafe { put(out, false) };
        // SAFETY: caller handle or null; `as_mut`/`as_ref` never dereference null.
        let c = match unsafe { c.as_ref() } {
            Some(c) => c,
            None => return PunktfunkStatus::NullPointer,
        };
        // SAFETY: the caller passes `out` null or writable for one value.
        unsafe { put(out, c.inner.wants_decode_latency()) };
        PunktfunkStatus::Ok
    })
}

/// Speed-test measurement from [`punktfunk_connection_probe_result`]. `done` is 0
/// until the host's end-of-burst report, then 1. `throughput_kbps` is delivered
/// wire throughput; `loss_pct` is link loss; `host_drop_pct` is send-buffer drop
/// (raise `net.core.wmem_max`). Measured separately so a host that can't keep up
/// reads differently from a lossy link.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PunktfunkProbeResult {
    /// 1 once the host's end-of-burst report arrived (measurement final); else 0 (partial).
    pub done: u8,
    /// Delivered wire bytes (header + shard) / packets the client received during the burst.
    pub recv_bytes: u64,
    pub recv_packets: u32,
    /// Application goodput bytes / access units the host offered.
    pub host_bytes: u64,
    pub host_packets: u32,
    /// Throughput denominator, ms: client-measured burst receive interval, live
    /// while bursting and final once `done`; host send-window duration when fewer
    /// than two probe packets arrived. Host duration alone overstates throughput —
    /// its window closes while the bottleneck queue is still draining.
    pub elapsed_ms: u32,
    /// Delivered wire throughput = `recv_bytes * 8 / elapsed_ms` (kilobits/second).
    pub throughput_kbps: u32,
    /// Link loss `(wire_packets_sent − recv_packets) / wire_packets_sent` as a percentage.
    pub loss_pct: f32,
    /// Host-side send-buffer drop `send_dropped / (wire_packets_sent + send_dropped)`, percent.
    pub host_drop_pct: f32,
    /// Wire packets the host put on the link, and the ones its send buffer dropped.
    pub wire_packets_sent: u32,
    pub send_dropped: u32,
    /// Probe inter-arrival gap, µs, to a tenth of a millisecond: median and 99th percentile.
    /// Their difference is the path's jitter.
    pub gap_p50_us: u32,
    pub gap_p99_us: u32,
    /// Probe packets that arrived behind a later one.
    pub reorders: u32,
}

/// Start a bandwidth speed test: host bursts filler at `target_kbps` goodput for
/// `duration_ms` (clamped ≤ 10 Gbps / ≤ 5 s) beside the video. Non-blocking —
/// poll [`punktfunk_connection_probe_result`] until `done` is 1. Starting a probe
/// resets any prior measurement.
///
/// # Safety
/// `c` is a valid connection handle.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_speed_test(
    c: *const PunktfunkConnection,
    target_kbps: u32,
    duration_ms: u32,
) -> PunktfunkStatus {
    with_conn!(c => {
        status_of(c.inner.request_probe(target_kbps, duration_ms))
    })
}

/// Read the current speed-test measurement into `*out` (partial until `out->done == 1`).
/// Safe to poll after [`punktfunk_connection_speed_test`]; before any probe it reports zeros.
///
/// # Safety
/// `c` is a valid connection handle; `out` is writable for one `PunktfunkProbeResult`
/// (NULL is an error).
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_probe_result(
    c: *const PunktfunkConnection,
    out: *mut PunktfunkProbeResult,
) -> PunktfunkStatus {
    with_conn!(c => {
        if out.is_null() {
            return PunktfunkStatus::NullPointer;
        }
        let o = c.inner.probe_result();
        // SAFETY: `out` is a caller-owned `#[repr(C)]` slot, written once by value.
        unsafe {
            *out = PunktfunkProbeResult {
                done: o.done as u8,
                recv_bytes: o.recv_bytes,
                recv_packets: o.recv_packets,
                host_bytes: o.host_bytes,
                host_packets: o.host_packets,
                elapsed_ms: o.elapsed_ms,
                throughput_kbps: o.throughput_kbps,
                loss_pct: o.loss_pct,
                host_drop_pct: o.host_drop_pct,
                wire_packets_sent: o.wire_packets_sent,
                send_dropped: o.send_dropped,
                gap_p50_us: o.gap_p50_us,
                gap_p99_us: o.gap_p99_us,
                reorders: o.reorders,
            };
        }
        PunktfunkStatus::Ok
    })
}

/// One finding of the network check: the id names the text the app shows
/// ([`punktfunk_core::client::health::FindingId`] as a byte), `numbers` are its figures.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PunktfunkHealthFinding {
    pub id: u8,
    pub severity: u8,
    pub numbers: [u32; 3],
}

/// Most findings one report carries; the rules can produce seven.
pub const PUNKTFUNK_HEALTH_FINDINGS_MAX: usize = 8;

/// The network check's report ([`punktfunk_core::client::health::HealthReport`]), flat.
/// `has_clean` 0 = a host without a ramp (no loss figure is honest); a leg or fact that was
/// not sampled reads `0`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct PunktfunkHealthReport {
    pub ceiling_kbps: u32,
    pub wall: u8,
    pub has_clean: u8,
    pub clean_rate_kbps: u32,
    pub clean_loss_pct: f32,
    pub clean_jitter_us: u32,
    pub client_iface_kind: u8,
    pub client_link_mbps: u32,
    pub client_rcvbuf_kb: u32,
    pub host_iface_kind: u8,
    pub host_link_mbps: u32,
    pub host_sndbuf_kb: u32,
    /// Loss of the bursts leg and the capped leg, percent; `n_legs` says how many ran.
    pub n_legs: u8,
    pub leg_loss_pct: [f32; 2],
    pub n_findings: u8,
    pub findings: [PunktfunkHealthFinding; PUNKTFUNK_HEALTH_FINDINGS_MAX],
}

/// Run the network check over this connection and write its report into `*out`. Blocking
/// for several seconds, longer on a lossy link — call it off the main thread. The connection
/// should have been dialled for probes only (`delivery_flags` `2`). Errors: `Unsupported`
/// when the host declined, `Timeout` when a round never reported.
///
/// # Safety
/// `c` is a valid connection handle; `out` is writable for one `PunktfunkHealthReport`
/// (NULL is an error).
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_network_check(
    c: *const PunktfunkConnection,
    out: *mut PunktfunkHealthReport,
) -> PunktfunkStatus {
    use punktfunk_core::client::health::{self, LegShape, SpeedError};
    with_conn!(c => {
        if out.is_null() {
            return PunktfunkStatus::NullPointer;
        }
        let r = match health::health_check(&c.inner, |_| {}) {
            Ok(r) => r,
            Err(SpeedError::Request(e)) => return status_of(Err::<(), _>(e)),
            Err(SpeedError::Declined) => return PunktfunkStatus::Unsupported,
            Err(SpeedError::Timeout) => return PunktfunkStatus::Timeout,
        };
        let mut rep = PunktfunkHealthReport {
            ceiling_kbps: r.speed.ceiling_kbps,
            wall: r.speed.wall as u8,
            client_iface_kind: r.client.link.kind,
            client_link_mbps: r.client.link.mbps,
            client_rcvbuf_kb: r.client.rcvbuf_kb,
            host_iface_kind: r.host.iface_kind,
            host_link_mbps: r.host.link_mbps,
            host_sndbuf_kb: r.host.sndbuf_kb,
            ..Default::default()
        };
        if let Some(cl) = r.speed.clean {
            rep.has_clean = 1;
            rep.clean_rate_kbps = cl.rate_kbps;
            rep.clean_loss_pct = cl.loss_pct;
            rep.clean_jitter_us = cl.jitter_us;
        }
        for leg in &r.legs {
            let slot = match leg.shape {
                LegShape::FrameBursts => 0,
                LegShape::Capped => 1,
            };
            rep.leg_loss_pct[slot] = leg.outcome.loss_pct;
            rep.n_legs = rep.n_legs.max(slot as u8 + 1);
        }
        for (slot, f) in r.findings.iter().take(PUNKTFUNK_HEALTH_FINDINGS_MAX).enumerate() {
            rep.findings[slot] = PunktfunkHealthFinding {
                id: f.id as u8,
                severity: f.severity as u8,
                numbers: f.numbers,
            };
            rep.n_findings = slot as u8 + 1;
        }
        // SAFETY: `out` is a caller-owned `#[repr(C)]` slot, written once by value.
        unsafe { *out = rep };
        PunktfunkStatus::Ok
    })
}

/// Signal a deliberate quit (user stop, not a network drop) before closing: the
/// connection closes with [`QUIT_CLOSE_CODE`] instead of 0, so the host skips the
/// keep-alive linger. Call before [`punktfunk_connection_close`] on a user disconnect;
/// a plain close leaves the linger intact. NULL is a no-op.
///
/// # Safety
/// `c` was returned by [`punktfunk_connect`] and remains valid until `punktfunk_connection_close`.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_disconnect_quit(c: *mut PunktfunkConnection) {
    guard_void(|| {
        // SAFETY: caller handle or null; `as_mut`/`as_ref` never dereference null.
        if let Some(c) = unsafe { c.as_ref() } {
            c.inner.disconnect_quit();
        }
    });
}

/// Close the connection and free the handle (joins the internal threads). NULL is a no-op.
///
/// # Safety
/// `c` was returned by [`punktfunk_connect`] and is not used after this call.
#[cfg(feature = "quic")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn punktfunk_connection_close(c: *mut PunktfunkConnection) {
    guard_void(|| {
        if !c.is_null() {
            // SAFETY: pointers are caller-supplied and null-checked on this path.
            drop(unsafe { Box::from_raw(c) });
        }
    });
}

#[cfg(all(test, feature = "quic"))]
mod tests {
    use super::*;

    /// The facts land on the snapshot; a short `struct_size` is a status, not a read.
    #[cfg(feature = "quic")]
    #[test]
    fn hud_facts_apply_to_a_drained_window() {
        let preset = std::ffi::CString::new("Work").unwrap();
        let extras =
            std::ffi::CString::new("2\tlink latency ask 1.00\nno tab\n3\tclock\n").unwrap();
        // SAFETY: an all-zero struct is a valid value (null pointers, zero scalars).
        let mut f: PunktfunkHudFacts = unsafe { std::mem::zeroed() };
        f.struct_size = std::mem::size_of::<PunktfunkHudFacts>() as u32;
        f.on_glass = true;
        f.shave_os_floor = true;
        f.audio_buffer_ms = 28;
        f.av_offset_ms = -3;
        f.preset = preset.as_ptr();
        f.extras = extras.as_ptr();
        (f.picture_width, f.picture_height) = (1920, 1080);
        // SAFETY: `f` and its strings outlive the call.
        let s = unsafe { hud_with_facts(Default::default(), &f) }.unwrap();
        assert!(s.on_glass && s.shave_os_floor);
        assert_eq!((s.audio_buffer_ms, s.av_offset_ms), (28, -3));
        assert_eq!(s.picture, Some((1920, 1080)));
        assert_eq!(s.preset.as_deref(), Some("Work"));
        assert_eq!(s.extras.len(), 2);
        assert_eq!(s.extras[1].role, punktfunk_core::hud::Role::Warn);
        assert!(s.extras.iter().all(|e| e.advanced_only));
        f.picture_height = 0;
        // SAFETY: as above.
        let unsized_picture = unsafe { hud_with_facts(Default::default(), &f) };
        assert_eq!(unsized_picture.unwrap().picture, None);
        f.struct_size = 8;
        // SAFETY: as above; the short size is the documented rejected case.
        let short = unsafe { hud_with_facts(Default::default(), &f) };
        assert_eq!(short.unwrap_err(), PunktfunkStatus::InvalidArg);
        // SAFETY: null facts are the documented no-op.
        assert!(unsafe { hud_with_facts(Default::default(), std::ptr::null()) }.is_ok());

        // A non-C binding may store 2 in a bool byte; that reads as true, not as UB (Miri).
        f.struct_size = std::mem::size_of::<PunktfunkHudFacts>() as u32;
        let mut bytes = [0u8; std::mem::size_of::<PunktfunkHudFacts>()];
        // SAFETY: a byte copy of an initialised `f` into a buffer of the same size.
        unsafe {
            std::ptr::copy_nonoverlapping(
                (&raw const f).cast::<u8>(),
                bytes.as_mut_ptr(),
                bytes.len(),
            )
        };
        bytes[std::mem::offset_of!(PunktfunkHudFacts, on_glass)] = 2;
        // SAFETY: `bytes` holds `struct_size` readable bytes; the strings outlive the call.
        let s = unsafe { hud_with_facts(Default::default(), bytes.as_ptr().cast()) }.unwrap();
        assert!(s.on_glass);
    }

    /// Before the first drain there is no panel, rather than one of zeroes.
    #[cfg(feature = "quic")]
    #[test]
    fn a_panel_needs_a_drained_window() {
        use punktfunk_core::hud::{Counters, Stats, StatsVerbosity as Tier};
        let stats = Stats::new(Default::default());
        let empty = Default::default();
        assert_eq!(hud_panel(&empty, &stats.history(), Tier::Normal, false), "");
        let window = stats.drain(&Counters::default());
        let panel = |tier| hud_panel(&window, &stats.history(), tier, false);
        assert!(panel(Tier::Normal).starts_with("grid\n"));
        assert!(panel(Tier::Compact).starts_with("chip\n"));
        assert_eq!(panel(Tier::Off), "");
    }

    #[cfg(feature = "quic")]
    #[test]
    fn hud_calls_report_a_null_connection() {
        let null = std::ptr::null();
        let mut buf = [0 as std::os::raw::c_char; 8];
        // SAFETY: null handles are the documented reported-not-UB case.
        let statuses = unsafe {
            [
                punktfunk_connection_hud_decoded(null, 1, 1, 2),
                punktfunk_connection_hud_displayed(null, 1, 2, 3),
                punktfunk_connection_hud_os_floor(null, 1),
                punktfunk_connection_hud_battery(null, 50, false),
                punktfunk_connection_hud_drain(null),
                punktfunk_connection_hud_panel(
                    null,
                    3,
                    true,
                    std::ptr::null(),
                    buf.as_mut_ptr(),
                    buf.len(),
                    std::ptr::null_mut(),
                ),
                punktfunk_connection_hud_text(
                    null,
                    3,
                    true,
                    std::ptr::null(),
                    buf.as_mut_ptr(),
                    buf.len(),
                    std::ptr::null_mut(),
                ),
            ]
        };
        assert!(statuses.iter().all(|s| *s == PunktfunkStatus::NullPointer));
    }

    /// A null connection is a status, and the out-params keep what the caller put there.
    #[cfg(feature = "quic")]
    #[test]
    fn recovery_calls_report_a_null_connection() {
        let null = std::ptr::null();
        let (mut admit, mut gap, mut hold) = (true, 7u32, true);
        // SAFETY: null handles are the documented reported-not-UB case; the outs are live.
        let statuses = unsafe {
            [
                punktfunk_connection_recovery_on_frame(null, 1, true, 0, &mut admit, &mut gap),
                punktfunk_connection_recovery_on_decoded(
                    null,
                    0,
                    false,
                    PUNKTFUNK_ANCHOR_EVIDENCE_UNAVAILABLE,
                    0,
                    &mut hold,
                    std::ptr::null_mut(),
                ),
                punktfunk_connection_recovery_on_no_output(null),
                punktfunk_connection_recovery_lost(null),
                punktfunk_connection_recovery_reset(null),
            ]
        };
        assert!(statuses.iter().all(|s| *s == PunktfunkStatus::NullPointer));
        assert_eq!((admit, gap, hold), (true, 7, true));
    }
}
