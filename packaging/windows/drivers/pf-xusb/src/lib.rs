//! punktfunk virtual Xbox 360 XUSB companion — a UMDF2 driver presenting the XUSB device
//! interface, so classic XInput reads the pad with no kernel bus driver.
//!
//! xinput1_4.dll enumerates `GUID_DEVINTERFACE_XUSB`, opens the Nth instance (the player slot)
//! and polls it with buffered IOCTLs. They are answered from the controller state the host
//! publishes into a shared section; a game's rumble (SET_STATE) goes back the same way. Byte
//! formats are the xusb22 wire layout.
//!
//! The host channel is the sealed pad channel (design/gamepad-channel-sealing.md): the section
//! (`pf_driver_proto::gamepad::XusbShm`) is unnamed, reached only through a handle the host
//! duplicated into this WUDFHost, bootstrapped over the `Global\pfxusb-boot-<i>` mailbox. Its
//! unsafe surface lives in `pf_umdf_util`, so the only `unsafe` here is WDF FFI.
//!
//! A periodic WDF timer owns the channel pump (adoption, re-delivery, host-gone), so the IOCTL
//! path reads the cached view and never opens the mailbox per poll. A `WAIT_FOR_INPUT` is
//! answered as it arrives when its handle has not seen the current packet, and parked otherwise.
//! Parked waits complete when the packet moves, checked on a 2 ms high-resolution ticker, since
//! WUDFHost runs a WDF timer at its 15.6 ms system tick.

#![allow(non_snake_case, non_upper_case_globals, clippy::missing_safety_doc)]

use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};
use pf_driver_proto::gamepad::XusbShm;
use pf_umdf_util::channel::{ChannelClient, ChannelConfig};
use pf_umdf_util::section::MappedView;
use pf_umdf_util::skeleton::{self, STATUS_INVALID_DEVICE_REQUEST, STATUS_SUCCESS};
use pf_umdf_util::ticker::Ticker;
use pf_umdf_util::wdf::{self, Request};
use pf_umdf_util::{dbglog, nt_success};
use wdk_sys::{
    GUID, NTSTATUS, PCUNICODE_STRING, PDRIVER_OBJECT, PWDFDEVICE_INIT, ULONG,
    WDF_FILEOBJECT_CONFIG, WDF_NO_OBJECT_ATTRIBUTES, WDF_PNPPOWER_EVENT_CALLBACKS, WDFDEVICE,
    WDFDRIVER, WDFFILEOBJECT, WDFQUEUE, WDFQUEUE__, WDFREQUEST, WDFTIMER,
    call_unsafe_wdf_function_binding,
};

// GUID_DEVINTERFACE_XUSB {EC87F1E3-C13B-4100-B5F7-8B84D54260CB} — what xinput1_4 enumerates + opens.
const GUID_DEVINTERFACE_XUSB: GUID = GUID {
    Data1: 0xEC87_F1E3,
    Data2: 0xC13B,
    Data3: 0x4100,
    Data4: [0xB5, 0xF7, 0x8B, 0x84, 0xD5, 0x42, 0x60, 0xCB],
};

// ---- XUSB IOCTLs (METHOD_BUFFERED) ----
const IOCTL_XUSB_GET_INFORMATION: u32 = 0x8000_6000;
const IOCTL_XUSB_GET_CAPABILITIES: u32 = 0x8000_E004;
const IOCTL_XUSB_GET_LED_STATE: u32 = 0x8000_E008;
const IOCTL_XUSB_GET_STATE: u32 = 0x8000_E00C;
const IOCTL_XUSB_SET_STATE: u32 = 0x8000_A010;
const IOCTL_XUSB_WAIT_GUIDE_BUTTON: u32 = 0x8000_E014;
const IOCTL_XUSB_GET_BATTERY_INFORMATION: u32 = 0x8000_E018;
const IOCTL_XUSB_POWER_DOWN: u32 = 0x8000_A01C;
const IOCTL_XUSB_GET_XINPUT_MANAGEMENT_DRIVER: u32 = 0x8000_6380;
const IOCTL_XUSB_WAIT_FOR_INPUT: u32 = 0x8000_E3AC;
const IOCTL_XUSB_GET_INFORMATION_EX: u32 = 0x8000_E3FC;

/// Our own private IOCTL (NOT part of xusb22): answer the host's **channel proof** — which process
/// is serving this devnode — so the host learns its duplication target from the device stack instead
/// of from the LocalService-writable bootstrap mailbox (see the channel-proof note in
/// `pf_driver_proto::gamepad` for why that distinction is the whole security property). Any
/// local caller may ask; the answer is a pid, the pad index and two protocol constants, none of
/// them secret, and it is only worth anything to a process that can already duplicate handles
/// into us.
const IOCTL_PF_GET_CHANNEL_PROOF: u32 = pf_driver_proto::gamepad::IOCTL_PF_GET_CHANNEL_PROOF;

// Xbox 360 wired identity (what GET_INFORMATION reports); XInputSetState reaches the driver at
// 0x0103.
const XUSB_VID: u16 = 0x045E;
const XUSB_PID: u16 = 0x028E;
const XUSB_VERSION: u16 = 0x0103;

/// Manual queue holding parked [`IOCTL_XUSB_WAIT_FOR_INPUT`] requests; [`release_parked`]
/// completes them when the host publishes a new packet.
static WAIT_QUEUE: AtomicPtr<WDFQUEUE__> = AtomicPtr::new(core::ptr::null_mut());
/// The `dwPacketNumber` the parked waits were last released at, read without [`RELEASE`] by the
/// ticker's check. Only a moved packet releases them: an async wait completed unconditionally
/// would spin its caller at the check rate.
static WAIT_LAST_PACKET: AtomicU32 = AtomicU32::new(0);
/// One release at a time (the ticker, the WDF timer and a wait's arrival all release), and the
/// packet each reader's handle was last answered with.
static RELEASE: std::sync::Mutex<Answered> = std::sync::Mutex::new(Answered::new());
/// Open reader handles [`Answered`] remembers. A pad's readers (WGI, GameInput, Steam and the
/// session's apps) are a handful; past this many, readers between waits would evict each other
/// and be answered again and again while the packet stands still.
const HANDLES: usize = 64;
/// The edge check's period: a Sony pad's report period is 4 ms, and a wired 360 pad's 8 ms.
const TICK: std::time::Duration = std::time::Duration::from_millis(2);
/// Runs [`release_waiters`] every [`TICK`] while the device is started.
static TICKER: std::sync::Mutex<Option<Ticker>> = std::sync::Mutex::new(None);
// ---- the sealed host channel: layouts + offsets from pf_driver_proto (drift = compile error) ----
const SHM_MAGIC: u32 = pf_driver_proto::gamepad::XUSB_MAGIC; // "PFXU"
const SHM_SIZE: usize = core::mem::size_of::<XusbShm>();
const GAMEPAD_PROTO_VERSION: u32 = pf_driver_proto::gamepad::GAMEPAD_PROTO_VERSION;

// XusbShm field offsets (host writes state, we answer XInput; we write rumble + health marks).
const OFF_PACKET: usize = core::mem::offset_of!(XusbShm, packet);
const OFF_BUTTONS: usize = core::mem::offset_of!(XusbShm, buttons);
const OFF_LT: usize = core::mem::offset_of!(XusbShm, left_trigger);
const OFF_RT: usize = core::mem::offset_of!(XusbShm, right_trigger);
const OFF_LX: usize = core::mem::offset_of!(XusbShm, thumb_lx);
const OFF_LY: usize = core::mem::offset_of!(XusbShm, thumb_ly);
const OFF_RX: usize = core::mem::offset_of!(XusbShm, thumb_rx);
const OFF_RY: usize = core::mem::offset_of!(XusbShm, thumb_ry);
const OFF_RUMBLE_SEQ: usize = core::mem::offset_of!(XusbShm, rumble_seq);
const OFF_RUMBLE_LARGE: usize = core::mem::offset_of!(XusbShm, rumble_large);
const OFF_RUMBLE_SMALL: usize = core::mem::offset_of!(XusbShm, rumble_small);
const OFF_DRIVER_PROTO: usize = core::mem::offset_of!(XusbShm, driver_proto);
const OFF_DRIVER_HEARTBEAT: usize = core::mem::offset_of!(XusbShm, driver_heartbeat);
const OFF_PAD_INDEX: usize = core::mem::offset_of!(XusbShm, pad_index);

/// The sealed-channel client (per-pad: `ProcessSharingDisabled` gives each pad its own WUDFHost, so
/// this static is per-pad). All shared-memory access + the bootstrap handshake live in `pf_umdf_util`.
static CHANNEL: ChannelClient = ChannelClient::new();

/// Host liveness as observed by the timer's last pump: the mailbox-name existence IS the signal
/// (`pf_umdf_util::channel`). The IOCTL path consults this instead of pumping, so a vanished host
/// still reads as a neutral pad within one timer tick (≤8 ms).
static HOST_LIVE: AtomicBool = AtomicBool::new(false);

/// This pad's channel config (magic/size/pad_index offset + our logger).
fn channel_cfg() -> ChannelConfig {
    ChannelConfig {
        tag: "pf-xusb",
        boot_name_prefix: "Global\\pfxusb-boot-",
        data_magic: SHM_MAGIC,
        data_size: SHM_SIZE,
        min_data_size: SHM_SIZE, // layout never grew — no fallback size
        pad_index_off: OFF_PAD_INDEX,
        log,
    }
}

// The bring-up file log. OPT-IN — debug builds, or the `PFXUSB_DEBUG_LOG` env var — so a RELEASE
// driver never writes the file and never traps into the debugger. Path, sink and the gate live
// in `pf_umdf_util::log`, one copy for every driver.
pf_umdf_util::file_log!("pfxusb-driver.log", "PFXUSB_DEBUG_LOG");

#[unsafe(export_name = "DriverEntry")]
pub unsafe extern "system" fn driver_entry(
    driver: PDRIVER_OBJECT,
    registry_path: PCUNICODE_STRING,
) -> NTSTATUS {
    log("[pf-xusb] DriverEntry");
    // SAFETY: `driver`/`registry_path` are the loader's DriverEntry arguments.
    unsafe { skeleton::driver_create(driver, registry_path, Some(evt_device_add)) }
}

extern "C" fn evt_device_add(_driver: WDFDRIVER, mut device_init: PWDFDEVICE_INIT) -> NTSTATUS {
    log("[pf-xusb] EvtDeviceAdd");

    // The ticker starts once the device is up and is joined at removal, before its queue goes.
    let mut pnp = WDF_PNPPOWER_EVENT_CALLBACKS {
        Size: core::mem::size_of::<WDF_PNPPOWER_EVENT_CALLBACKS>() as ULONG,
        EvtDeviceSelfManagedIoInit: Some(evt_self_managed_io_init),
        EvtDeviceSelfManagedIoCleanup: Some(evt_self_managed_io_cleanup),
        ..Default::default()
    };
    // SAFETY: device_init is the framework's live init struct, not yet consumed by WdfDeviceCreate.
    unsafe {
        call_unsafe_wdf_function_binding!(
            WdfDeviceInitSetPnpPowerEventCallbacks,
            device_init,
            &mut pnp
        )
    };

    // A closing reader handle leaves the wait table (`evt_file_cleanup`).
    let mut files = WDF_FILEOBJECT_CONFIG {
        Size: core::mem::size_of::<WDF_FILEOBJECT_CONFIG>() as ULONG,
        EvtFileCleanup: Some(evt_file_cleanup),
        AutoForwardCleanupClose: wdk_sys::_WDF_TRI_STATE::WdfUseDefault,
        FileObjectClass: wdk_sys::_WDF_FILEOBJECT_CLASS::WdfFileObjectWdfCannotUseFsContexts,
        ..Default::default()
    };
    // SAFETY: as above; `files` is valid for the call.
    unsafe {
        call_unsafe_wdf_function_binding!(
            WdfDeviceInitSetFileObjectConfig,
            device_init,
            &mut files,
            WDF_NO_OBJECT_ATTRIBUTES
        )
    };

    let mut device: WDFDEVICE = core::ptr::null_mut();
    // SAFETY: `device_init` is the framework-provided init; attributes null; `device` receives it.
    let st = unsafe {
        call_unsafe_wdf_function_binding!(
            WdfDeviceCreate,
            &mut device_init,
            WDF_NO_OBJECT_ATTRIBUTES,
            &mut device
        )
    };
    if !nt_success(st) {
        dbglog!("[pf-xusb] WdfDeviceCreate failed 0x{:08x}", st as u32);
        return st;
    }

    // SAFETY: `device` is the live device just created — the exact contract `query_location_index`
    // requires.
    let idx = unsafe { wdf::query_location_index(device) };
    CHANNEL.set_index(idx);
    dbglog!("[pf-xusb] shm index = {idx}");

    // Register the XUSB device interface (no reference string) — what xinput1_4 enumerates + opens.
    // SAFETY: `device` is live; the GUID is a static; null reference string.
    let st = unsafe {
        call_unsafe_wdf_function_binding!(
            WdfDeviceCreateDeviceInterface,
            device,
            &GUID_DEVINTERFACE_XUSB,
            core::ptr::null()
        )
    };
    if !nt_success(st) {
        dbglog!(
            "[pf-xusb] WdfDeviceCreateDeviceInterface failed 0x{:08x}",
            st as u32
        );
        return st;
    }

    // Default parallel queue: all the XUSB IOCTLs land here.
    // SAFETY: `device` is the live device just created.
    if let Err(st) = unsafe { skeleton::create_default_queue(device, Some(evt_io_device_control)) }
    {
        dbglog!("[pf-xusb] WdfIoQueueCreate failed 0x{:08x}", st as u32);
        return st;
    }

    // Manual queue for the ASYNC input wait (`IOCTL_XUSB_WAIT_FOR_INPUT`), see `release_waiters`.
    // Classic XInput falls back to GET_STATE polling when it is declined; WGI and GameInput read
    // the pad through these waits.
    // SAFETY: `device` is the live device just created.
    let wait_queue = match unsafe { skeleton::create_manual_queue(device) } {
        Ok(q) => q,
        Err(st) => {
            dbglog!("[pf-xusb] wait WdfIoQueueCreate failed 0x{:08x}", st as u32);
            return st;
        }
    };
    WAIT_QUEUE.store(wait_queue, Ordering::SeqCst);

    // Periodic sealed-channel tick, parented to the manual queue it drains: WDF deletes the timer
    // before that queue. The only mailbox pump (adoption, re-delivery, host-gone), so the IOCTL
    // path never re-opens the mailbox and nothing outlives the device to stamp a later mailbox.
    // SAFETY: `wait_queue` is the live manual queue just created.
    let timer = unsafe { skeleton::create_periodic_timer(wait_queue.cast(), Some(evt_timer), 8) };
    if let Err(st) = timer {
        dbglog!("[pf-xusb] WdfTimerCreate failed 0x{:08x}", st as u32);
        return st;
    }

    log("[pf-xusb] device ready (XUSB interface registered)");
    STATUS_SUCCESS
}

/// Starts the edge-check ticker. A ticker that does not start leaves the 8 ms timer's check.
extern "C" fn evt_self_managed_io_init(_device: WDFDEVICE) -> NTSTATUS {
    let ticker = Ticker::spawn("pf-xusb-tick", TICK, release_waiters);
    if ticker.is_none() {
        dbglog!("[pf-xusb] tick thread did not start - waits follow the 8 ms timer");
    }
    *TICKER.lock().unwrap_or_else(|e| e.into_inner()) = ticker;
    STATUS_SUCCESS
}

/// Joins the ticker before the framework deletes the manual queue it completes waits on.
extern "C" fn evt_self_managed_io_cleanup(_device: WDFDEVICE) {
    let ticker = TICKER.lock().unwrap_or_else(|e| e.into_inner()).take();
    drop(ticker);
}

/// One sealed-channel tick: pump the bootstrap mailbox (adopt a delivery / detect host-gone) and
/// refresh [`HOST_LIVE`]. This is the ONLY steady-state pump — the IOCTL path reads the cached
/// view. All safe; the channel state machine lives in pf_umdf_util. It also releases waiters,
/// for a ticker that did not start.
extern "C" fn evt_timer(_timer: WDFTIMER) {
    let live = CHANNEL.pump(&channel_cfg()).is_some();
    HOST_LIVE.store(live, Ordering::Relaxed);
    release_waiters();
}

/// The packet each open reader handle (its `WDFFILEOBJECT`) was last answered with, least
/// recent first. A wait is answered at once only with a packet its own handle has not seen, so a
/// reader that parks late never loses the packet a faster one took. A handle's entry goes when
/// it closes ([`evt_file_cleanup`]). A handle forgotten past [`HANDLES`] costs one extra answer.
struct Answered(Vec<(usize, u32)>);

impl Answered {
    const fn new() -> Self {
        Self(Vec::new())
    }

    /// Whether `handle` has not been answered with `packet`.
    fn owes(&self, handle: usize, packet: u32) -> bool {
        self.0
            .iter()
            .find(|(h, _)| *h == handle)
            .is_none_or(|&(_, last)| last != packet)
    }

    /// Records the answer. Past [`HANDLES`] the least recent handle is forgotten.
    fn answer(&mut self, handle: usize, packet: u32) {
        self.forget(handle);
        if self.0.len() == HANDLES {
            self.0.remove(0);
        }
        self.0.push((handle, packet));
    }

    fn forget(&mut self, handle: usize) {
        self.0.retain(|(h, _)| *h != handle);
    }
}

/// A reader handle is closing: its [`Answered`] entry goes, so the table holds open handles.
extern "C" fn evt_file_cleanup(file_object: WDFFILEOBJECT) {
    RELEASE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .forget(file_object as usize);
}

/// The ticker's and the timer's check: [`release_parked`] once the packet moved.
fn release_waiters() {
    if read_state(CHANNEL.data()).0 == WAIT_LAST_PACKET.load(Ordering::Relaxed) {
        return;
    }
    let wq: WDFQUEUE = WAIT_QUEUE.load(Ordering::SeqCst);
    if wq.is_null() {
        return;
    }
    release_parked(wq, &mut RELEASE.lock().unwrap_or_else(|e| e.into_inner()));
}

/// Under [`RELEASE`]: on a new `dwPacketNumber`, answers every parked wait with it, since each
/// client (WGI, GameInput, Steam) parks its own. Returns the packet. The lock keeps the edge from
/// moving back to an older packet.
fn release_parked(wq: WDFQUEUE, answered: &mut Answered) -> u32 {
    let data = CHANNEL.data();
    let (packet, ..) = read_state(data);
    if packet == WAIT_LAST_PACKET.load(Ordering::Relaxed) {
        return packet;
    }
    let state = build_wait_state(data);
    #[expect(
        clippy::unnecessary_safety_comment,
        reason = "the block is the `while let` scrutinee"
    )]
    // SAFETY: `wq` is the live manual queue created in EvtDeviceAdd — the contract
    // `retrieve_next_request` requires. `None` simply means nobody is waiting.
    while let Some(request) = unsafe { wdf::retrieve_next_request(wq) } {
        answered.answer(request.file_object() as usize, packet);
        let st = request.copy_to_output(&state);
        request.complete(st);
    }
    WAIT_LAST_PACKET.store(packet, Ordering::Relaxed);
    packet
}

/// A wait's arrival: parked when its handle has seen the current packet, else returned with its
/// answer for the caller to complete once [`RELEASE`] is let go. A failed park is returned with
/// its error.
fn park_or_answer(wq: WDFQUEUE, request: Request) -> Option<(Request, NTSTATUS)> {
    let mut answered = RELEASE.lock().unwrap_or_else(|e| e.into_inner());
    let packet = release_parked(wq, &mut answered);
    let handle = request.file_object() as usize;
    if !answered.owes(handle, packet) {
        // SAFETY: `wq` is the live manual queue created in EvtDeviceAdd; `request` is this
        // dispatch's request and is consumed by the forward.
        return unsafe { request.forward_to_queue(wq) }.err();
    }
    answered.answer(handle, packet);
    let st = request.copy_to_output(&build_wait_state(CHANNEL.data()));
    Some((request, st))
}

/// The `GET_STATE` bytes plus the two WGI's XUSB parser gates on: `[2] = 3` (resumed; until one
/// arrives WGI drops vibration) and `[10] = 0x14` (payload marker; zero skips the reading).
/// Layout from HIDMaestro's decomp of `XusbDevice::ProcessInput`.
fn build_wait_state(data: Option<&MappedView>) -> [u8; 29] {
    let mut s = build_get_state(data);
    s[2] = 0x03;
    s[10] = 0x14;
    s
}

/// The current controller state from the attached DATA section (zeros / neutral when unattached).
/// Returns `(dwPacketNumber, wButtons, lt, rt, lx, ly, rx, ry)`.
fn read_state(data: Option<&MappedView>) -> (u32, u16, u8, u8, i16, i16, i16, i16) {
    match data {
        Some(v) => (
            v.read_u32(OFF_PACKET),
            v.read_u16(OFF_BUTTONS),
            v.read_u8(OFF_LT),
            v.read_u8(OFF_RT),
            v.read_i16(OFF_LX),
            v.read_i16(OFF_LY),
            v.read_i16(OFF_RX),
            v.read_i16(OFF_RY),
        ),
        None => (0, 0, 0, 0, 0, 0, 0, 0),
    }
}

/// Stamp the driver health marks the host watches: `driver_proto` (the attach signal, idempotent)
/// and `driver_heartbeat` (+1). Called once the channel attaches and on every serviced IOCTL, so the
/// host can tell "driver bound and alive" apart from "driver package missing/failed to bind" and see
/// the game-visible polling path advance.
fn touch_driver_marks(data: &MappedView) {
    let _marks = SECTION_PUBLISH
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    data.write_u32(OFF_DRIVER_PROTO, GAMEPAD_PROTO_VERSION);
    let hb = data.read_u32(OFF_DRIVER_HEARTBEAT).wrapping_add(1);
    data.write_u32(OFF_DRIVER_HEARTBEAT, hb);
}

/// Publish a game's rumble (from SET_STATE) into the DATA section for the host to forward.
///
/// Serialized by [`SECTION_PUBLISH`], because IOCTLs arrive concurrently: each call bumps
/// `rumble_seq` exactly once. The host treats an unchanged seq as "nothing new", so a lost bump
/// skips a level. A skipped **stop** is the one that hurts: the pad keeps buzzing until the
/// host's ~2.5 s idle force-off (`RUMBLE_IDLE_TIMEOUT`) notices the game went quiet.
///
/// The seq store is Release: the host loads it with Acquire to order its read of the motor bytes
/// ("the driver bumps `rumble_seq` AFTER writing the rumble bytes", `gamepad_windows.rs`). A
/// plain write gives that Acquire nothing to pair with, so the host could read a fresh seq
/// against stale motor levels on a weakly-ordered core.
fn publish_rumble(data: Option<&MappedView>, large: u8, small: u8) {
    let Some(v) = data else { return };
    let _publish = SECTION_PUBLISH
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    v.write_u8(OFF_RUMBLE_LARGE, large);
    v.write_u8(OFF_RUMBLE_SMALL, small);
    let seq = v.read_u32(OFF_RUMBLE_SEQ).wrapping_add(1);
    v.store_u32(OFF_RUMBLE_SEQ, seq, Ordering::Release);
}

/// Serializes the section's read-modify-write publishes ([`publish_rumble`], [`touch_driver_marks`])
/// against each other. One lock rather than one per field: they are all short byte writes into the
/// same mapped view, and the contention is nil compared to the IOCTL round trip that reaches them.
///
/// Poison-tolerant deliberately — poison is sticky, so bailing out on it would silently stop
/// forwarding rumble for the rest of the process. The protected state is bytes in a shared section,
/// not an invariant a panic elsewhere could have violated.
static SECTION_PUBLISH: std::sync::Mutex<()> = std::sync::Mutex::new(());

// Build the 29-byte GET_STATE buffer (the layout xinput1_4 parses).
fn build_get_state(data: Option<&MappedView>) -> [u8; 29] {
    let (packet, buttons, lt, rt, lx, ly, rx, ry) = read_state(data);
    let mut s = [0u8; 29];
    s[0..2].copy_from_slice(&XUSB_VERSION.to_le_bytes());
    s[2] = 0x01; // device count
    s[5..9].copy_from_slice(&packet.to_le_bytes());
    s[0x0B..0x0D].copy_from_slice(&buttons.to_le_bytes());
    s[0x0D] = lt;
    s[0x0E] = rt;
    s[0x0F..0x11].copy_from_slice(&lx.to_le_bytes());
    s[0x11..0x13].copy_from_slice(&ly.to_le_bytes());
    s[0x13..0x15].copy_from_slice(&rx.to_le_bytes());
    s[0x15..0x17].copy_from_slice(&ry.to_le_bytes());
    s
}

// GET_INFORMATION: 12 bytes — version, device count, VID/PID. Marks the slot connected.
fn build_information() -> [u8; 12] {
    let mut info = [0u8; 12];
    info[0..2].copy_from_slice(&XUSB_VERSION.to_le_bytes());
    info[2] = 0x01; // one device/port
    info[8..10].copy_from_slice(&XUSB_VID.to_le_bytes());
    info[10..12].copy_from_slice(&XUSB_PID.to_le_bytes());
    info
}

// GET_CAPABILITIES V1 (24 bytes): Type=0x03 SubType=0x01 (gamepad), button/stick masks, motor max
// = 0xFFFF (advertise rumble). The V2 (36-byte) form prepends a 16-byte header when WGI asks for 36.
#[rustfmt::skip]
const CAPS_V1: [u8; 24] = [
    0x03, 0x01, 0x00, 0x01, 0xFF, 0xF7, 0xFF, 0xFF,
    0xC0, 0xFF, 0xC0, 0xFF, 0xC0, 0xFF, 0xC0, 0xFF,
    0xFF, 0xFF, 0xFF, 0xFF, 0x00, 0x00, 0xFF, 0xFF,
];

fn build_caps_v2() -> [u8; 36] {
    let mut c = [0u8; 36];
    c[0..6].copy_from_slice(&[0x03, 0x01, 0x01, 0x01, 0x0C, 0x00]);
    c[6..8].copy_from_slice(&XUSB_VID.to_le_bytes());
    c[8..10].copy_from_slice(&XUSB_PID.to_le_bytes());
    c[10..16].copy_from_slice(&[0x10, 0x01, 0x00, 0xFA, 0x34, 0x22]);
    c[16..36].copy_from_slice(&CAPS_V1[4..24]); // the XINPUT_CAPABILITIES struct body
    c
}

extern "C" fn evt_io_device_control(
    _queue: WDFQUEUE,
    request: WDFREQUEST,
    output_len: usize,
    input_len: usize,
    ioctl: ULONG,
) {
    // SAFETY: `request` is the live request for THIS EvtIoDeviceControl invocation — exactly the
    // contract `Request::new` requires. From here everything is safe (the token owns completion).
    let request = unsafe { Request::new(request) };

    // The CACHED data view, gated on the timer's host-liveness read: the periodic timer owns the
    // pump (adoption, re-delivery, host-gone), so a poll never opens the mailbox, and a vanished
    // host reads as a neutral pad within one 8 ms tick. The heartbeat mark still advances per
    // serviced IOCTL: the host sees the GAME-visible polling path move, not the timer.
    let data = if HOST_LIVE.load(Ordering::Relaxed) {
        CHANNEL.data()
    } else {
        None
    };
    if let Some(v) = data {
        touch_driver_marks(v);
    }

    let status: NTSTATUS = match ioctl {
        IOCTL_XUSB_GET_INFORMATION => request.copy_to_output(&build_information()),
        IOCTL_XUSB_GET_INFORMATION_EX => {
            let mut ex = [0u8; 64];
            ex[0..2].copy_from_slice(&XUSB_VERSION.to_le_bytes());
            ex[2] = 0x01;
            ex[3] = 0x01;
            ex[8..10].copy_from_slice(&XUSB_VID.to_le_bytes());
            ex[10..12].copy_from_slice(&XUSB_PID.to_le_bytes());
            let n = output_len.min(64);
            request.copy_to_output(&ex[..n])
        }
        IOCTL_XUSB_GET_CAPABILITIES => {
            if output_len >= 36 {
                request.copy_to_output(&build_caps_v2())
            } else {
                request.copy_to_output(&CAPS_V1)
            }
        }
        IOCTL_XUSB_GET_STATE => request.copy_to_output(&build_get_state(data)),
        // The channel proof — deliberately answered from THIS process's own identity, never from
        // anything a caller supplied, so the only way to make this devnode name a process is to BE
        // the driver bound to it.
        IOCTL_PF_GET_CHANNEL_PROOF => {
            let proof =
                pf_driver_proto::gamepad::ChannelProof::new(CHANNEL.index(), std::process::id());
            request.copy_to_output(&proof.to_bytes())
        }
        IOCTL_XUSB_GET_LED_STATE => request.copy_to_output(&[0x00, 0x00, 0x06]),
        IOCTL_XUSB_GET_BATTERY_INFORMATION => request.copy_to_output(&[0x00, 0x01, 0x03, 0x00]),
        IOCTL_XUSB_SET_STATE => on_set_state(&request, data),
        IOCTL_XUSB_POWER_DOWN | IOCTL_XUSB_GET_XINPUT_MANAGEMENT_DRIVER => STATUS_SUCCESS,
        // The async input wait (`park_or_answer`). WGI and GameInput poll this way and will not
        // admit a device that refuses it. Classic `xinput1_4` polls GET_STATE instead.
        IOCTL_XUSB_WAIT_FOR_INPUT => {
            let wq: WDFQUEUE = WAIT_QUEUE.load(Ordering::SeqCst);
            if wq.is_null() {
                STATUS_INVALID_DEVICE_REQUEST
            } else {
                if let Some((request, st)) = park_or_answer(wq, request) {
                    request.complete(st);
                }
                return;
            }
        }
        // Declined: the guide-button wait has no state of ours to signal on.
        IOCTL_XUSB_WAIT_GUIDE_BUTTON => STATUS_INVALID_DEVICE_REQUEST,
        other => {
            dbglog!("[pf-xusb] unhandled IOCTL 0x{other:08x} in={input_len} out={output_len}");
            STATUS_INVALID_DEVICE_REQUEST
        }
    };
    request.complete(status);
}

// SET_STATE: the rumble packet. Classic xusb22 layout is small; the motor bytes sit near the end.
// We publish a best-effort (large = byte 2, small = byte 3 for the 5-byte form) and log the raw bytes
// so the exact offsets can be confirmed against a real pad.
fn on_set_state(request: &Request, data: Option<&MappedView>) -> NTSTATUS {
    if let Ok((bytes, len)) = request.input_bytes(8)
        && len >= 2
    {
        dbglog!(
            "[pf-xusb] SET_STATE len={len} data: {}",
            pf_umdf_util::hid::hex_dump(&bytes, bytes.len())
        );
        // Observed 5-byte form {00, led, largeMotor, smallMotor, subcmd}: subcmd 0x02 = rumble
        // (large/low-freq at [2], small/high-freq at [3]); 0x01 = player-LED set (ignored).
        // 4-byte = raw XINPUT_VIBRATION → the two motor hi bytes.
        if len >= 5 && bytes[4] == 0x02 {
            publish_rumble(data, bytes[2], bytes[3]);
        } else if len == 4 {
            publish_rumble(data, bytes[1], bytes[3]);
        }
    }
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Steam and GameInput were both answered with packet 7. Packet 8 lands while both are
    /// between waits, and GameInput's next wait takes it first: Steam's wait still gets it.
    #[test]
    fn a_reader_that_parks_late_still_gets_the_packet() {
        let (steam, game_input) = (0x1000, 0x2000);
        let mut answered = Answered::new();
        answered.answer(steam, 7);
        answered.answer(game_input, 7);
        assert!(answered.owes(game_input, 8));
        answered.answer(game_input, 8);
        assert!(answered.owes(steam, 8), "Steam has not seen packet 8");
        answered.answer(steam, 8);
        assert!(
            !answered.owes(steam, 8),
            "an unchanged packet parks the wait"
        );
        assert!(!answered.owes(game_input, 8));
    }

    /// Nine readers answered with one packet all park while it stands still: none evicts
    /// another into an answer at once, which would repeat around the ring.
    #[test]
    fn nine_readers_of_a_still_packet_all_park() {
        let mut answered = Answered::new();
        for reader in 0..9 {
            assert!(answered.owes(reader, 3));
            answered.answer(reader, 3);
        }
        assert!((0..9).all(|reader| !answered.owes(reader, 3)));
    }

    #[test]
    fn a_closed_handle_is_answered_again() {
        let mut answered = Answered::new();
        answered.answer(0x1000, 3);
        answered.forget(0x1000);
        assert!(answered.owes(0x1000, 3));
        assert!(answered.0.is_empty());
    }

    #[test]
    fn the_least_recent_handle_is_forgotten() {
        let mut answered = Answered::new();
        for handle in 0..=HANDLES {
            answered.answer(handle, 1);
        }
        assert_eq!(answered.0.len(), HANDLES);
        assert!(answered.owes(0, 1), "a forgotten handle is answered again");
        assert!(!answered.owes(HANDLES, 1));
    }
}
