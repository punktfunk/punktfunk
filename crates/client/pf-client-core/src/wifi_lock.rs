//! Keeps this device's Wi-Fi on its access point for a stream. Linux with NetworkManager.
//!
//! On a network a device has joined through more than one access point, NetworkManager has
//! wpa_supplicant scan every channel every five minutes. A scan takes the radio away for
//! seconds (`punktfunk_core::transport::wifi_scan`). A connection made from a profile that
//! names one access point gets no such scan, and NetworkManager decides that only when it
//! connects.
//!
//! [`lock`] names the access point in the profile, in memory only, reconnects, and takes the
//! name out again. The live connection keeps the lock until the device next reconnects: after
//! sleep or a lost link it connects as it always did. The reconnect takes about eight seconds
//! without network, and the saved profile is never written.
//!
//! The player turns it on: the `wifi_lock` setting, which the console and the desktop app also
//! offer once after a stream that a scan stalled.

use anyhow::{bail, ensure, Context};
use punktfunk_core::transport::{ifinfo, IFACE_KIND_WIFI};
use std::collections::HashMap;
use std::net::ToSocketAddrs;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use zbus::blocking::Connection;
use zbus::zvariant::{DynamicType, ObjectPath, OwnedObjectPath, OwnedValue, Type, Value};

const NM: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";
const SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
const SETTINGS: &str = "org.freedesktop.NetworkManager.Settings";
const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const ACCESS_POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";
const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
const PROFILE: &str = "org.freedesktop.NetworkManager.Settings.Connection";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const WIFI: &str = "802-11-wireless";
/// `Update2`: keep the change in memory and leave the saved profile as it is.
const IN_MEMORY: u32 = 0x2;
/// `Connection.Active.State`: on its way up, and up.
const ACTIVATING: u32 = 1;
const ACTIVATED: u32 = 2;
/// A reconnect takes eight seconds on a Steam Deck. Past this it failed.
const RECONNECT_WAIT: Duration = Duration::from_secs(25);

/// A profile as NetworkManager hands it out: parts, each a map of keys.
type Profile = HashMap<String, HashMap<String, OwnedValue>>;

/// What [`lock`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum Lock {
    /// The live connection named its access point already. Nothing changed.
    Held,
    /// The device reconnected with its access point named.
    Taken,
}

/// The Wi-Fi interface's device, the profile it is connected from and the access point it is
/// on, as NetworkManager holds them.
struct Target {
    bus: Connection,
    device: OwnedObjectPath,
    profile: OwnedObjectPath,
    bssid: Vec<u8>,
}

fn call<B, R>(bus: &Connection, path: &str, iface: &str, method: &str, body: &B) -> zbus::Result<R>
where
    B: serde::Serialize + DynamicType,
    R: serde::de::DeserializeOwned + Type,
{
    let reply = bus.call_method(Some(NM), path, Some(iface), method, body)?;
    reply.body().deserialize()
}

fn prop<T: TryFrom<OwnedValue>>(
    bus: &Connection,
    path: &str,
    iface: &str,
    name: &str,
) -> Option<T> {
    let value: OwnedValue = call(bus, path, PROPERTIES, "Get", &(iface, name)).ok()?;
    T::try_from(value).ok()
}

/// `AA:BB:CC:DD:EE:FF` as its six bytes.
fn parse_mac(text: &str) -> Option<Vec<u8>> {
    let bytes: Option<Vec<u8>> = text
        .split(':')
        .map(|part| {
            u8::from_str_radix(part, 16)
                .ok()
                .filter(|_| part.len() == 2)
        })
        .collect();
    bytes.filter(|b| b.len() == 6)
}

fn target(iface: &str) -> Option<Target> {
    let bus = Connection::system().ok()?;
    let device: OwnedObjectPath = call(&bus, NM_PATH, NM, "GetDeviceByIpIface", &(iface,)).ok()?;
    let active: OwnedObjectPath = prop(&bus, device.as_str(), DEVICE, "ActiveConnection")?;
    let profile: OwnedObjectPath = prop(&bus, active.as_str(), ACTIVE, "Connection")?;
    let ap: OwnedObjectPath = prop(&bus, device.as_str(), WIRELESS, "ActiveAccessPoint")?;
    let bssid = parse_mac(&prop::<String>(
        &bus,
        ap.as_str(),
        ACCESS_POINT,
        "HwAddress",
    )?)?;
    Some(Target {
        bus,
        device,
        profile,
        bssid,
    })
}

/// Whether NetworkManager lets this process change a profile and reconnect without asking
/// for a password.
fn permitted(bus: &Connection) -> bool {
    let all: HashMap<String, String> =
        call(bus, NM_PATH, NM, "GetPermissions", &()).unwrap_or_default();
    let yes = |name: &str| all.get(&format!("{NM}.{name}")).is_some_and(|v| v == "yes");
    yes("network-control") && yes("settings.modify.system")
}

/// Whether the connection in force names its access point: then it has no background scan.
fn held(t: &Target) -> bool {
    let applied: zbus::Result<(Profile, u64)> = call(
        &t.bus,
        t.device.as_str(),
        DEVICE,
        "GetAppliedConnection",
        &(0u32,),
    );
    applied.is_ok_and(|(p, _)| p.get(WIFI).is_some_and(|w| w.contains_key("bssid")))
}

fn update(bus: &Connection, profile: &str, settings: &Profile) -> zbus::Result<()> {
    let none = HashMap::<&str, Value>::new();
    let _: HashMap<String, OwnedValue> = call(
        bus,
        profile,
        PROFILE,
        "Update2",
        &(settings, IN_MEMORY, none),
    )?;
    Ok(())
}

/// Connect the device from its profile again and wait until it is up.
fn reconnect(t: &Target) -> anyhow::Result<()> {
    let any = ObjectPath::try_from("/")?;
    let body = (&*t.profile, &*t.device, &any);
    let active: OwnedObjectPath = call(&t.bus, NM_PATH, NM, "ActivateConnection", &body)?;
    let until = Instant::now() + RECONNECT_WAIT;
    loop {
        match prop::<u32>(&t.bus, active.as_str(), ACTIVE, "State") {
            Some(ACTIVATED) => return Ok(()),
            Some(0 | ACTIVATING) => {}
            // Going down, or gone: NetworkManager gave the attempt up.
            _ => bail!("wifi reconnect went down"),
        }
        ensure!(Instant::now() < until, "wifi reconnect timed out");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Where a lock in the making is written down: the profile's UUID and the access point. A
/// client that dies inside [`lock`] leaves the name in the profile; [`clear_stale`] reads this.
fn marker() -> Option<PathBuf> {
    Some(crate::trust::config_dir().ok()?.join("wifi-lock"))
}

fn uuid_of(settings: &Profile) -> Option<String> {
    let value = settings.get("connection")?.get("uuid")?;
    <&str>::try_from(&**value).ok().map(str::to_owned)
}

fn bssid_of(settings: &Profile) -> Option<Vec<u8>> {
    let value = settings.get(WIFI)?.get("bssid")?.try_clone().ok()?;
    Vec::<u8>::try_from(value).ok()
}

/// Take out the access point a client that died inside [`lock`] left in a profile. Run once
/// as the app starts. A name the user put there is not this module's and stays.
pub fn clear_stale() {
    let Some(marker) = marker() else { return };
    let Ok(note) = std::fs::read_to_string(&marker) else {
        return;
    };
    let _ = std::fs::remove_file(&marker);
    let Some((uuid, mac)) = note.trim().split_once(' ') else {
        return;
    };
    let cleared = (|| -> Option<()> {
        let bus = Connection::system().ok()?;
        let profile: OwnedObjectPath = call(
            &bus,
            SETTINGS_PATH,
            SETTINGS,
            "GetConnectionByUuid",
            &(uuid,),
        )
        .ok()?;
        let mut settings: Profile =
            call(&bus, profile.as_str(), PROFILE, "GetSettings", &()).ok()?;
        if bssid_of(&settings) != parse_mac(mac) {
            return None;
        }
        settings.get_mut(WIFI)?.remove("bssid");
        update(&bus, profile.as_str(), &settings).ok()
    })();
    if cleared.is_some() {
        tracing::info!("took a leftover access point lock out of the Wi-Fi profile");
    }
}

/// `Device.DeviceType`: Wi-Fi.
const TYPE_WIFI: u32 = 2;

/// Whether this device can lock its Wi-Fi at all: NetworkManager runs a Wi-Fi device and asks
/// no password for the change. The setting's row and the offer after a stream show on this.
pub fn offered() -> bool {
    let Ok(bus) = Connection::system() else {
        return false;
    };
    let devices: Vec<OwnedObjectPath> =
        call(&bus, NM_PATH, NM, "GetDevices", &()).unwrap_or_default();
    let wifi =
        |d: &OwnedObjectPath| prop(&bus, d.as_str(), DEVICE, "DeviceType") == Some(TYPE_WIFI);
    devices.iter().any(wifi) && permitted(&bus)
}

/// Note in the settings that a scan stalled a stream, so the next interface the player sees
/// offers the lock. On its own thread: the caller feeds the decoder and the write may wait.
pub fn note_stall() {
    let write = || drop(crate::trust::Settings::update(|s| s.note_wifi_scan_stall()));
    let spawned = std::thread::Builder::new()
        .name("pf-wifi-scan".into())
        .spawn(write);
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "wifi scan note not written");
    }
}

/// Keep the Wi-Fi interface `iface` on the access point it is on. Blocks for the reconnect,
/// about eight seconds, unless the lock is [`Lock::Held`] already. On an error the profile is
/// as it was and the device is connected from it again.
pub fn lock(iface: &str) -> anyhow::Result<Lock> {
    let t = target(iface).context("find the Wi-Fi connection in NetworkManager")?;
    if held(&t) {
        return Ok(Lock::Held);
    }
    ensure!(permitted(&t.bus), "NetworkManager asks for a password");
    let profile = t.profile.as_str();
    let mut settings: Profile = call(&t.bus, profile, PROFILE, "GetSettings", &())?;
    let uuid = uuid_of(&settings).context("read the profile's UUID")?;
    let mac = t
        .bssid
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":");
    let wifi = settings
        .get_mut(WIFI)
        .context("read the profile's Wi-Fi part")?;
    wifi.insert("bssid".into(), Value::from(t.bssid.clone()).try_into()?);
    if let Some(marker) = marker() {
        let _ = std::fs::write(marker, format!("{uuid} {mac}"));
    }
    let locked = update(&t.bus, profile, &settings)
        .map_err(anyhow::Error::from)
        .and_then(|()| reconnect(&t));
    if let Some(wifi) = settings.get_mut(WIFI) {
        wifi.remove("bssid");
    }
    let cleared = update(&t.bus, profile, &settings);
    if cleared.is_ok() {
        if let Some(marker) = marker() {
            let _ = std::fs::remove_file(marker);
        }
    }
    if locked.is_err() {
        // The device may be off Wi-Fi now: connect it from the profile as it was.
        let _ = reconnect(&t);
    }
    locked.context("reconnect with the access point named")?;
    cleared.context("take the access point out of the profile")?;
    Ok(Lock::Taken)
}

/// The Wi-Fi interface a stream to `host` runs over; `None` on any other kind of link.
fn wifi_toward(host: &str, port: u16) -> Option<String> {
    let peer = (host, port).to_socket_addrs().ok()?.next()?.ip();
    let iface = ifinfo::iface_toward(peer)?;
    (ifinfo::link_facts_of(&iface).kind == IFACE_KIND_WIFI).then_some(iface)
}

/// Before a stream to `host` dials: take a leftover lock out, then lock the Wi-Fi the stream
/// runs over where the player's setting says so. Blocks for the reconnect. Never fails the
/// stream: a lock that did not apply is a line in the log.
pub fn for_stream(host: &str, port: u16) {
    // Two streams that start together take turns: the second finds the lock held.
    static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    clear_stale();
    if !crate::trust::Settings::load().wifi_lock {
        return;
    }
    let Some(iface) = wifi_toward(host, port) else {
        return;
    };
    let began = Instant::now();
    match lock(&iface) {
        Ok(Lock::Held) => tracing::info!(iface, "wifi is on one access point already"),
        Ok(Lock::Taken) => tracing::info!(
            iface,
            ms = began.elapsed().as_millis() as u64,
            "wifi locked to its access point"
        ),
        Err(e) => tracing::warn!(iface, error = format!("{e:#}"), "wifi lock did not apply"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mac_is_six_two_digit_bytes() {
        assert_eq!(
            parse_mac("E4:38:83:0A:ff:01"),
            Some(vec![0xe4, 0x38, 0x83, 0x0a, 0xff, 0x01])
        );
        for bad in [
            "",
            "E4:38:83:0A:FF",
            "E4:38:83:0A:FF:01:02",
            "E4:38:83:0A:FF:1",
            "E4-38-83-0A-FF-01",
            "ZZ:38:83:0A:FF:01",
        ] {
            assert_eq!(parse_mac(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_profile_says_its_uuid_and_its_lock() {
        let part = |pairs: Vec<(&str, Value)>| -> HashMap<String, OwnedValue> {
            let own = |(k, v): (&str, Value)| (k.to_owned(), OwnedValue::try_from(v).unwrap());
            pairs.into_iter().map(own).collect()
        };
        let mut profile = Profile::new();
        profile.insert(
            "connection".into(),
            part(vec![("uuid", Value::from("55616c43"))]),
        );
        profile.insert(
            WIFI.into(),
            part(vec![("mode", Value::from("infrastructure"))]),
        );
        assert_eq!(uuid_of(&profile).as_deref(), Some("55616c43"));
        assert_eq!(bssid_of(&profile), None);
        let mac = parse_mac("E4:38:83:0A:FF:01").unwrap();
        let wifi = profile.get_mut(WIFI).unwrap();
        wifi.insert("bssid".into(), Value::from(mac.clone()).try_into().unwrap());
        assert_eq!(bssid_of(&profile), Some(mac));
    }
}
