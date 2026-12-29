//! Desk pads lent to a seat: a game controller that is plugged into the box or connected to it
//! over Bluetooth, which only the account that holds it can open.
//!
//! [`DIR`] holds one record file per lent controller, and only root can write there. A record
//! names the holder's account while that account's seat runs, and [`PARKED`] while it doesn't.
//! The directory exists only while something is lent, and the udev rule for USB and Bluetooth
//! nodes runs [`super::node_owner`] only while it exists.
//!
//! When the holder changes, the record is rewritten first. Then the device is unbound from its
//! driver and bound again: a USB device from the kernel's `usb` driver, a Bluetooth one from its
//! HID driver, which leaves the radio link up. That closes every open handle, raw USB handles
//! too, and the device's nodes come back owned as the new record says.
//!
//! Which controllers may be lent is read from sysfs and udev's database, never taken from the
//! caller.

use super::node_owner::made_devices::{hid_number, put};
use crate::backend::{pad_handover, pad_not_a_controller, pad_not_present};
use crate::backend::{BackendError, PresentPad};
use crate::model::{bluetooth_pad_key, pad_name, valid_pad_key, BLUETOOTH_KEY};
use crate::model::{Ledger, LentPad, RuntimeState, Seat};
use std::collections::BTreeMap;
use std::io::{self, ErrorKind};
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub const DIR: &str = "/run/punktfunk/pads/lent";
const SYS: &str = "/sys";
/// udev's database: `+input:inputN` holds an input device's properties, `cMAJOR:MINOR` a
/// character device's.
const UDEV_DATA: &str = "/run/udev/data";
const DEVFS: &str = "/dev";
/// The seat udev's rule puts a refused node on, with root 0600 and no `uaccess` tag.
const REFUSED_SEAT: &str = "E:ID_SEAT=seat-punktfunk-refused";
/// How long a lend waits for udev to refuse the device's own node. udev takes milliseconds;
/// two seconds cover a busy queue.
const REFUSED_WAIT: Duration = Duration::from_secs(2);
/// A lent pad's record while its seat doesn't run.
pub(super) const PARKED: &str = "-";
const VALVE: u16 = 0x28de;
/// Controllers that udev may class no joystick for: the Steam Controller Puck and the 2015 Steam
/// Controller's dongle, whose pads appear only once one wakes, then both Steam Controllers over
/// Bluetooth, which only Steam reads.
const NO_JOYSTICK: [(u16, u16); 5] = [
    (VALVE, 0x1304),
    (VALVE, 0x1305),
    (VALVE, 0x1142),
    (VALVE, 0x1106),
    (VALVE, 0x1303),
];
const HUB_CLASS: u8 = 0x09;
/// A plain HID interface's class, which every node of a Bluetooth pad counts as.
const HID_CLASS: [u8; 3] = [0x03, 0x00, 0x00];

pub use crate::model::pad_interface_allowed as interface_allowed;

/// Whether an interface is a boot keyboard or a boot mouse.
pub(super) fn boot_input(class: [u8; 3]) -> bool {
    matches!(class, [0x03, 0x01, 0x01 | 0x02])
}

/// Whether a seat in `state` holds its lent pads live.
pub(super) fn runs(state: &RuntimeState) -> bool {
    matches!(state, RuntimeState::Running | RuntimeState::Starting)
}

/// Whether `dir` is a directory root's alone: the udev helper trusts no record anywhere else.
pub(super) fn trusted(dir: &Path) -> bool {
    std::fs::symlink_metadata(dir)
        .is_ok_and(|meta| meta.is_dir() && meta.uid() == 0 && meta.mode() & 0o077 == 0)
}

/// A lend's record: its holder, an account or [`PARKED`], then the port the lend found its
/// pad in.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Record {
    pub holder: String,
    pub port: Option<String>,
}

impl Record {
    fn of(holder: &str, port: Option<&str>) -> Record {
        Record {
            holder: holder.to_owned(),
            port: port.map(str::to_owned),
        }
    }

    /// The record's file: the holder's line, then the port's.
    fn text(&self) -> String {
        match &self.port {
            Some(port) => format!("{}\n{port}", self.holder),
            None => self.holder.clone(),
        }
    }
}

/// `dir`'s record of `key`.
pub(super) fn record(dir: &Path, key: &str) -> Option<Record> {
    let text = std::fs::read_to_string(dir.join(key)).ok()?;
    let mut lines = text.lines().map(str::trim);
    let holder = lines.next()?.to_owned();
    let port = lines.next().filter(|port| !port.is_empty());
    Some(Record::of(&holder, port))
}

/// The holder `records` names for `device`: the first of its keys with a record whose lend
/// names this device and not a twin of it ([`Attached::lent_as`]).
pub(super) fn holder_of(sys: &Path, records: &Path, device: &Attached) -> Option<String> {
    let mut all = None;
    device.candidates().find_map(|key| {
        let record = record(records, &key)?;
        let all = all.get_or_insert_with(|| present(sys));
        device
            .lent_as(&key, record.port.as_deref(), all)
            .then_some(record.holder)
    })
}

/// A device attached to the box, as sysfs shows it: on a real USB bus, or a HID device over
/// Bluetooth.
pub(super) struct Attached {
    dir: PathBuf,
    vid: u16,
    pid: u16,
    /// A Bluetooth device's address, twelve lowercase hex digits. A USB device has none.
    address: Option<String>,
    /// A USB device's class.
    class: Option<u8>,
    /// Present only when it could be a key: 1 to 64 of `[A-Za-z0-9._-]`.
    serial: Option<String>,
    /// `<host controller>-<port chain>`, cleaned for a key.
    port: Option<String>,
    name: String,
}

impl Attached {
    /// The HID device at `rel` under `sys`, when it is connected over Bluetooth. BlueZ and the
    /// kernel both name the radio's address as its `phys` and the device's as its `uniq`. A
    /// virtual pad that claims the Bluetooth bus names no radio, so it is not one.
    fn bluetooth(sys: &Path, rel: &Path) -> Option<Attached> {
        let (vid, pid) = bluetooth_ids(rel.file_name()?.to_str()?)?;
        let dir = sys.join(rel);
        let uevent = std::fs::read_to_string(dir.join("uevent")).ok()?;
        let field = |key: &str| {
            let mut lines = uevent.lines();
            lines.find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
        };
        address(field("HID_PHYS")?)?;
        Some(Attached {
            vid,
            pid,
            address: Some(address(field("HID_UNIQ")?)?),
            class: None,
            serial: None,
            port: None,
            name: pad_name(field("HID_NAME").unwrap_or_default()),
            dir,
        })
    }

    /// The USB device at `rel` under `sys`, unless it is virtual, under `vhci_hcd` or a root hub.
    fn usb(sys: &Path, rel: &Path) -> Option<Attached> {
        let names: Vec<&str> = rel.iter().map(|n| n.to_str()).collect::<Option<_>>()?;
        let busid = *names.last()?;
        let virtual_bus = names.starts_with(&["devices", "virtual"])
            || names.iter().any(|n| n.starts_with("vhci_hcd"));
        if virtual_bus || is_bus(busid) {
            return None;
        }
        let dir = sys.join(rel);
        let attr = |name: &str| {
            let text = std::fs::read_to_string(dir.join(name)).ok()?;
            Some(text.trim().to_owned()).filter(|t| !t.is_empty())
        };
        let hex = |name: &str| u16::from_str_radix(&attr(name)?, 16).ok();
        let serial = attr("serial").filter(|s| {
            s.len() <= 64
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        });
        let port = names
            .iter()
            .position(|n| is_bus(n))
            .filter(|&at| at > 0)
            .and_then(|at| {
                let controller: String = (names[at - 1].chars())
                    .map(|c| match c {
                        'a'..='z' | 'A'..='Z' | '0'..='9' | '.' | '_' => c,
                        _ => '_',
                    })
                    .collect();
                let (_, chain) = busid.split_once('-')?;
                Some(format!("{controller}-{chain}"))
            });
        Some(Attached {
            vid: hex("idVendor")?,
            pid: hex("idProduct")?,
            address: None,
            class: attr("bDeviceClass").and_then(|c| u8::from_str_radix(&c, 16).ok()),
            serial,
            port,
            name: pad_name(
                &attr("product")
                    .or_else(|| attr("manufacturer"))
                    .unwrap_or_default(),
            ),
            dir,
        })
    }

    fn key(&self, kind: char, tail: &str) -> Option<String> {
        let key = format!("usb-{:04x}-{:04x}-{kind}-{tail}", self.vid, self.pid);
        valid_pad_key(&key).then_some(key)
    }

    /// A Bluetooth device's one key. Its address names it on any radio.
    fn address_key(&self) -> Option<String> {
        let address = self.address.as_deref()?;
        Some(format!(
            "{BLUETOOTH_KEY}{:04x}-{:04x}-{address}",
            self.vid, self.pid
        ))
    }

    fn serial_key(&self) -> Option<String> {
        self.key('s', self.serial.as_deref()?)
    }

    fn port_key(&self) -> Option<String> {
        self.key('p', self.port.as_deref()?)
    }

    /// The keys a lend of this device may name: a Bluetooth device's address's, or a USB
    /// device's serial's, then its port's.
    pub(super) fn candidates(&self) -> impl Iterator<Item = String> {
        [self.address_key(), self.serial_key(), self.port_key()]
            .into_iter()
            .flatten()
    }

    /// The key a lend mints: a Bluetooth device's address's. A USB device's is its serial's,
    /// unless another device in `present` has the same ids and serial, then its port's.
    fn minted(&self, present: &[Attached]) -> Option<String> {
        if self.address.is_some() {
            return self.address_key().filter(|_| !self.copied(present));
        }
        let twin =
            |o: &&Attached| o.vid == self.vid && o.pid == self.pid && o.serial == self.serial;
        let serial = if present.iter().filter(twin).count() > 1 {
            None
        } else {
            self.serial_key()
        };
        serial.or_else(|| self.port_key())
    }

    /// Whether a lend of `key` that found its pad in `port` names this device: it carries the
    /// key, and it sits in `port` or no other device in `present` carries the key too. Two
    /// pads of one model can report one serial; the port tells them apart while both are in.
    /// A Bluetooth device has no twin, only copies ([`Self::copied`]).
    pub(super) fn lent_as(&self, key: &str, port: Option<&str>, present: &[Attached]) -> bool {
        let carries = |device: &Attached| device.candidates().any(|k| k == key);
        let here = port.is_some() && self.port.as_deref() == port;
        let twin = || {
            let other = |device: &&Attached| device.dir.file_name() != self.dir.file_name();
            present.iter().filter(other).any(carries)
        };
        let own = match self.address {
            Some(_) => !self.copied(present),
            None => here || !twin(),
        };
        carries(self) && own
    }

    /// Whether an older device in `present` has this one's Bluetooth address. A pad has one radio
    /// link, so the newer device is a copy that some program made through `/dev/uhid`. The kernel
    /// numbers HID devices in the order it adds them.
    fn copied(&self, present: &[Attached]) -> bool {
        let number = |device: &Attached| hid_number(device.dir.file_name()?.to_str()?);
        let older = |o: &&Attached| o.address == self.address && number(o) < number(self);
        self.address.is_some() && present.iter().any(|o| older(&o))
    }

    /// Whether this device's hidraw node may carry what someone types: a Bluetooth device sends
    /// everything through one hidraw node, and this one also has a full keyboard. Valve's
    /// controllers are exempt. They report only there, and their keyboard is their desktop mode.
    pub(super) fn types(&self) -> bool {
        self.address.is_some() && self.vid != VALVE && has_keyboard(&self.dir)
    }

    fn pad(&self, key: String) -> PresentPad {
        PresentPad {
            key,
            name: self.name.clone(),
            vendor_id: self.vid,
            product_id: self.pid,
            port: self.port.clone(),
        }
    }

    /// The class, subclass and protocol of each interface; `None` when one can't be read.
    fn interfaces(&self) -> Option<Vec<[u8; 3]>> {
        let prefix = format!("{}:", self.dir.file_name()?.to_str()?);
        std::fs::read_dir(&self.dir)
            .ok()?
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_str()
                    .is_some_and(|n| n.starts_with(&prefix))
            })
            .map(|e| interface(&e.path()))
            .collect()
    }
}

/// `usbN`, a root hub's name.
fn is_bus(name: &str) -> bool {
    name.strip_prefix("usb")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// An interface's class, subclass and protocol.
fn interface(dir: &Path) -> Option<[u8; 3]> {
    let byte = |name: &str| {
        let text = std::fs::read_to_string(dir.join(name)).ok()?;
        u8::from_str_radix(text.trim(), 16).ok()
    };
    Some([
        byte("bInterfaceClass")?,
        byte("bInterfaceSubClass")?,
        byte("bInterfaceProtocol")?,
    ])
}

/// The vendor and product in a Bluetooth HID device's kernel name, `0005:VVVV:PPPP.<number>`.
fn bluetooth_ids(name: &str) -> Option<(u16, u16)> {
    let (ids, _) = name.strip_prefix("0005:")?.split_once('.')?;
    let (vendor, product) = ids.split_once(':')?;
    let hex = |text: &str| u16::from_str_radix(text, 16).ok();
    Some((hex(vendor)?, hex(product)?))
}

/// The Bluetooth address `text` spells, `aa:bb:cc:dd:ee:ff`, as twelve lowercase hex digits.
/// All zeros is no address.
fn address(text: &str) -> Option<String> {
    let pairs: Vec<&str> = text.trim().split(':').collect();
    let pair = |p: &&str| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit());
    let address = pairs.concat().to_ascii_lowercase();
    let real = pairs.len() == 6 && pairs.iter().all(pair) && address.bytes().any(|b| b != b'0');
    real.then_some(address)
}

/// Whether an input device under `dir` has every key from Escape to D, which is what udev calls
/// a keyboard. It is read from the kernel: udev may not have seen the input device yet, and the
/// kernel adds it before the hidraw node.
fn has_keyboard(dir: &Path) -> bool {
    const FIRST_KEYS: u64 = 0xffff_fffe;
    let mut found = false;
    walk(dir, &mut |dir| {
        let keys = std::fs::read_to_string(dir.join("capabilities/key")).unwrap_or_default();
        let low = keys.split_whitespace().last();
        let low = low.and_then(|word| u64::from_str_radix(word, 16).ok());
        found |= low.is_some_and(|word| word & FIRST_KEYS == FIRST_KEYS);
    });
    found
}

/// Every USB device plugged into a real bus, root hubs aside, and every HID device connected
/// over Bluetooth.
fn present(sys: &Path) -> Vec<Attached> {
    let Ok(root) = sys.canonicalize() else {
        return Vec::new();
    };
    let on = |bus: &str| -> Vec<PathBuf> {
        let entries = std::fs::read_dir(root.join(bus)).into_iter().flatten();
        let dirs = entries
            .flatten()
            .filter_map(|e| e.path().canonicalize().ok());
        dirs.filter_map(|dir| Some(dir.strip_prefix(&root).ok()?.to_owned()))
            .collect()
    };
    let usb = on("bus/usb/devices").into_iter();
    let usb = usb.filter_map(|rel| Attached::usb(&root, &rel));
    let hid = on("bus/hid/devices").into_iter();
    usb.chain(hid.filter_map(|rel| Attached::bluetooth(&root, &rel)))
        .collect()
}

/// The device the node at `devpath` lies in, and the class of the interface the node lies on,
/// when it lies on one. The nearest Bluetooth HID device wins, since the kernel hangs one below
/// the radio's own USB device. Else it is the nearest directory with `idVendor`.
pub(super) fn node_device(sys: &Path, devpath: &str) -> Option<(Attached, Option<[u8; 3]>)> {
    let rel = Path::new(devpath.trim_start_matches('/'));
    let bluetooth = rel.ancestors().find_map(|at| Attached::bluetooth(sys, at));
    if let Some(device) = bluetooth {
        return Some((device, Some(HID_CLASS)));
    }
    let device = rel
        .ancestors()
        .find(|at| !at.as_os_str().is_empty() && sys.join(at).join("idVendor").is_file())?;
    let usb = Attached::usb(sys, device)?;
    let on = rel.strip_prefix(device).ok()?.iter().next();
    let class = on.and_then(|name| interface(&usb.dir.join(name)));
    Some((usb, class))
}

/// Calls `visit` on `dir` and every directory under it. Links are not followed.
fn walk(dir: &Path, visit: &mut dyn FnMut(&Path)) {
    visit(dir);
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            walk(&entry.path(), visit);
        }
    }
}

/// The device's own node and udev's record of it, from the `uevent` in `dev`: `DEVNAME`, then
/// the database's `cMAJOR:MINOR`. `None` for a device with no node.
fn own_node(dev: &Path) -> io::Result<Option<(String, String)>> {
    let uevent = match std::fs::read_to_string(dev.join("uevent")) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        read => read?,
    };
    let field = |key: &str| {
        uevent
            .lines()
            .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
    };
    let db = field("MAJOR").zip(field("MINOR"));
    let db = db.map(|(major, minor)| format!("c{major}:{minor}"));
    Ok(field("DEVNAME").map(str::to_owned).zip(db))
}

/// Has udev apply its rules again to the device at `dev` and everything under it.
fn refresh(dev: &Path) {
    walk(dev, &mut |dir| {
        let uevent = dir.join("uevent");
        if uevent.is_file()
            && let Err(error) = std::fs::write(&uevent, "change")
        {
            tracing::debug!(%error, dir = %dir.display(), "lent pad node not refreshed");
        }
    });
}

/// Makes `dir` hold exactly `want`, key to holder, and answers each key whose record changed or
/// went. With nothing to hold, `dir` goes.
fn write_all(dir: &Path, want: &BTreeMap<&str, Record>) -> io::Result<Vec<String>> {
    let had: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    if want.is_empty() {
        return match std::fs::remove_dir_all(dir) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
            _ => Ok(had),
        };
    }
    let mut changed = Vec::new();
    for (key, wanted) in want {
        if record(dir, key).as_ref() != Some(wanted) {
            put(dir, key, &wanted.text())?;
            changed.push((*key).to_owned());
        }
    }
    for name in had {
        if !want.contains_key(name.as_str()) {
            std::fs::remove_file(dir.join(&name))?;
            changed.push(name);
        }
    }
    Ok(changed)
}

/// What a row's record says: its account while its seat runs.
fn holder(seat: &Seat, live: bool) -> &str {
    if live {
        &seat.account
    } else {
        PARKED
    }
}

fn handover(step: &str, error: &io::Error, bluetooth: bool) -> BackendError {
    tracing::warn!(%error, step, "desk pad not handed over");
    pad_handover(bluetooth)
}

/// The lend records and the hardware they name, all under one root: `/` in service.
pub(super) struct Lent {
    sys: PathBuf,
    udev: PathBuf,
    devfs: PathBuf,
    dir: PathBuf,
    /// Held across each record change and the cycle after it, so two never cross.
    lock: Mutex<()>,
}

impl Lent {
    pub(super) fn under(root: &Path) -> Lent {
        let at = |path: &str| root.join(path.trim_start_matches('/'));
        Lent {
            sys: at(SYS),
            udev: at(UDEV_DATA),
            devfs: at(DEVFS),
            dir: at(DIR),
            lock: Mutex::new(()),
        }
    }

    fn hold(&self) -> MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Makes the own node of the device at `dev` root's alone, has udev's rules run on it, and
    /// waits up to [`REFUSED_WAIT`] for udev to put it on the refused seat. Mode 0600 empties the
    /// ACL mask, so no `uaccess` entry grants anything. Once udev drops the tag, a session switch
    /// no longer restores the entries. The owner goes first, so no other owner can chmod it back.
    fn make_private(&self, dev: &Path) -> io::Result<()> {
        let Some((name, db)) = own_node(dev)? else {
            return Ok(());
        };
        let node = self.devfs.join(name.trim_start_matches('/'));
        let private = std::os::unix::fs::chown(&node, Some(0), Some(0))
            .and_then(|()| std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o600)))
            .or_else(|error| match error.kind() {
                ErrorKind::NotFound => Ok(()),
                _ => Err(error),
            });
        let changed = std::fs::write(dev.join("uevent"), "change");
        let db = self.udev.join(db);
        let refused =
            || std::fs::read_to_string(&db).is_ok_and(|db| db.lines().any(|l| l == REFUSED_SEAT));
        let deadline = Instant::now() + REFUSED_WAIT;
        while changed.is_ok() && !refused() {
            if Instant::now() >= deadline {
                tracing::warn!(dev = %dev.display(), "lent pad node not refused before its unbind");
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        private.and(changed)
    }

    /// Ends every handle on `device` and makes its nodes again: unbinds it from its driver, then
    /// binds it back. The unbind ends usbfs handles too, which `authorized` keeps. While a record
    /// lends it, its own node is private first ([`Self::make_private`]): an open after the unbind
    /// outlives the bind. A `change` in between has the rules run on its own node: a new node
    /// takes the seat udev last gave its device. Once unbound, the bind runs whatever the
    /// `change` did, or the pad stays gone until it is plugged in again. A Bluetooth device has
    /// no node of its own, and its radio link stays up.
    fn cycle(&self, device: &Attached) -> io::Result<()> {
        let dev = &device.dir;
        let private = match holder_of(&self.sys, &self.dir, device) {
            Some(_) => self.make_private(dev),
            None => Ok(()),
        };
        let driver = dev.join("driver").canonicalize()?;
        let name = dev
            .file_name()
            .ok_or(ErrorKind::InvalidInput)?
            .as_encoded_bytes();
        std::fs::write(driver.join("unbind"), name)?;
        let changed = std::fs::write(dev.join("uevent"), "change");
        std::fs::write(driver.join("bind"), name)?;
        private.and(changed)
    }

    /// Whether `device` may be lent: a game controller, which has a joystick input device under
    /// it or is one of [`NO_JOYSTICK`]. Over USB it is also no hub, and has at least one
    /// interface and each a pad's ([`interface_allowed`]).
    fn lendable(&self, device: &Attached) -> bool {
        let ids = (device.vid, device.pid);
        let controller = NO_JOYSTICK.contains(&ids) || self.joystick(&device.dir);
        if device.address.is_some() {
            return controller;
        }
        let classes = device.interfaces().unwrap_or_default();
        let pads_only =
            !classes.is_empty() && classes.iter().all(|&[c, s, p]| interface_allowed(c, s, p));
        device.class.is_some_and(|c| c != HUB_CLASS) && pads_only && controller
    }

    /// Whether udev classes an input device under `dev` as a joystick.
    fn joystick(&self, dev: &Path) -> bool {
        let mut found = false;
        walk(dev, &mut |dir| {
            let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or("");
            found |= name.starts_with("input")
                && std::fs::read_to_string(self.udev.join(format!("+input:{name}")))
                    .is_ok_and(|db| db.lines().any(|l| l == "E:ID_INPUT_JOYSTICK=1"));
        });
        found
    }

    /// Every attached device that may be lent, under the key a lend would mint, and every
    /// attached one a row of `ledger` lends, under the key it lends it by.
    pub(super) fn desk_pads(&self, ledger: &Ledger) -> Vec<PresentPad> {
        let all = present(&self.sys);
        let lends = || ledger.seats.iter().flat_map(|seat| &seat.lent);
        let listed = |device: &Attached| {
            let lent = lends().find(|pad| device.lent_as(&pad.key, pad.port.as_deref(), &all));
            match lent {
                Some(pad) => Some(pad.key.clone()),
                None if self.lendable(device) => device.minted(&all),
                None => None,
            }
        };
        all.iter()
            .filter_map(|device| Some(device.pad(listed(device)?)))
            .collect()
    }

    /// The attached pad `key` names, through the gate. A key a row of `ledger` lends names
    /// the pad that lend does. A serial two plugged-in devices share names neither: each is
    /// listed, and lent, by its port.
    pub(super) fn lendable_pad(
        &self,
        key: &str,
        ledger: &Ledger,
    ) -> Result<PresentPad, BackendError> {
        let all = present(&self.sys);
        let mut lends = ledger.seats.iter().flat_map(|seat| &seat.lent);
        let port = lends
            .find(|pad| pad.key == key)
            .and_then(|pad| pad.port.as_deref());
        let Some(named) = all.iter().find(|device| device.lent_as(key, port, &all)) else {
            return Err(pad_not_present(bluetooth_pad_key(key)));
        };
        if !self.lendable(named) {
            return Err(pad_not_a_controller());
        }
        Ok(named.pad(key.to_owned()))
    }

    /// Every record as `ledger` has it, live by each row's state, then a cycle of each attached
    /// device one of `keys` names whose record changed. A record already as the ledger has it
    /// was set live or parked, and its device cycled, by a list that ran in between. Every
    /// device is cycled even when one fails, and the first failure is returned.
    pub(super) fn settle(&self, ledger: &Ledger, keys: &[String]) -> Result<(), BackendError> {
        let _held = self.hold();
        let want: BTreeMap<&str, Record> = ledger
            .seats
            .iter()
            .flat_map(|seat| {
                let holder = holder(seat, runs(&seat.runtime.state));
                let of = move |pad: &LentPad| Record::of(holder, pad.port.as_deref());
                seat.lent.iter().map(move |pad| (pad.key.as_str(), of(pad)))
            })
            .collect();
        // The port each key's record remembers before the change and after: the device a
        // key leaves and the one it enters.
        let ports: Vec<(&String, [Option<String>; 2])> = keys
            .iter()
            .map(|key| {
                let was = record(&self.dir, key).and_then(|r| r.port);
                let is = want.get(key.as_str()).and_then(|r| r.port.clone());
                (key, [was, is])
            })
            .collect();
        let bluetooth = keys.iter().all(|key| bluetooth_pad_key(key));
        let changed = write_all(&self.dir, &want)
            .map_err(|e| handover("write the lend records", &e, bluetooth))?;
        let all = present(&self.sys);
        let moved = |device: &Attached| {
            ports.iter().any(|(key, ports)| {
                let named = |port: &Option<String>| device.lent_as(key, port.as_deref(), &all);
                changed.contains(key) && ports.iter().any(named)
            })
        };
        let mut first = Ok(());
        for device in all.iter().filter(|device| moved(device)) {
            let cycled = self
                .cycle(device)
                .map_err(|e| handover("cycle the device", &e, device.address.is_some()));
            first = first.and(cycled);
        }
        first
    }

    /// Brings each of `seat`'s lent pads live or parked; a record that already says so changes
    /// nothing. At `starting`, a parked pad going live has udev's rules re-run: only root held
    /// its nodes. Any other change cycles the device. A failure is logged, never returned.
    pub(super) fn set_live(&self, seat: &Seat, live: bool, starting: bool) {
        if seat.lent.is_empty() {
            return;
        }
        let _held = self.hold();
        let holder = holder(seat, live);
        let mut all = None;
        for pad in &seat.lent {
            let port = pad.port.as_deref();
            let want = Record::of(holder, port);
            let was = record(&self.dir, &pad.key);
            if was.as_ref() == Some(&want) {
                continue;
            }
            if let Err(error) = put(&self.dir, &pad.key, &want.text()) {
                tracing::warn!(key = %pad.key, %error, "lent pad record not written");
                continue;
            }
            let gentle = starting && was.is_some_and(|was| was.holder == PARKED);
            let all: &Vec<Attached> = all.get_or_insert_with(|| present(&self.sys));
            for device in all.iter().filter(|d| d.lent_as(&pad.key, port, all)) {
                if gentle {
                    refresh(&device.dir);
                } else if let Err(error) = self.cycle(device) {
                    tracing::warn!(key = %pad.key, %error, "lent pad not cycled");
                }
            }
        }
    }

    /// Drops `seat`'s records and cycles each pad that had one: they are the desk's again.
    pub(super) fn release(&self, seat: &Seat) {
        if seat.lent.is_empty() {
            return;
        }
        let _held = self.hold();
        let mut all = None;
        for pad in &seat.lent {
            match std::fs::remove_file(self.dir.join(&pad.key)) {
                Ok(()) => {}
                Err(error) if error.kind() == ErrorKind::NotFound => continue,
                Err(error) => {
                    tracing::warn!(key = %pad.key, %error, "lent pad record not removed");
                    continue;
                }
            }
            let all: &Vec<Attached> = all.get_or_insert_with(|| present(&self.sys));
            let port = pad.port.as_deref();
            for device in all.iter().filter(|d| d.lent_as(&pad.key, port, all)) {
                if let Err(error) = self.cycle(device) {
                    tracing::warn!(key = %pad.key, %error, "lent pad not cycled");
                }
            }
        }
        // Fails while another record remains.
        let _ = std::fs::remove_dir(&self.dir);
    }
}

#[cfg(test)]
pub(super) mod fake {
    use super::Lent;
    use std::cell::Cell;
    use std::path::{Path, PathBuf};

    /// A box's USB hardware in a temp dir, laid out as the kernel and udev lay it out, and the
    /// lend records beside it.
    pub struct Desk {
        pub temp: tempfile::TempDir,
        pub lent: Lent,
        inputs: Cell<u32>,
    }

    /// A plugged-in device's devpath, and per interface the devpaths of a hidraw and an event node.
    pub struct Plugged {
        pub dev: String,
        pub hidraw: Vec<String>,
        pub event: Vec<String>,
    }

    impl Desk {
        pub fn new() -> Desk {
            let temp = tempfile::tempdir().unwrap();
            let lent = Lent::under(temp.path());
            Desk {
                temp,
                lent,
                inputs: Cell::new(1),
            }
        }

        pub fn sys(&self) -> PathBuf {
            self.lent.sys.clone()
        }

        pub fn records(&self) -> &Path {
            &self.lent.dir
        }

        /// Plugs a device in at `/devices/<at>`, whose last name is its bus id, with `ids`,
        /// `serial` and per interface its class and whether udev classes its input a joystick.
        pub fn plug(
            &self,
            at: &str,
            ids: (u16, u16),
            serial: Option<&str>,
            interfaces: &[([u8; 3], bool)],
        ) -> Plugged {
            let dev = format!("/devices/{at}");
            let dir = self.sys().join(&dev[1..]);
            let busid = dir.file_name().unwrap().to_str().unwrap().to_owned();
            let write = |path: &Path, text: &str| std::fs::write(path, text).unwrap();
            std::fs::create_dir_all(&dir).unwrap();
            write(&dir.join("idVendor"), &format!("{:04x}\n", ids.0));
            write(&dir.join("idProduct"), &format!("{:04x}\n", ids.1));
            write(&dir.join("bDeviceClass"), "00\n");
            write(&dir.join("product"), "Wireless Controller\n");
            write(&dir.join("uevent"), "");
            // One driver folder per device, so each device's bind is its own to check.
            let driver = self.sys().join("bus/usb/drivers").join(&busid);
            std::fs::create_dir_all(&driver).unwrap();
            let _ = std::fs::remove_file(dir.join("driver"));
            std::os::unix::fs::symlink(&driver, dir.join("driver")).unwrap();
            if let Some(serial) = serial {
                write(&dir.join("serial"), &format!("{serial}\n"));
            }
            let bus = self.sys().join("bus/usb/devices");
            std::fs::create_dir_all(&bus).unwrap();
            std::os::unix::fs::symlink(&dir, bus.join(&busid)).unwrap();
            let udev = &self.lent.udev;
            std::fs::create_dir_all(udev).unwrap();
            let mut plugged = Plugged {
                dev: dev.clone(),
                hidraw: Vec::new(),
                event: Vec::new(),
            };
            for (n, (class, joystick)) in interfaces.iter().enumerate() {
                let iface = format!("{busid}:1.{n}");
                std::fs::create_dir_all(dir.join(&iface)).unwrap();
                let names = [
                    "bInterfaceClass",
                    "bInterfaceSubClass",
                    "bInterfaceProtocol",
                ];
                for (name, byte) in names.iter().zip(class) {
                    write(&dir.join(&iface).join(name), &format!("{byte:02x}\n"));
                }
                let input = self.inputs.replace(self.inputs.get() + 1);
                let hid = format!("{iface}/0003:{:04X}:{:04X}.{input:04X}", ids.0, ids.1);
                let hidraw = format!("{hid}/hidraw/hidraw{input}");
                let event = format!("{hid}/input/input{input}/event{input}");
                for node in [&hidraw, &event] {
                    std::fs::create_dir_all(dir.join(node)).unwrap();
                    write(&dir.join(node).join("uevent"), "");
                }
                let class = if *joystick { "JOYSTICK" } else { "KEYBOARD" };
                let db = format!("E:ID_INPUT=1\nE:ID_INPUT_{class}=1\n");
                write(&udev.join(format!("+input:input{input}")), &db);
                plugged.hidraw.push(format!("{dev}/{hidraw}"));
                plugged.event.push(format!("{dev}/{event}"));
            }
            plugged
        }

        /// Connects a HID device over Bluetooth below `/devices/<at>`, with `ids`, the `phys` and
        /// `uniq` it names, and an input device per class udev gives it. It has one hidraw node.
        pub fn connect(
            &self,
            at: &str,
            ids: (u16, u16),
            [phys, uniq]: [&str; 2],
            inputs: &[&str],
        ) -> Plugged {
            let n = self.inputs.replace(self.inputs.get() + 1);
            let name = format!("0005:{:04X}:{:04X}.{n:04X}", ids.0, ids.1);
            let dev = format!("/devices/{at}/{name}");
            let dir = self.sys().join(&dev[1..]);
            let write = |path: &Path, text: &str| {
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, text).unwrap();
            };
            let text = format!("HID_NAME=Wireless Controller\nHID_PHYS={phys}\nHID_UNIQ={uniq}\n");
            write(&dir.join("uevent"), &text);
            let hidraw = format!("hidraw/hidraw{n}");
            write(&dir.join(&hidraw).join("uevent"), "");
            let driver = self.sys().join("bus/hid/drivers").join(&name);
            let bus = self.sys().join("bus/hid/devices");
            for folder in [&driver, &bus, &self.lent.udev] {
                std::fs::create_dir_all(folder).unwrap();
            }
            std::os::unix::fs::symlink(&driver, dir.join("driver")).unwrap();
            std::os::unix::fs::symlink(&dir, bus.join(&name)).unwrap();
            let event = |class: &&str| {
                let n = self.inputs.replace(self.inputs.get() + 1);
                let input = format!("input/input{n}");
                write(&dir.join(&input).join(format!("event{n}/uevent")), "");
                let keys = match *class {
                    "KEYBOARD" => {
                        "1000000000007 ff9f207ac14057ff febeffdfffefffff fffffffffffffffe"
                    }
                    _ => "7fdb000000000000 0 0 0 0",
                };
                write(&dir.join(&input).join("capabilities/key"), keys);
                let db = format!("E:ID_INPUT=1\nE:ID_INPUT_{class}=1\n");
                write(&self.lent.udev.join(format!("+input:input{n}")), &db);
                format!("{dev}/{input}/event{n}")
            };
            Plugged {
                event: inputs.iter().map(event).collect(),
                hidraw: vec![format!("{dev}/{hidraw}")],
                dev,
            }
        }

        /// Writes the attribute `name` of the device at `dev`.
        pub fn set(&self, dev: &str, name: &str, text: &str) {
            std::fs::write(self.sys().join(&dev[1..]).join(name), text).unwrap();
        }

        /// Whether the device at `dev` was unbound from its driver and bound back since the
        /// last ask.
        pub fn cycled(&self, dev: &str) -> bool {
            let dir = self.sys().join(&dev[1..]);
            let busid = dir.file_name().unwrap().to_str().unwrap().to_owned();
            let driver = dir.join("driver");
            let took = |knob: &str| {
                let text = std::fs::read_to_string(driver.join(knob)).unwrap_or_default();
                std::fs::write(driver.join(knob), "").unwrap();
                text == busid
            };
            took("unbind") & took("bind")
        }

        /// Whether udev's rules were asked to run again on the device at `dev` itself since the
        /// last ask.
        pub fn poked(&self, dev: &str) -> bool {
            let uevent = self.sys().join(&dev[1..]).join("uevent");
            let poked = std::fs::read_to_string(&uevent).unwrap() == "change";
            std::fs::write(&uevent, "").unwrap();
            poked
        }

        /// Whether udev's rules were asked to run again on `pad`'s first hidraw node since the
        /// last ask.
        pub fn refreshed(&self, pad: &Plugged) -> bool {
            let uevent = self.sys().join(&pad.hidraw[0][1..]).join("uevent");
            let refreshed = std::fs::read_to_string(&uevent).unwrap() == "change";
            std::fs::write(&uevent, "").unwrap();
            refreshed
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::{Desk, Plugged};
    use super::*;
    use crate::backend::PlatformBackend as _;
    use crate::model::{LentPad, RuntimeStatus, SeatId};

    const PAD: [u8; 3] = [0x03, 0x00, 0x00];
    const AUDIO: [u8; 3] = [0x01, 0x01, 0x00];
    const XHCI: &str = "pci0000:00/0000:00:14.0/usb3";
    const DUALSENSE: (u16, u16) = (0x054c, 0x0ce6);

    fn seat(n: u8, runtime: RuntimeStatus, keys: &[&str]) -> Seat {
        Seat {
            pq_fingerprint: None,
            id: SeatId::parse(format!("0123456789abcdef0123456789abcd{n:02x}")).unwrap(),
            name: format!("Seat {n}"),
            account: format!("pf-seat-{n}"),
            display_slot: 10 + n,
            native_port: 9_780 + u16::from(n),
            mgmt_port: 48_120 + u16::from(n),
            autostart: false,
            runtime,
            kind: crate::model::RowKind::made(),
            fingerprint: None,
            lent: keys
                .iter()
                .map(|key| LentPad {
                    key: (*key).into(),
                    name: "Pad".into(),
                    vendor_id: 0,
                    product_id: 0,
                    port: None,
                })
                .collect(),
        }
    }

    fn ledger(seats: Vec<Seat>) -> Ledger {
        Ledger {
            seats,
            ..Ledger::default()
        }
    }

    /// A plausible serial no other device shares names the pad in any port; any other pad is
    /// named by its controller and port chain.
    #[test]
    fn a_pad_is_keyed_by_its_serial_else_its_port() {
        let desk = Desk::new();
        let joy = [(PAD, true)];
        let xbox = (0x045e, 0x0b12);
        let at = |port: &str| format!("{XHCI}/{port}");
        let long = "x".repeat(65);
        let cases = [
            (
                at("3-1"),
                DUALSENSE,
                Some("a0b0c0000001"),
                "usb-054c-0ce6-s-a0b0c0000001",
                "serial",
            ),
            (
                at("3-2/3-2.1"),
                DUALSENSE,
                None,
                "usb-054c-0ce6-p-0000_00_14.0-2.1",
                "behind a hub",
            ),
            (
                at("3-3"),
                DUALSENSE,
                Some("has space"),
                "usb-054c-0ce6-p-0000_00_14.0-3",
                "bad serial",
            ),
            (
                at("3-4"),
                xbox,
                Some("TWIN"),
                "usb-045e-0b12-p-0000_00_14.0-4",
                "a twin",
            ),
            (
                at("3-5"),
                xbox,
                Some("TWIN"),
                "usb-045e-0b12-p-0000_00_14.0-5",
                "its twin",
            ),
            (
                "platform/soc/xhci-hcd.0.auto/usb1/1-1".into(),
                DUALSENSE,
                Some(long.as_str()),
                "usb-054c-0ce6-p-xhci_hcd.0.auto-1",
                "a long serial on a non-PCI controller",
            ),
        ];
        let devs: Vec<String> = (cases.iter())
            .map(|(at, ids, serial, ..)| desk.plug(at, *ids, *serial, &joy).dev)
            .collect();
        let all = present(&desk.sys());
        for (dev, (_, _, _, key, what)) in devs.iter().zip(&cases) {
            let usb = Attached::usb(&desk.sys(), Path::new(&dev[1..])).unwrap();
            assert_eq!(usb.minted(&all).as_deref(), Some(*key), "{what}");
            assert!(usb.candidates().any(|k| k == *key), "{what}");
        }
        let twin = Attached::usb(&desk.sys(), Path::new(&devs[3][1..])).unwrap();
        assert_eq!(
            twin.candidates().next().as_deref(),
            Some("usb-045e-0b12-s-TWIN"),
            "a lend under the serial still finds a twin"
        );
    }

    /// A pad lent by its serial is the lent pad in whatever port it is plugged. While a twin that
    /// reports the same serial is plugged in too, only the device in the port that the lend
    /// remembers is the lent pad. The twin belongs to the desk and is listed by its port, and a
    /// stop of the seat leaves it alone.
    #[test]
    fn a_twin_of_a_lent_pad_stays_the_desk_s() {
        let desk = Desk::new();
        let joy = [(PAD, true)];
        let key = "usb-054c-0ce6-s-SAME";
        let usb = |dev: &str| Attached::usb(&desk.sys(), Path::new(&dev[1..])).unwrap();
        let holds = |dev: &str| holder_of(&desk.sys(), desk.records(), &usb(dev));
        let a = desk.plug(&format!("{XHCI}/3-1"), DUALSENSE, Some("SAME"), &joy);
        let found = desk.lent.lendable_pad(key, &Ledger::default()).unwrap();
        assert_eq!(found.port.as_deref(), Some("0000_00_14.0-1"));
        let mut row = seat(1, RuntimeStatus::running(), &[key]);
        row.lent[0].port = found.port;
        let lends = ledger(vec![row.clone()]);
        desk.lent.settle(&lends, &[key.to_owned()]).unwrap();
        assert!(desk.cycled(&a.dev));
        assert_eq!(holds(&a.dev).as_deref(), Some("pf-seat-1"));

        let b = desk.plug(&format!("{XHCI}/3-2"), DUALSENSE, Some("SAME"), &joy);
        assert_eq!(holds(&a.dev).as_deref(), Some("pf-seat-1"), "in its port");
        assert_eq!(holds(&b.dev), None, "the twin");
        let twin = "usb-054c-0ce6-p-0000_00_14.0-2";
        let mut listed: Vec<String> = (desk.lent.desk_pads(&lends).into_iter())
            .map(|pad| pad.key)
            .collect();
        listed.sort();
        assert_eq!(listed, [twin, key]);
        let again = desk.lent.lendable_pad(key, &lends).unwrap();
        assert_eq!(
            again.port.as_deref(),
            Some("0000_00_14.0-1"),
            "the lend's pad"
        );
        let fresh = desk.lent.lendable_pad(key, &Ledger::default()).unwrap_err();
        assert_eq!(fresh.code, "pad_not_present", "a serial two devices share");
        assert!(desk.lent.lendable_pad(twin, &lends).is_ok());

        desk.lent.set_live(&row, false, false);
        assert!(desk.cycled(&a.dev), "the lent pad parks");
        assert!(!desk.cycled(&b.dev), "the desk's twin is left alone");
        desk.lent
            .settle(&Ledger::default(), &[key.to_owned()])
            .unwrap();
        assert!(desk.cycled(&a.dev) && !desk.cycled(&b.dev), "taken back");
    }

    /// A game controller on a real bus may be lent, and a receiver with no pad awake; a keyboard,
    /// a composite with storage, a hub and a USB/IP device may not.
    #[test]
    fn only_a_game_controller_on_a_real_bus_may_be_lent() {
        let desk = Desk::new();
        let puck = [
            ([0x02, 0x02, 0x01], false),
            ([0x0a, 0, 0], false),
            (PAD, false),
        ];
        /// A serial, the ids, the interfaces, and the code a lend is refused with.
        type Case<'a> = (
            &'a str,
            (u16, u16),
            &'a [([u8; 3], bool)],
            Result<(), &'a str>,
        );
        let cases: [Case; 6] = [
            ("pad", DUALSENSE, &[(AUDIO, false), (PAD, true)], Ok(())),
            ("puck", (0x28de, 0x1304), &puck, Ok(())),
            (
                "keyboard",
                (0x046d, 0xc31c),
                &[([0x03, 0x01, 0x01], false)],
                Err("pad_not_a_controller"),
            ),
            (
                "storage",
                DUALSENSE,
                &[(PAD, true), ([0x08, 0x06, 0x50], false)],
                Err("pad_not_a_controller"),
            ),
            (
                "hub",
                DUALSENSE,
                &[(PAD, true)],
                Err("pad_not_a_controller"),
            ),
            ("vhci", DUALSENSE, &[(PAD, true)], Err("pad_not_present")),
        ];
        for (n, (serial, ids, interfaces, _)) in cases.iter().enumerate() {
            let at = match *serial {
                "vhci" => "platform/vhci_hcd.0/usb11/11-1".to_owned(),
                _ => format!("{XHCI}/3-{}", n + 1),
            };
            let pad = desk.plug(&at, *ids, Some(serial), interfaces);
            if *serial == "hub" {
                desk.set(&pad.dev, "bDeviceClass", "09\n");
            }
        }
        for (serial, (vid, pid), _, want) in cases {
            let key = format!("usb-{vid:04x}-{pid:04x}-s-{serial}");
            let got = desk.lent.lendable_pad(&key, &Ledger::default());
            assert_eq!(
                got.as_ref().map(drop).map_err(|e| e.code.as_str()),
                want,
                "{serial}"
            );
            if let Ok(pad) = got {
                assert_eq!(
                    (pad.key.as_str(), pad.name.as_str()),
                    (key.as_str(), "Wireless Controller")
                );
            }
        }
        let none = Ledger::default();
        let gone = desk
            .lent
            .lendable_pad("usb-054c-0ce6-s-gone", &none)
            .unwrap_err();
        assert_eq!(gone.code, "pad_not_present");
        let by_port = desk
            .lent
            .lendable_pad("usb-054c-0ce6-p-0000_00_14.0-1", &none);
        assert!(by_port.is_ok(), "the port's key names the same pad");

        let keyboard = "usb-046d-c31c-s-keyboard";
        let lent = ledger(vec![seat(1, RuntimeStatus::stopped(), &[keyboard])]);
        let mut listed: Vec<String> = (desk.lent.desk_pads(&lent).into_iter())
            .map(|pad| pad.key)
            .collect();
        listed.sort();
        assert_eq!(
            listed,
            [keyboard, "usb-054c-0ce6-s-pad", "usb-28de-1304-s-puck"],
            "a lent device is listed even when it fails the gate"
        );
    }

    const RADIO: &str = "00:11:22:33:44:55";
    const PAD_ADDRESS: &str = "A0:B0:C0:00:00:01";

    /// Where a Bluetooth pad's HID device hangs: below uhid when BlueZ makes it, and below the
    /// radio when the kernel does, on a USB radio and on one that is no USB device.
    fn bluetooth_parents() -> [String; 3] {
        [
            "virtual/misc/uhid".into(),
            format!("{XHCI}/3-9/3-9:1.0/bluetooth/hci0/hci0:256"),
            "platform/AMDI0020:00/serial0/serial0-0/bluetooth/hci0/hci0:3".into(),
        ]
    }

    /// A Bluetooth pad is lent by its address, whichever way its HID device was made. It changes
    /// hands by a cycle of that HID device, and the radio is never touched or listed.
    #[test]
    fn a_bluetooth_pad_is_lent_by_its_address() {
        let key = "bt-054c-0ce6-a0b0c0000001";
        for at in bluetooth_parents() {
            let desk = Desk::new();
            let radio = [([0xe0, 0x01, 0x01], false)];
            let radio = desk.plug(&format!("{XHCI}/3-9"), (0x8087, 0x0032), None, &radio);
            let pad = desk.connect(&at, DUALSENSE, [RADIO, PAD_ADDRESS], &["JOYSTICK"]);
            let listed = desk.lent.desk_pads(&Ledger::default());
            let keys: Vec<&str> = listed.iter().map(|pad| pad.key.as_str()).collect();
            assert_eq!(keys, [key], "{at}");
            let found = desk.lent.lendable_pad(key, &Ledger::default()).unwrap();
            assert_eq!((&*found.name, found.port), ("Wireless Controller", None));

            let row = seat(1, RuntimeStatus::running(), &[key]);
            let lends = ledger(vec![row.clone()]);
            let (node, class) = node_device(&desk.sys(), &pad.hidraw[0]).unwrap();
            assert_eq!(class, Some(HID_CLASS), "{at}");
            desk.lent.settle(&lends, &[key.to_owned()]).unwrap();
            let holder = holder_of(&desk.sys(), desk.records(), &node);
            assert_eq!(holder.as_deref(), Some("pf-seat-1"), "{at}");
            assert!(desk.cycled(&pad.dev) && !desk.cycled(&radio.dev), "{at}");
        }
    }

    /// A second device with a connected pad's address is neither listed nor lent, even with other
    /// ids, and the pad's own nodes stay the holder's.
    #[test]
    fn a_copy_of_a_bluetooth_pad_is_refused() {
        let desk = Desk::new();
        let at = "virtual/misc/uhid";
        let key = "bt-054c-0ce6-a0b0c0000001";
        let real = desk.connect(at, DUALSENSE, [RADIO, PAD_ADDRESS], &["JOYSTICK"]);
        let copy = desk.connect(at, DUALSENSE, [RADIO, PAD_ADDRESS], &["JOYSTICK"]);
        desk.connect(at, (0x045e, 0x0b13), [RADIO, PAD_ADDRESS], &["JOYSTICK"]);
        let listed = desk.lent.desk_pads(&Ledger::default());
        let keys: Vec<&str> = listed.iter().map(|pad| pad.key.as_str()).collect();
        assert_eq!(keys, [key]);
        let node = |pad: &Plugged| node_device(&desk.sys(), &pad.hidraw[0]).unwrap().0;
        let (real, copy) = (node(&real), node(&copy));
        let row = seat(1, RuntimeStatus::running(), &[key]);
        desk.lent.settle(&ledger(vec![row]), &[]).unwrap();
        let holder = |device| holder_of(&desk.sys(), desk.records(), device);
        assert_eq!(holder(&real).as_deref(), Some("pf-seat-1"));
        assert_eq!(holder(&copy), None);
    }

    /// A Bluetooth controller may be lent, and a Steam Controller though udev classes no joystick
    /// for it. A keyboard may not. A device that names no radio or no address of its own, as a
    /// virtual pad does, is not a Bluetooth device.
    #[test]
    fn only_a_game_controller_over_bluetooth_may_be_lent() {
        let desk = Desk::new();
        let at = "virtual/misc/uhid";
        let steam = (0x28de, 0x1303);
        let keyboard = (0x046d, 0xb35b);
        let made = ["punktfunk/xbox/0", "a0:b1:c2:00:00:03"];
        desk.connect(
            at,
            steam,
            [RADIO, "a0:b1:c2:00:00:01"],
            &["KEYBOARD", "MOUSE"],
        );
        desk.connect(at, keyboard, [RADIO, "a0:b1:c2:00:00:02"], &["KEYBOARD"]);
        desk.connect(at, DUALSENSE, made, &["JOYSTICK"]);
        desk.connect(at, DUALSENSE, [RADIO, "00:00:00:00:00:00"], &["JOYSTICK"]);
        desk.connect(at, DUALSENSE, [RADIO, ""], &["JOYSTICK"]);
        let none = Ledger::default();
        let listed = desk.lent.desk_pads(&none);
        let keys: Vec<&str> = listed.iter().map(|pad| pad.key.as_str()).collect();
        assert_eq!(keys, ["bt-28de-1303-a0b1c2000001"]);
        let refused = |key: &str| desk.lent.lendable_pad(key, &none).unwrap_err().code;
        assert_eq!(refused("bt-046d-b35b-a0b1c2000002"), "pad_not_a_controller");
        assert_eq!(refused("bt-054c-0ce6-a0b1c2000003"), "pad_not_present");
        assert_eq!(refused("bt-054c-0ce6-000000000000"), "pad_not_present");
    }

    /// Settling writes every lend's record from the ledger and cycles only the keys asked; once
    /// no lend is left, the records and their directory go.
    #[test]
    fn settle_writes_every_record_and_cycles_the_keys_asked() {
        let desk = Desk::new();
        let one = desk.plug(
            &format!("{XHCI}/3-1"),
            DUALSENSE,
            Some("ONE"),
            &[(PAD, true)],
        );
        let two = desk.plug(
            &format!("{XHCI}/3-2"),
            DUALSENSE,
            Some("TWO"),
            &[(PAD, true)],
        );
        let [k1, k2, gone] = ["ONE", "TWO", "GONE"].map(|s| format!("usb-054c-0ce6-s-{s}"));
        let lends = ledger(vec![
            seat(1, RuntimeStatus::running(), &[&k1]),
            seat(2, RuntimeStatus::stopped(), &[&k2, &gone]),
        ]);
        let dir = desk.records();
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("usb-054c-0ce6-s-OLD"), "pf-seat-3\n").unwrap();
        desk.lent
            .settle(&lends, &[k1.clone(), gone.clone()])
            .unwrap();
        let held = |key: &str| record(dir, key).map(|r| r.holder);
        assert_eq!(held(&k1).as_deref(), Some("pf-seat-1"));
        assert_eq!(held(&k2).as_deref(), Some(PARKED));
        assert_eq!(held(&gone).as_deref(), Some(PARKED), "unplugged");
        assert_eq!(
            std::fs::read_dir(dir).unwrap().count(),
            3,
            "no lend backs the old one"
        );
        let mode = |path: &Path| std::fs::metadata(path).unwrap().mode() & 0o777;
        assert_eq!((mode(dir), mode(&dir.join(&k1))), (0o700, 0o600));
        assert!(desk.cycled(&one.dev));
        assert!(desk.poked(&one.dev), "the device's own node follows");
        assert!(!desk.cycled(&two.dev), "not asked");
        desk.lent.settle(&lends, std::slice::from_ref(&k1)).unwrap();
        assert!(!desk.cycled(&one.dev), "its record stood: cycled already");

        desk.lent.settle(&Ledger::default(), &[k1]).unwrap();
        assert!(!dir.exists(), "no lend left");
        assert!(desk.cycled(&one.dev));
    }

    /// A lend makes the pad's own node root's alone, mode 0600, and its cycle follows once udev
    /// refuses the node. The fake's unbind is a file write, so the order shows only on a box.
    /// Root only: the node goes to root.
    #[test]
    fn a_lent_pad_s_own_node_is_root_s_from_its_cycle() {
        if !rustix::process::geteuid().is_root() {
            return;
        }
        let desk = Desk::new();
        let pad = desk.plug(
            &format!("{XHCI}/3-1"),
            DUALSENSE,
            Some("ONE"),
            &[(PAD, true)],
        );
        let uevent = "MAJOR=189\nMINOR=257\nDEVNAME=bus/usb/003/002\nDEVTYPE=usb_device\n";
        desk.set(&pad.dev, "uevent", uevent);
        let node = desk.temp.path().join("dev/bus/usb/003/002");
        std::fs::create_dir_all(node.parent().unwrap()).unwrap();
        std::fs::write(&node, "").unwrap();
        std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o664)).unwrap();
        std::os::unix::fs::chown(&node, Some(1000), Some(1000)).unwrap();
        let db = desk.lent.udev.join("c189:257");
        std::fs::write(&db, format!("{REFUSED_SEAT}\n")).unwrap();
        let key = "usb-054c-0ce6-s-ONE";
        let lends = ledger(vec![seat(1, RuntimeStatus::running(), &[key])]);
        desk.lent.settle(&lends, &[key.to_owned()]).unwrap();
        assert!(desk.cycled(&pad.dev));
        let meta = std::fs::metadata(&node).unwrap();
        assert_eq!((meta.mode() & 0o777, meta.uid(), meta.gid()), (0o600, 0, 0));
    }

    /// A seat's pads follow it: parked while it is down, live while it runs, the desk's once it
    /// is removed. A second call with nothing changed writes nothing and cycles nothing.
    #[test]
    fn a_seat_s_pads_follow_it_and_a_repeat_changes_nothing() {
        let desk = Desk::new();
        let pad = desk.plug(
            &format!("{XHCI}/3-1"),
            DUALSENSE,
            Some("ONE"),
            &[(PAD, true)],
        );
        let key = "usb-054c-0ce6-s-ONE";
        let row = seat(1, RuntimeStatus::stopped(), &[key]);
        let file = desk.records().join(key);
        let written = || std::fs::metadata(&file).unwrap().ino();
        let lent = &desk.lent;
        let held = || record(desk.records(), key).map(|r| r.holder);
        let parked = Some(PARKED.to_owned());
        let live = Some("pf-seat-1".to_owned());

        lent.set_live(&row, false, false);
        assert_eq!(
            (held(), desk.cycled(&pad.dev)),
            (parked.clone(), true),
            "no record yet"
        );
        let at = written();
        lent.set_live(&row, false, false);
        assert_eq!(
            (written(), desk.cycled(&pad.dev)),
            (at, false),
            "parked again"
        );

        lent.set_live(&row, true, true);
        let started = (held(), desk.cycled(&pad.dev), desk.refreshed(&pad));
        assert_eq!(
            started,
            (live.clone(), false, true),
            "a start from parked re-runs the rules"
        );
        let at = written();
        lent.set_live(&row, true, false);
        let again = (written(), desk.cycled(&pad.dev), desk.refreshed(&pad));
        assert_eq!(again, (at, false, false), "running, as recorded");

        lent.set_live(&row, false, false);
        assert_eq!((held(), desk.cycled(&pad.dev)), (parked, true), "stopped");
        lent.set_live(&row, true, false);
        let found = (held(), desk.cycled(&pad.dev), desk.refreshed(&pad));
        assert_eq!(found, (live.clone(), true, false), "found running");

        lent.release(&row);
        assert!(!desk.records().exists() && desk.cycled(&pad.dev), "removed");
        lent.release(&row);
        assert!(!desk.cycled(&pad.dev), "removed again");
        lent.set_live(&row, true, true);
        assert_eq!(
            (held(), desk.cycled(&pad.dev)),
            (live, true),
            "a start with no record"
        );
    }

    /// The backend levels a row's pads with the state it reconciles.
    #[test]
    fn reconcile_parks_a_stopped_seat_s_pads() {
        let desk = Desk::new();
        let pad = desk.plug(
            &format!("{XHCI}/3-1"),
            DUALSENSE,
            Some("ONE"),
            &[(PAD, true)],
        );
        let key = "usb-054c-0ce6-s-ONE";
        let backend = super::super::LinuxBackend::detached(desk.temp.path(), desk.temp.path());
        let row = seat(1, RuntimeStatus::running(), &[key]);
        backend.reconcile(&row, &RuntimeStatus::stopped());
        let parked = record(desk.records(), key).map(|r| r.holder);
        assert_eq!(parked.as_deref(), Some(PARKED));
        assert!(desk.cycled(&pad.dev));
        let listed = backend.desk_pads(&ledger(vec![row])).unwrap();
        assert_eq!(listed[0].key, key);
    }

    /// On a box with the udev rules installed. `PF_LENT_LIVE_KEY` is the key of an attached pad
    /// nobody needs for the next seconds, `PF_LENT_LIVE_USER` a local account. The pad goes from
    /// the desk to the account, to nobody, and back; a handle the desk had open dies at the lend.
    #[test]
    #[ignore = "needs root and an attached pad, which it hands over"]
    fn an_attached_pad_changes_hands() {
        let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("set {name}"));
        let (key, user) = (var("PF_LENT_LIVE_KEY"), var("PF_LENT_LIVE_USER"));
        let account = super::super::accounts::lookup(&user).unwrap();
        let uid = account.expect("a local account").uid;
        let lent = Lent::under(Path::new("/"));
        let device = || {
            let found = present(&lent.sys)
                .into_iter()
                .find(|d| d.lent_as(&key, None, &[]));
            found.expect("the pad is attached")
        };
        let nodes = || {
            let mut nodes = Vec::new();
            walk(&device().dir, &mut |dir| {
                let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or("");
                let at = |bus: &str| lent.devfs.join(bus).join(name);
                match name.trim_end_matches(|c: char| c.is_ascii_digit()) {
                    "hidraw" if name != "hidraw" => nodes.push(at("")),
                    "event" | "js" => nodes.push(at("input")),
                    _ => {}
                }
            });
            nodes
        };
        // Each node's owner and mode, once every node has them, or as they are after 3 s.
        let settled = |owner: Option<u32>| {
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                let stats: Vec<_> = nodes()
                    .into_iter()
                    .map(|n| (std::fs::metadata(&n), n))
                    .collect();
                let right = |m: &std::fs::Metadata| match owner {
                    Some(uid) => m.uid() == uid && m.mode() & 0o777 == 0o600,
                    None => m.uid() == 0 && m.mode() & 0o060 == 0o060,
                };
                let all = stats.iter().all(|(m, _)| m.as_ref().is_ok_and(right));
                if !stats.is_empty() && all {
                    return stats.len();
                }
                assert!(Instant::now() < deadline, "not {owner:?}'s: {stats:?}");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let row = |state| {
            let mut seat = seat(1, RuntimeStatus::default(), &[&key]);
            seat.runtime.state = state;
            seat.account.clone_from(&user);
            ledger(vec![seat])
        };
        let keys = [key.clone()];
        let at_desk = settled(None);
        lent.lendable_pad(&key, &Ledger::default()).unwrap();
        let hidraw = nodes()
            .into_iter()
            .find(|n| n.to_string_lossy().contains("hidraw"));
        let mut open = std::fs::File::open(hidraw.expect("a hidraw node")).unwrap();

        lent.settle(&row(RuntimeState::Running), &keys).unwrap();
        assert_eq!(settled(Some(uid)), at_desk);
        let dead = std::io::Read::read(&mut open, &mut [0; 64]).unwrap_err();
        assert_eq!(
            dead.raw_os_error(),
            Some(rustix::io::Errno::IO.raw_os_error())
        );
        lent.settle(&row(RuntimeState::Stopped), &keys).unwrap();
        assert_eq!(settled(Some(0)), at_desk);
        lent.settle(&Ledger::default(), &keys).unwrap();
        assert_eq!(settled(None), at_desk);
        assert!(!lent.dir.exists());
    }

    #[test]
    fn only_a_directory_root_s_alone_is_trusted() {
        let temp = tempfile::tempdir().unwrap();
        let dir = |name: &str, mode: u32| {
            let dir = temp.path().join(name);
            std::fs::create_dir(&dir).unwrap();
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode)).unwrap();
            dir
        };
        let open = dir("open", 0o755);
        assert!(!trusted(&open), "others may read it");
        let link = temp.path().join("link");
        std::os::unix::fs::symlink(dir("closed", 0o700), &link).unwrap();
        assert!(!trusted(&link), "a link");
        assert!(!trusted(&temp.path().join("missing")));
        let root = rustix::process::geteuid().as_raw() == 0;
        assert_eq!(trusted(&temp.path().join("closed")), root, "root's alone");
    }

    #[test]
    fn the_interface_gate_takes_pads_and_refuses_nics_and_storage() {
        let cases = [
            ((0x03, 0x00, 0x00), true, "HID"),
            ((0xff, 0x00, 0x00), true, "vendor"),
            ((0x02, 0x02, 0x00), true, "CDC-ACM"),
            ((0x0a, 0x00, 0x00), true, "CDC data"),
            ((0x01, 0x02, 0x00), true, "audio"),
            ((0x02, 0x02, 0xff), false, "RNDIS"),
            ((0x02, 0x06, 0x00), false, "CDC ethernet"),
            ((0x08, 0x06, 0x50), false, "mass storage"),
            ((0x09, 0x00, 0x00), false, "hub"),
        ];
        for ((class, sub, protocol), allowed, what) in cases {
            assert_eq!(interface_allowed(class, sub, protocol), allowed, "{what}");
        }
    }
}
