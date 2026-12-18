//! The BlueZ backend: one thread that owns a system-bus connection and runs every call.
//!
//! A pair registers this connection's own agent (`NoInputNoOutput`) for the length of the pair
//! and never asks BlueZ to make it the default agent, so BlueZ asks it about our pair and nothing
//! else. The agent accepts only the device being paired. A pair is `Pair`, then
//! `Trusted = true`, then `Connect`. BlueZ ends the search itself when the connection closes, so
//! a crash leaves nothing searching.
//!
//! An object path under `/org/bluez` holds the device's address. Paths stay in this file, and a
//! log line names a D-Bus error by its name alone, because its text may hold the path.

use crate::filter::{is_controller, offer, DeviceProps};
use crate::state::{adapter_state, sandbox_lacks_name, Read, Search};
use crate::{lock, Adapter, Cmd, DeviceId, Found, Pair, PairStep, Shared};
use std::collections::HashMap;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};
use tracing::{debug, info, warn};
use zbus::blocking::Connection;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};
use zbus::DBusError;

pub(crate) const FIRST: Adapter = Adapter::NoAdapter;

const BLUEZ: &str = "org.bluez";
const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const AGENT_PATH: &str = "/io/unom/punktfunk/BluetoothAgent";
/// How often a running search reads the found devices again.
const TICK: Duration = Duration::from_secs(1);
/// A pair waits for the person at the controller; BlueZ answers well within this.
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// A controller often connects back by itself after a pair, so our `Connect` can fail while it
/// does. This long after such a failure the worker checks whether it is connected.
const CONNECT_BACK: Duration = Duration::from_secs(3);

type Props = HashMap<String, OwnedValue>;

pub(crate) fn spawn(shared: Arc<Mutex<Shared>>, rx: mpsc::Receiver<Cmd>) {
    let run = move || Worker::new(shared).run(rx);
    if let Err(e) = std::thread::Builder::new()
        .name("pf-bluetooth".into())
        .spawn(run)
    {
        warn!(error = %e, "bluetooth worker did not start");
    }
}

struct Worker {
    shared: Arc<Mutex<Shared>>,
    bus: Option<Connection>,
    adapter: Option<OwnedObjectPath>,
    read: Read,
    search: Search,
    discovering: bool,
    devices: HashMap<DeviceId, OwnedObjectPath>,
    found: Vec<Found>,
    pair: Option<Pair>,
    /// The device the agent accepts, while a pair runs.
    pairing: Arc<Mutex<Option<OwnedObjectPath>>>,
}

impl Worker {
    fn new(shared: Arc<Mutex<Shared>>) -> Worker {
        Worker {
            shared,
            bus: None,
            adapter: None,
            read: Read::NoAdapter,
            search: Search::Idle,
            discovering: false,
            devices: HashMap::new(),
            found: Vec::new(),
            pair: None,
            pairing: Arc::default(),
        }
    }

    fn run(mut self, rx: mpsc::Receiver<Cmd>) {
        self.read();
        loop {
            let cmd = if self.search.ticks() {
                match rx.recv_timeout(TICK) {
                    Ok(cmd) => Some(cmd),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            } else {
                match rx.recv() {
                    Ok(cmd) => Some(cmd),
                    Err(_) => break,
                }
            };
            let now = Instant::now();
            match cmd {
                Some(Cmd::Scan(true)) => self.search = self.search.renew(now),
                Some(Cmd::Scan(false)) => self.search = Search::Idle,
                Some(Cmd::Pair(id)) => self.pair(id),
                Some(Cmd::TurnOff(id)) => self.device_call(id, "Disconnect", "turn off"),
                Some(Cmd::Forget(id)) => self.forget(id),
                Some(Cmd::PowerOn) => self.power_on(),
                Some(Cmd::Refresh) | None => {}
            }
            self.search = self.search.tick(now);
            self.discover();
            self.read();
        }
        self.search = Search::Idle;
        self.discover();
    }

    fn bus(&mut self) -> zbus::Result<Connection> {
        if let Some(bus) = &self.bus {
            return Ok(bus.clone());
        }
        let agent = Agent {
            pairing: self.pairing.clone(),
        };
        let bus = zbus::blocking::connection::Builder::system()?
            .method_timeout(CALL_TIMEOUT)
            .serve_at(AGENT_PATH, agent)?
            .build()?;
        self.bus = Some(bus.clone());
        Ok(bus)
    }

    fn call<B>(&mut self, path: &str, iface: &str, method: &str, body: &B) -> zbus::Result<()>
    where
        B: zbus::export::serde::Serialize + zbus::zvariant::DynamicType,
    {
        self.bus()?
            .call_method(Some(BLUEZ), path, Some(iface), method, body)
            .map(drop)
    }

    /// Reads the adapter and every device BlueZ knows, then publishes a snapshot.
    fn read(&mut self) {
        match self.objects() {
            Ok(objects) => self.take(objects),
            Err(e) => {
                if self.bus.is_some() {
                    debug!(cause = %cause(&e), "bluetooth service did not answer");
                }
                self.bus = None;
                self.adapter = None;
                self.discovering = false;
                let info = std::fs::read_to_string("/.flatpak-info").ok();
                self.read = Read::NoBus {
                    sandbox_lacks_name: sandbox_lacks_name(info.as_deref()),
                };
                self.found.clear();
            }
        }
        let mut shared = lock(&self.shared);
        shared.snapshot.adapter = adapter_state(self.read, self.search.searching());
        shared.snapshot.found = self.found.clone();
    }

    fn objects(&mut self) -> zbus::Result<zbus::fdo::ManagedObjects> {
        let bus = self.bus()?;
        let manager = zbus::blocking::fdo::ObjectManagerProxy::new(&bus, BLUEZ, "/")?;
        Ok(manager.get_managed_objects()?)
    }

    fn take(&mut self, objects: zbus::fdo::ManagedObjects) {
        let iface = |ifaces: &HashMap<_, Props>, name: &str| {
            ifaces
                .iter()
                .find(|(k, _): &(&zbus::names::OwnedInterfaceName, _)| k.as_str() == name)
                .map(|(_, v)| v.clone())
        };
        let adapter = objects
            .iter()
            .filter_map(|(path, ifaces)| Some((path, iface(ifaces, ADAPTER)?)))
            .min_by(|a, b| a.0.as_str().cmp(b.0.as_str()));
        self.read = match &adapter {
            Some((_, props)) => Read::Adapter {
                powered: boolean(props, "Powered"),
            },
            None => Read::NoAdapter,
        };
        self.adapter = adapter.map(|(path, _)| path.clone());
        let searching = self.search.searching();
        self.devices.clear();
        self.found.clear();
        for (path, ifaces) in &objects {
            let Some(props) = iface(ifaces, DEVICE) else {
                continue;
            };
            let Some(id) = string(&props, "Address").and_then(|a| DeviceId::from_address(&a))
            else {
                continue;
            };
            // Only a controller resolves for pair, turn off and forget.
            let props = device_props(&props);
            if !is_controller(&props) {
                continue;
            }
            self.devices.insert(id, path.clone());
            if let Some((name, family)) = offer(&props).filter(|_| searching) {
                self.found.push(Found { id, name, family });
            }
        }
        self.found
            .sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
    }

    /// Starts or stops BlueZ's discovery so that it runs exactly while the search does.
    fn discover(&mut self) {
        let want = self.search.searching() && self.read == Read::Adapter { powered: true };
        let Some(adapter) = self.adapter.clone().filter(|_| want != self.discovering) else {
            return;
        };
        let method = if want {
            "StartDiscovery"
        } else {
            "StopDiscovery"
        };
        // Set either way: a refused start is not retried every second.
        self.discovering = want;
        match self.call(adapter.as_str(), ADAPTER, method, &()) {
            Ok(()) => info!(searching = want, "bluetooth search changed"),
            Err(e) => {
                warn!(cause = %cause(&e), searching = want, "bluetooth search did not change")
            }
        }
    }

    fn path(&mut self, id: DeviceId) -> Option<OwnedObjectPath> {
        if !self.devices.contains_key(&id) {
            self.read();
        }
        self.devices.get(&id).cloned()
    }

    /// The snapshot's pair is written here and by [`crate::Bluetooth::pair`] alone: a read
    /// between them would show the last pair's outcome as the new pair's.
    fn set_pair(&mut self, id: DeviceId, step: PairStep) {
        self.pair = Some(Pair { id, step });
        lock(&self.shared).snapshot.pair = self.pair;
    }

    fn pair(&mut self, id: DeviceId) {
        let Some(path) = self.path(id) else {
            warn!("bluetooth pair asked for no controller BlueZ knows");
            return self.set_pair(id, PairStep::Failed);
        };
        self.set_pair(id, PairStep::Pairing);
        // Discovery slows a pair down. The loop's next `discover` starts it again while the
        // search still runs.
        if let Some(adapter) = self.adapter.clone().filter(|_| self.discovering) {
            self.discovering = false;
            let _ = self.call(adapter.as_str(), ADAPTER, "StopDiscovery", &());
        }
        *lock(&self.pairing) = Some(path.clone());
        let result = self.pair_steps(id, &path);
        *lock(&self.pairing) = None;
        match result {
            Ok(()) => {
                info!(family = ?self.family(id), "bluetooth controller paired");
                self.set_pair(id, PairStep::Done);
            }
            Err(e) => {
                warn!(cause = %cause(&e), "bluetooth controller pair did not finish");
                let _ = self.call(path.as_str(), DEVICE, "CancelPairing", &());
                self.set_pair(id, PairStep::Failed);
            }
        }
    }

    fn pair_steps(&mut self, id: DeviceId, path: &OwnedObjectPath) -> zbus::Result<()> {
        let agent = ObjectPath::from_static_str_unchecked(AGENT_PATH);
        let manager = "org.bluez.AgentManager1";
        match self.call(
            "/org/bluez",
            manager,
            "RegisterAgent",
            &(&agent, "NoInputNoOutput"),
        ) {
            Err(e) if error_name(&e).as_deref() != Some("org.bluez.Error.AlreadyExists") => {
                return Err(e);
            }
            _ => {}
        }
        let paired = self.call(path.as_str(), DEVICE, "Pair", &());
        let _ = self.call("/org/bluez", manager, "UnregisterAgent", &(&agent,));
        paired?;
        let trusted = (DEVICE, "Trusted", Value::from(true));
        self.call(path.as_str(), PROPERTIES, "Set", &trusted)?;
        self.set_pair(id, PairStep::Connecting);
        if let Err(e) = self.call(path.as_str(), DEVICE, "Connect", &()) {
            std::thread::sleep(CONNECT_BACK);
            if !self.connected(path) {
                return Err(e);
            }
        }
        Ok(())
    }

    fn connected(&mut self, path: &OwnedObjectPath) -> bool {
        let Ok(bus) = self.bus() else { return false };
        let answer = bus.call_method(
            Some(BLUEZ),
            path.as_str(),
            Some(PROPERTIES),
            "Get",
            &(DEVICE, "Connected"),
        );
        answer
            .ok()
            .and_then(|m| m.body().deserialize::<OwnedValue>().ok())
            .and_then(|v| bool::try_from(&*v).ok())
            .unwrap_or(false)
    }

    fn family(&self, id: DeviceId) -> Option<crate::Family> {
        self.found.iter().find(|f| f.id == id).map(|f| f.family)
    }

    fn device_call(&mut self, id: DeviceId, method: &str, what: &str) {
        let Some(path) = self.path(id) else {
            return warn!(what, "bluetooth call asked for no controller BlueZ knows");
        };
        match self.call(path.as_str(), DEVICE, method, &()) {
            Ok(()) => info!(what, "bluetooth controller call done"),
            Err(e) => warn!(what, cause = %cause(&e), "bluetooth controller call did not finish"),
        }
    }

    fn forget(&mut self, id: DeviceId) {
        let (Some(path), Some(adapter)) = (self.path(id), self.adapter.clone()) else {
            return warn!("bluetooth forget asked for no controller BlueZ knows");
        };
        match self.call(adapter.as_str(), ADAPTER, "RemoveDevice", &(&path,)) {
            Ok(()) => info!("bluetooth controller forgotten"),
            Err(e) => warn!(cause = %cause(&e), "bluetooth forget did not finish"),
        }
    }

    fn power_on(&mut self) {
        let Some(adapter) = self.adapter.clone() else {
            return;
        };
        let powered = (ADAPTER, "Powered", Value::from(true));
        match self.call(adapter.as_str(), PROPERTIES, "Set", &powered) {
            Ok(()) => info!("bluetooth adapter switched on"),
            Err(e) => warn!(cause = %cause(&e), "bluetooth adapter did not switch on"),
        }
    }
}

/// The pairing agent BlueZ asks during our `Pair`. It asks the person nothing.
struct Agent {
    pairing: Arc<Mutex<Option<OwnedObjectPath>>>,
}

impl Agent {
    fn ours(&self, device: &OwnedObjectPath) -> zbus::fdo::Result<()> {
        if lock(&self.pairing).as_ref() == Some(device) {
            Ok(())
        } else {
            Err(zbus::fdo::Error::AccessDenied(
                "not the device being paired".into(),
            ))
        }
    }
}

fn rejected<T>() -> zbus::fdo::Result<T> {
    Err(zbus::fdo::Error::NotSupported(
        "this agent takes no code".into(),
    ))
}

#[zbus::interface(name = "org.bluez.Agent1")]
impl Agent {
    fn release(&self) {}

    fn request_confirmation(
        &self,
        device: OwnedObjectPath,
        _passkey: u32,
    ) -> zbus::fdo::Result<()> {
        self.ours(&device)
    }

    fn request_authorization(&self, device: OwnedObjectPath) -> zbus::fdo::Result<()> {
        self.ours(&device)
    }

    fn authorize_service(&self, device: OwnedObjectPath, _uuid: String) -> zbus::fdo::Result<()> {
        self.ours(&device)
    }

    fn request_pin_code(&self, _device: OwnedObjectPath) -> zbus::fdo::Result<String> {
        rejected()
    }

    fn request_passkey(&self, _device: OwnedObjectPath) -> zbus::fdo::Result<u32> {
        rejected()
    }

    fn display_pin_code(
        &self,
        _device: OwnedObjectPath,
        _pincode: String,
    ) -> zbus::fdo::Result<()> {
        rejected()
    }

    fn display_passkey(&self, _device: OwnedObjectPath, _passkey: u32, _entered: u16) {}

    fn cancel(&self) {}
}

fn device_props(p: &Props) -> DeviceProps {
    DeviceProps {
        name: string(p, "Name"),
        class: p.get("Class").and_then(|v| u32::try_from(&**v).ok()),
        appearance: p.get("Appearance").and_then(|v| u16::try_from(&**v).ok()),
        icon: string(p, "Icon"),
        uuids: match p.get("UUIDs").map(|v| &**v) {
            Some(Value::Array(a)) => a
                .iter()
                .filter_map(|u| <&str>::try_from(u).ok())
                .map(Into::into)
                .collect(),
            _ => Vec::new(),
        },
        modalias: string(p, "Modalias"),
        paired: boolean(p, "Paired"),
        heard: p.contains_key("RSSI"),
    }
}

fn string(p: &Props, key: &str) -> Option<String> {
    p.get(key)
        .and_then(|v| <&str>::try_from(&**v).ok())
        .map(Into::into)
}

fn boolean(p: &Props, key: &str) -> bool {
    p.get(key)
        .and_then(|v| bool::try_from(&**v).ok())
        .unwrap_or(false)
}

fn error_name(e: &zbus::Error) -> Option<String> {
    match e {
        zbus::Error::MethodError(name, _, _) => Some(name.to_string()),
        zbus::Error::FDO(e) => Some(e.name().to_string()),
        _ => None,
    }
}

/// A D-Bus error for a log line: its name, never its text.
fn cause(e: &zbus::Error) -> String {
    error_name(e).unwrap_or_else(|| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(v: Value<'_>) -> OwnedValue {
        OwnedValue::try_from(v).unwrap()
    }

    #[test]
    fn bluez_properties_become_device_props() {
        let uuids = vec!["00001124-0000-1000-8000-00805f9b34fb"];
        let props: Props = [
            ("Name", value(Value::from("DualSense Wireless Controller"))),
            ("Class", value(Value::from(0x002508u32))),
            ("UUIDs", value(Value::from(uuids))),
            ("Modalias", value(Value::from("usb:v054Cp0CE6d0100"))),
            ("Paired", value(Value::from(false))),
            ("RSSI", value(Value::from(-60i16))),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
        let d = device_props(&props);
        assert_eq!(d.class, Some(0x002508));
        assert_eq!(d.uuids.len(), 1);
        assert!(d.heard && !d.paired);
        assert_eq!(
            offer(&d),
            Some((
                "DualSense Wireless Controller".into(),
                crate::Family::PlayStation
            ))
        );
    }

    fn device(
        address: &str,
        fields: Vec<(&str, Value<'_>)>,
    ) -> HashMap<zbus::names::OwnedInterfaceName, Props> {
        let props = [("Address", Value::from(address))]
            .into_iter()
            .chain(fields)
            .map(|(k, v)| (k.to_owned(), value(v)))
            .collect();
        [(DEVICE.try_into().unwrap(), props)].into()
    }

    #[test]
    fn forget_and_turn_off_resolve_only_a_controller() {
        let (headset, pad) = ("0A:0B:0C:0D:0E:0F", "0A:0B:0C:0D:0E:10");
        let objects = [
            (
                "/org/bluez/hci0/dev_a",
                device(
                    headset,
                    vec![
                        ("Name", Value::from("WH-1000XM5")),
                        ("Class", Value::from(0x240404u32)),
                        ("Paired", Value::from(true)),
                    ],
                ),
            ),
            (
                "/org/bluez/hci0/dev_b",
                device(
                    pad,
                    vec![
                        ("Name", Value::from("DualSense Wireless Controller")),
                        ("Class", Value::from(0x002508u32)),
                        ("Modalias", Value::from("usb:v054Cp0CE6d0100")),
                        ("Paired", Value::from(true)),
                    ],
                ),
            ),
        ]
        .into_iter()
        .map(|(path, ifaces)| (OwnedObjectPath::try_from(path).unwrap(), ifaces))
        .collect();
        let shared = Shared {
            snapshot: crate::Snapshot {
                adapter: FIRST,
                found: Vec::new(),
                pair: None,
            },
            asked: None,
        };
        let mut worker = Worker::new(Arc::new(Mutex::new(shared)));
        worker.take(objects);
        let id = |a| DeviceId::from_address(a).unwrap();
        assert!(
            !worker.devices.contains_key(&id(headset)),
            "a headset is no controller"
        );
        assert!(
            worker.devices.contains_key(&id(pad)),
            "a DualSense is a controller"
        );
    }
}
