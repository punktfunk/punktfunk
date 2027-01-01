//! Virtual Steam Deck or wired Steam Controller over USB/IP (`vhci_hcd`).
//!
//! Three interfaces (mouse 0, keyboard 1, controller 2) so Steam Input promotes
//! the pad — a UHID one reports `Interface: -1` and never is. Unlike
//! [`super::steam_gadget`] (`raw_gadget` + `dummy_hcd`) this uses in-tree
//! `vhci_hcd` through [`super::usbip::attach_device`].
//!
//! Descriptors and the `0x83`/`0xAE` feature contract live in
//! [`super::steam_proto`]. Only interface 2 takes input reports from the pad; the
//! mouse and keyboard stay silent. Callers degrade to UHID on failure.

use super::steam_proto::{
    deck_report, deck_serial, feature_reply, neutral_deck_report, neutral_sc_report,
    parse_steam_output, sc_mirror_reply, sc_serial, SteamFeedback, SteamModel, SteamState,
    DECK_REPORT_PERIOD, RDESC_DECK_CTRL, RDESC_DECK_KBD, RDESC_DECK_MOUSE, RDESC_SC_CTRL,
};
use super::triton_proto::Sc2Identity;
use super::usbip::{attach_device, boxed, ep, hid_class_descriptor, UsbipAttachment};
use super::usbip_relay::{one_report, Hello, Output, Outputs, Served, UsbKind};
use anyhow::Result;
use std::any::Any;
use std::sync::{Arc, Mutex};
use usbip_sim::{
    Direction, SetupPacket, UsbDevice, UsbEndpoint, UsbInterface, UsbInterfaceHandler, UsbSpeed,
    Version,
};

pub(crate) const STEAM_VENDOR: u16 = 0x28DE;
pub(crate) const STEAMDECK_PRODUCT: u16 = 0x1205;
pub(crate) const STEAMCTRL_PRODUCT: u16 = 0x1102;
/// The controller interface: the only one that takes input reports.
const CONTROLLER: u8 = 2;

fn ctrl_rdesc(model: SteamModel) -> &'static [u8] {
    match model {
        SteamModel::Deck => RDESC_DECK_CTRL,
        SteamModel::Controller => RDESC_SC_CTRL,
    }
}

/// Interface 2 (vendor HID). Steam Input filters on this layout; idle mouse/kbd
/// on 0/1 stay silent.
#[derive(Debug)]
struct ControllerHandler {
    model: SteamModel,
    report: Arc<Mutex<[u8; 64]>>,
    /// Reports sent, a Deck's frame number.
    frame: u32,
    /// A Steam Controller's last report sent. Its readers add a fixed step to their motion clock
    /// per report, so each goes out once.
    sent: Option<[u8; 64]>,
    out: Outputs,
    /// Last SET_REPORT, command byte first; the next GET_REPORT answers it.
    last_set: Vec<u8>,
    serial: String,
    /// A captured Steam Controller's own replies, answered before the canned ones.
    identity: Option<Arc<Sc2Identity>>,
}

impl ControllerHandler {
    /// The GET_REPORT answer to `last_set`, command byte first.
    fn feature_get(&self) -> [u8; 64] {
        match self.model {
            SteamModel::Deck => feature_reply(&self.last_set, &self.serial),
            SteamModel::Controller => sc_mirror_reply(
                |asked| self.identity.as_ref().and_then(|i| i.reply(asked)),
                &self.last_set,
                &self.serial,
            ),
        }
    }
}

impl UsbInterfaceHandler for ControllerHandler {
    fn get_class_specific_descriptor(&self) -> Vec<u8> {
        hid_class_descriptor(0x0110, 33, ctrl_rdesc(self.model).len())
    }
    fn handle_urb(
        &mut self,
        _interface: &UsbInterface,
        ep: UsbEndpoint,
        _len: u32,
        setup: SetupPacket,
        req: &[u8],
    ) -> std::io::Result<Vec<u8>> {
        if ep.is_ep0() {
            Ok(match (setup.request_type, setup.request) {
                // GET_DESCRIPTOR report (wValue hi = 0x22).
                (0x81, 0x06) if (setup.value >> 8) == 0x22 => ctrl_rdesc(self.model).to_vec(),
                (0xA1, 0x01) => self.feature_get().to_vec(),
                (0x21, 0x09) => {
                    self.last_set = req.to_vec();
                    self.out.report(CONTROLLER, Some(setup.value), req);
                    vec![]
                }
                (0x21, 0x0A) | (0x21, 0x0B) => vec![], // SET_IDLE / SET_PROTOCOL
                _ => vec![],
            })
        } else if let Direction::In = ep.direction() {
            let mut r = *self.report.lock().unwrap_or_else(|e| e.into_inner());
            match self.model {
                // Numbers every report it sends, repeats of a held state included.
                SteamModel::Deck => {
                    self.frame = self.frame.wrapping_add(1);
                    r[4..8].copy_from_slice(&self.frame.to_le_bytes());
                }
                // Each report carries its number already: the host's, or the physical pad's.
                SteamModel::Controller if self.sent.replace(r) == Some(r) => {
                    return Err(std::io::ErrorKind::WouldBlock.into());
                }
                SteamModel::Controller => {}
            }
            Ok(r.to_vec())
        } else {
            Ok(vec![])
        }
    }
    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
}

/// Mouse/keyboard: report descriptor only. A poll waits, as on a pad that emulates neither.
#[derive(Debug)]
struct IdleHidHandler {
    report_desc: Vec<u8>,
}
impl UsbInterfaceHandler for IdleHidHandler {
    fn get_class_specific_descriptor(&self) -> Vec<u8> {
        hid_class_descriptor(0x0110, 0, self.report_desc.len())
    }
    fn handle_urb(
        &mut self,
        _i: &UsbInterface,
        ep: UsbEndpoint,
        _l: u32,
        setup: SetupPacket,
        _req: &[u8],
    ) -> std::io::Result<Vec<u8>> {
        if ep.is_ep0() && setup.request == 0x06 && (setup.value >> 8) == 0x22 {
            Ok(self.report_desc.clone())
        } else if !ep.is_ep0() {
            Err(std::io::ErrorKind::WouldBlock.into())
        } else {
            Ok(vec![])
        }
    }
    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
}

/// Three-interface Deck or Steam Controller streaming `report`; Steam's writes go to `out`.
/// A captured Steam Controller's `identity` gives the pad its own serial.
///
/// The Deck is what a physical one is, less its firmware's serial port: a full-speed device
/// polled every 1 ms that has a report every [`DECK_REPORT_PERIOD`]. SDL and `hid-steam` add that
/// period to their motion clock per report they read, so another rate turns their gyro at the
/// wrong speed. The Steam Controller's reports come at that period from the host, or as its
/// physical pad sent them.
fn build_device(
    index: u8,
    model: SteamModel,
    report: &Arc<Mutex<[u8; 64]>>,
    out: Outputs,
    identity: Option<&Arc<Sc2Identity>>,
) -> UsbDevice {
    let (product, name, canned) = match model {
        SteamModel::Deck => (STEAMDECK_PRODUCT, "Steam Controller", deck_serial(index)),
        SteamModel::Controller => (STEAMCTRL_PRODUCT, "Wired Controller", sc_serial(index)),
    };
    let serial = identity.and_then(|i| i.serial.clone()).unwrap_or(canned);
    let mut dev = UsbDevice::new(0); // one device per server, so the default bus_id stands
    dev.vendor_id = STEAM_VENDOR;
    dev.product_id = product;
    dev.usb_version = Version::from(0x0200u16);
    dev.device_bcd = Version::from(0x0300u16); // match the gadget's bcdDevice
    dev.set_manufacturer_name("Valve Software");
    dev.set_product_name(name);
    dev.set_serial_number(&serial);
    dev.speed = UsbSpeed::Full as u32;
    dev.configuration_max_power = 250; // 500 mA in 2 mA units
    if model == SteamModel::Deck {
        dev.set_configuration_name("Full-Speed");
        dev.interrupt_report_period = Some(DECK_REPORT_PERIOD);
    }
    dev.with_interface(
        0x03,
        0x00,
        0x02,
        None,
        vec![ep(0x81, 0x03, 8, 1)],
        boxed(IdleHidHandler {
            report_desc: RDESC_DECK_MOUSE.to_vec(),
        }),
    )
    .with_interface(
        0x03,
        0x01,
        0x01,
        None,
        vec![ep(0x82, 0x03, 8, 1)],
        boxed(IdleHidHandler {
            report_desc: RDESC_DECK_KBD.to_vec(),
        }),
    )
    .with_interface(
        0x03,
        0x00,
        0x00,
        None,
        vec![ep(0x83, 0x03, 64, 1)],
        boxed(ControllerHandler {
            model,
            report: report.clone(),
            frame: 0,
            sent: None,
            out,
            last_set: vec![],
            serial,
            identity: identity.cloned(),
        }),
    )
}

/// The server's half: the device, and the pad's 64-byte reports into interface 2 only.
pub(crate) fn served(
    index: u8,
    model: SteamModel,
    identity: Option<Arc<Sc2Identity>>,
    out: Outputs,
) -> Served {
    let rest = match model {
        SteamModel::Deck => neutral_deck_report(),
        SteamModel::Controller => neutral_sc_report(),
    };
    let report = Arc::new(Mutex::new(rest));
    Served {
        device: build_device(index, model, &report, out, identity.as_ref()),
        input: one_report(report, CONTROLLER, None),
    }
}

/// What Steam wrote, parsed: the Deck's rumble and trackpad haptics; a Steam Controller's
/// writes for its pad.
fn feedback(model: SteamModel, outputs: Vec<Output>) -> SteamFeedback {
    let mut fb = SteamFeedback::default();
    for output in outputs {
        let Output::Report {
            iface: CONTROLLER,
            set: Some(_),
            data,
        } = output
        else {
            continue;
        };
        match model {
            SteamModel::Deck => {
                // `parse_steam_output` expects `[report-id(0), cmd, …]`; EP0 OUT data is `[cmd, …]`.
                fb.merge(parse_steam_output(&[&[0][..], &data].concat()));
            }
            SteamModel::Controller => fb.forward_sc_set(&data),
        }
    }
    fb
}

/// Virtual Deck or Steam Controller on `vhci_hcd`. Drop detaches the port and stops the server.
pub struct SteamUsbip {
    model: SteamModel,
    attach: UsbipAttachment,
}

impl SteamUsbip {
    /// Attach a virtual Deck. `index` varies only the serial.
    pub fn open(index: u8) -> Result<SteamUsbip> {
        Self::attach(index, SteamModel::Deck, None)
    }

    /// Attach a virtual wired Steam Controller, as `identity` when its client sent one.
    pub fn open_controller(index: u8, identity: Option<Arc<Sc2Identity>>) -> Result<SteamUsbip> {
        Self::attach(index, SteamModel::Controller, identity)
    }

    fn attach(
        index: u8,
        model: SteamModel,
        identity: Option<Arc<Sc2Identity>>,
    ) -> Result<SteamUsbip> {
        let (kind, label) = match model {
            SteamModel::Deck => (UsbKind::SteamDeck, "Steam Deck"),
            SteamModel::Controller => (UsbKind::SteamController, "Steam Controller"),
        };
        let hello = Hello {
            kind,
            index,
            slot: 0,
            seat: 0,
            identity: identity.map(|i| i.blob()).unwrap_or_default(),
            gamepad_only: false,
        };
        let attach = attach_device(hello, None, &format!("virtual {label} {index}"))?;
        Ok(SteamUsbip { model, attach })
    }

    /// The Deck streams `st` from now on.
    pub fn write_state(&mut self, st: &SteamState) {
        self.write_report(deck_report(st));
    }

    /// The frame the controller interface streams from now on.
    pub fn write_report(&mut self, r: [u8; 64]) {
        self.attach.input(CONTROLLER, &r);
    }

    pub fn service(&mut self) -> SteamFeedback {
        feedback(self.model, self.attach.outputs())
    }

    /// `false` once the device is gone under the pad.
    pub fn alive(&self) -> bool {
        self.attach.alive()
    }
}

/// Default on. `PUNKTFUNK_STEAM_USBIP=0` skips usbip; `open` still degrades if `vhci_hcd` is missing.
pub fn usbip_preferred() -> bool {
    pf_host_config::env_on("PUNKTFUNK_STEAM_USBIP") != Some(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_sysfs::{input_devices, wait_input_gone};
    use crate::usbip::ensure_modules;
    use std::os::fd::AsFd;
    use std::time::{Duration, Instant};

    use crate::usbip_relay::{drain, test_relay, Incoming};

    /// A seat's vhci port binds only listed devices.
    #[test]
    fn both_pads_are_listed_devices() {
        for model in [SteamModel::Deck, SteamModel::Controller] {
            let dev = served(0, model, None, test_relay().0).device;
            assert!(crate::usbip::EMULATED.contains(&(dev.vendor_id, dev.product_id)));
        }
    }

    const EP0: UsbEndpoint = UsbEndpoint {
        address: 0,
        attributes: 0,
        max_packet_size: 64,
        interval: 0,
    };

    /// SET then GET on the controller interface, as hidraw's feature ioctls arrive.
    fn exchange(dev: &UsbDevice, set: &[u8]) -> Vec<u8> {
        let iface = dev.interfaces[2].clone();
        let mut handler = iface.handler.lock().unwrap();
        let mut setup = SetupPacket {
            request_type: 0x21,
            request: 0x09,
            value: 0x0300,
            index: 2,
            length: set.len() as u16,
        };
        handler.handle_urb(&iface, EP0, 0, setup, set).unwrap();
        (setup.request_type, setup.request) = (0xA1, 0x01);
        handler.handle_urb(&iface, EP0, 64, setup, &[]).unwrap()
    }

    /// The wired Steam Controller is the Deck's layout under its own ids: Steam's settings and
    /// haptics come back for the physical pad, lizard mode does not, and the pad answers the
    /// query dance from its canned table.
    #[test]
    fn a_steam_controller_forwards_writes_and_answers_queries() {
        let (out, pad) = test_relay();
        let dev = served(1, SteamModel::Controller, None, out).device;
        assert_eq!((dev.vendor_id, dev.product_id), (0x28DE, 0x1102));
        assert_eq!(dev.interfaces.len(), 3);

        assert_eq!(exchange(&dev, &[0x83])[..2], [0x83, 35]);
        let serial = exchange(&dev, &[0xAE, 0x15, 0x01]);
        assert_eq!(&serial[3..15], sc_serial(1).as_bytes());
        exchange(&dev, &[0x8E, 0x00]);
        exchange(&dev, &[0x8F, 7, 1, 0x10, 0x27, 0, 0, 1, 0, 0xAA]);
        let fb = feedback(SteamModel::Controller, drain(&pad));
        assert_eq!(fb.raw, [vec![0, 0x8F, 7, 1, 0x10, 0x27, 0, 0, 1, 0]]);
        assert_eq!(fb.rumble, None);

        assert_eq!(poll(&dev).unwrap()[..4], [0x01, 0x00, 0x01, 0x3C]);
    }

    /// A captured pad answers as itself: its serial on the bus, its own reply before the
    /// canned one, with the report id the client recorded taken off.
    #[test]
    fn a_captured_steam_controller_answers_as_itself() {
        let mut reply = [0u8; 64];
        reply[..6].copy_from_slice(&[0x00, 0xAE, 0x03, 0x01, b'F', b'X']);
        let identity = Arc::new(Sc2Identity {
            serial: Some("FX1234".into()),
            replies: vec![(vec![0x00, 0xAE, 0x15, 0x01], reply)],
            slot: 0,
        });
        let dev = served(0, SteamModel::Controller, Some(identity), test_relay().0).device;
        assert_eq!(
            exchange(&dev, &[0xAE, 0x15, 0x01])[..5],
            [0xAE, 0x03, 0x01, b'F', b'X']
        );
        assert_eq!(
            exchange(&dev, &[0x83])[..2],
            [0x83, 35],
            "an unrecorded query"
        );
    }

    /// The interfaces of a physical Deck's configuration descriptor (`28DE:1205`, bcdDevice 3.00),
    /// up to its serial port: each one's interface, HID and endpoint descriptor.
    #[rustfmt::skip]
    const DECK_INTERFACES: [[u8; 25]; 3] = [
        [9, 4, 0, 0, 1, 3, 0, 2, 0,  9, 0x21, 0x10, 1, 0, 1, 0x22, 65, 0,  7, 5, 0x81, 3, 8, 0, 1],
        [9, 4, 1, 0, 1, 3, 1, 1, 0,  9, 0x21, 0x10, 1, 0, 1, 0x22, 39, 0,  7, 5, 0x82, 3, 8, 0, 1],
        [9, 4, 2, 0, 1, 3, 0, 0, 0,  9, 0x21, 0x10, 1, 33, 1, 0x22, 38, 0,  7, 5, 0x83, 3, 64, 0, 1],
    ];

    #[test]
    fn a_deck_has_the_interfaces_of_a_physical_one() {
        let dev = served(0, SteamModel::Deck, None, test_relay().0).device;
        assert_eq!(dev.configuration_max_power, 0xFA);
        assert_eq!(dev.configuration_attributes, 0x80);
        assert_eq!(dev.interfaces.len(), DECK_INTERFACES.len());
        for (n, (i, real)) in dev.interfaces.iter().zip(DECK_INTERFACES).enumerate() {
            let class = [
                i.interface_class,
                i.interface_subclass,
                i.interface_protocol,
            ];
            let e = &i.endpoints[0];
            let [lo, hi] = e.max_packet_size.to_le_bytes();
            let ours = [
                &[9, 4, n as u8, 0, i.endpoints.len() as u8][..],
                &class,
                &[0],
                &i.class_specific_descriptor,
                &[7, 5, e.address, e.attributes, lo, hi, e.interval],
            ];
            assert_eq!(ours.concat(), real, "interface {n}");
        }
    }

    /// One interrupt-IN poll of interface `n`; an error is a NAK.
    fn poll_interface(dev: &UsbDevice, n: usize) -> std::io::Result<Vec<u8>> {
        let iface = &dev.interfaces[n];
        let mut handler = iface.handler.lock().unwrap();
        handler.handle_urb(iface, iface.endpoints[0], 64, SetupPacket::default(), &[])
    }

    fn poll(dev: &UsbDevice) -> std::io::Result<Vec<u8>> {
        poll_interface(dev, 2)
    }

    /// The mouse and keyboard hold a poll instead of completing it empty.
    #[test]
    fn the_idle_interfaces_answer_no_poll() {
        for model in [SteamModel::Deck, SteamModel::Controller] {
            let dev = served(0, model, None, test_relay().0).device;
            for n in [0, 1] {
                let kind = poll_interface(&dev, n).unwrap_err().kind();
                assert_eq!(kind, std::io::ErrorKind::WouldBlock);
            }
        }
    }

    /// The Deck has the bus timing of a physical one, and numbers each report it sends even
    /// while its state holds.
    #[test]
    fn a_deck_reports_every_4_ms_and_numbers_each_report() {
        let mut served = served(0, SteamModel::Deck, None, test_relay().0);
        let dev = &served.device;
        assert_eq!(dev.speed, UsbSpeed::Full as u32);
        assert_eq!(
            dev.interrupt_report_period,
            Some(Duration::from_millis(4)),
            "SDL and hid-steam count 4 ms per report"
        );
        assert!(dev.interfaces.iter().all(|i| i.endpoints[0].interval == 1));

        let st = SteamState::from_gamepad(punktfunk_core::input::gamepad::BTN_A, 0, 0, 0, 0, 0, 0);
        (served.input)(Incoming::Input {
            iface: CONTROLLER,
            report: &deck_report(&st),
        });
        for frame in 1u32..4 {
            let r = poll(&served.device).unwrap();
            assert_eq!(r[4..8], frame.to_le_bytes());
            assert_eq!(r[8..], deck_report(&st)[8..], "the held state repeats");
        }
    }

    /// A mirrored Steam Controller report reaches Steam once, with the physical pad's own number.
    /// The host's heartbeat writes the same report again, and that is not a new one.
    #[test]
    fn a_mirrored_steam_controller_keeps_its_own_numbers() {
        let mut served = served(0, SteamModel::Controller, None, test_relay().0);
        let mut report = neutral_sc_report();
        report[4..8].copy_from_slice(&77u32.to_le_bytes());
        for fresh in [true, false] {
            (served.input)(Incoming::Input {
                iface: CONTROLLER,
                report: &report,
            });
            assert_eq!(poll(&served.device).ok(), fresh.then(|| report.to_vec()));
        }
    }

    /// hid-steam hidraw on iface 2; `bInterfaceNumber` is the HID parent's attribute.
    fn hid_steam_iface2() -> Option<String> {
        std::fs::read_dir("/sys/class/hidraw")
            .ok()?
            .flatten()
            .find_map(|e| {
                let ue =
                    std::fs::read_to_string(e.path().join("device/uevent")).unwrap_or_default();
                let iface = std::fs::read_to_string(e.path().join("device/../bInterfaceNumber"))
                    .ok()
                    .and_then(|s| u8::from_str_radix(s.trim(), 16).ok());
                (ue.lines().any(|l| l == "DRIVER=hid-steam") && iface == Some(2))
                    .then(|| format!("/dev/{}", e.file_name().to_string_lossy()))
            })
    }

    /// `hid-steam` binds (`Steam Deck` evdev) and tears down on drop. Needs root + `vhci_hcd`.
    #[test]
    #[ignore = "attaches a real vhci_hcd device; needs root + vhci_hcd"]
    fn usbip_deck_binds_and_tears_down() {
        ensure_modules();
        let mut pad = SteamUsbip::open(0).expect("open SteamUsbip (root + vhci_hcd?)");
        let st = SteamState::from_gamepad(punktfunk_core::input::gamepad::BTN_A, 0, 0, 0, 0, 0, 0);
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(800) {
            pad.write_state(&st);
            let _ = pad.service();
            if input_devices().contains("Steam Deck") {
                break;
            }
            std::thread::sleep(Duration::from_millis(8));
        }
        assert!(
            input_devices().contains("Steam Deck"),
            "hid-steam did not bind the usbip Deck"
        );
        drop(pad);
        assert!(
            wait_input_gone("Steam Deck Motion Sensors", Duration::from_millis(400)),
            "device not torn down on drop"
        );
    }

    /// Rumble via interface-2 hidraw SET_REPORT (`0xEB`); idle ifaces ACK and Steam
    /// filters on iface 2. Needs root + `vhci_hcd`.
    #[test]
    #[ignore = "attaches a real vhci_hcd device; needs root + vhci_hcd"]
    fn usbip_deck_rumble_flows_via_controller_interface() {
        use super::super::steam_proto::ID_TRIGGER_RUMBLE_CMD;
        ensure_modules();
        let mut pad = SteamUsbip::open(0).expect("open SteamUsbip (root + vhci_hcd?)");
        let st = SteamState::from_gamepad(0, 0, 0, 0, 0, 0, 0);
        let start = Instant::now();
        let mut node = None;
        while start.elapsed() < Duration::from_millis(1500) {
            pad.write_state(&st);
            let _ = pad.service();
            if let Some(n) = hid_steam_iface2() {
                node = Some(n);
                break;
            }
            std::thread::sleep(Duration::from_millis(8));
        }
        let node = node.expect("no hid-steam hidraw on interface 2");
        let f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&node)
            .expect("open hidraw");
        // steam_haptic_rumble: [report-id 0, 0xEB, len 9, 0, intensity(2), left(2), right(2), gain(2)]
        let mut buf = [0u8; 12];
        buf[1] = ID_TRIGGER_RUMBLE_CMD;
        buf[2] = 0x09;
        buf[6..8].copy_from_slice(&0xC000u16.to_le_bytes());
        buf[8..10].copy_from_slice(&0x4000u16.to_le_bytes());
        // HIDIOCSFEATURE(12)
        let req: libc::c_ulong =
            (3 << 30) | ((buf.len() as libc::c_ulong) << 16) | (0x48 << 8) | 0x06;
        crate::uapi::ioctl_with(f.as_fd(), req, &mut buf).expect("HIDIOCSFEATURE");
        let start = Instant::now();
        let mut got = None;
        while got.is_none() && start.elapsed() < Duration::from_millis(1500) {
            got = pad.service().rumble;
            pad.write_state(&st);
            std::thread::sleep(Duration::from_millis(8));
        }
        assert_eq!(
            got,
            Some((0xC000, 0x4000)),
            "Deck rumble never surfaced from the interface-2 SET_REPORT"
        );
    }

    /// `hid-steam` binds the wired Steam Controller (`Steam Controller` evdev) and a haptic
    /// pulse written to its interface-2 hidraw comes back for the physical pad. Needs root +
    /// `vhci_hcd`.
    #[test]
    #[ignore = "attaches a real vhci_hcd device; needs root + vhci_hcd"]
    fn usbip_steam_controller_binds_and_returns_haptics() {
        ensure_modules();
        let mut pad = SteamUsbip::open_controller(0, None).expect("open (root + vhci_hcd?)");
        let start = Instant::now();
        let mut node = None;
        while node.is_none() && start.elapsed() < Duration::from_millis(1500) {
            let _ = pad.service();
            node = hid_steam_iface2();
            std::thread::sleep(Duration::from_millis(8));
        }
        let node = node.expect("no hid-steam hidraw on interface 2");
        assert!(
            input_devices().contains("Steam Controller"),
            "hid-steam did not bind the usbip Steam Controller"
        );
        let f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&node)
            .expect("open hidraw");
        // steam_haptic_pulse: [report-id 0, 0x8F, len 7, pad, duration(2), interval(2), count(2)]
        let pulse = [0u8, 0x8F, 7, 1, 0x10, 0x27, 0, 0, 1, 0];
        let mut buf = [0u8; 12];
        buf[..pulse.len()].copy_from_slice(&pulse);
        // HIDIOCSFEATURE(12)
        let req: libc::c_ulong =
            (3 << 30) | ((buf.len() as libc::c_ulong) << 16) | (0x48 << 8) | 0x06;
        crate::uapi::ioctl_with(f.as_fd(), req, &mut buf).expect("HIDIOCSFEATURE");
        let start = Instant::now();
        let mut got = Vec::new();
        while !got.contains(&pulse.to_vec()) && start.elapsed() < Duration::from_millis(1500) {
            got.extend(pad.service().raw);
            std::thread::sleep(Duration::from_millis(8));
        }
        assert!(
            got.contains(&pulse.to_vec()),
            "the pulse never surfaced: {got:02x?}"
        );
        drop(pad);
        assert!(
            wait_input_gone("Steam Controller", Duration::from_millis(400)),
            "device not torn down on drop"
        );
    }
}
