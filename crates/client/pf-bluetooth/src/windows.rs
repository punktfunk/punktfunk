//! The Windows backend: one thread that runs every WinRT call.
//!
//! The search is a `DeviceWatcher` over unpaired Bluetooth association endpoints. A pair stops
//! the watcher and waits until it has stopped: with the search running, Windows makes the link
//! key, the HID connection that follows fails, and Windows removes the pairing again. The pair
//! is WinRT custom pairing, which accepts the request in this process and shows no dialog. It
//! works only from the person's desktop session; from a service Windows refuses it.
//!
//! A `DeviceInformation` id holds the device's address. Ids stay in this file, and a log line
//! names an error by its code alone.

use crate::filter::{is_controller, offer, DeviceProps};
use crate::state::{adapter_state, Read, Search};
use crate::{lock, Adapter, Cmd, DeviceId, Found, Pair, PairStep, Shared};
use ::windows::core::{Interface, Ref, HSTRING};
use ::windows::Devices::Bluetooth::BluetoothAdapter;
use ::windows::Devices::Enumeration::{
    DeviceInformation, DeviceInformationCustomPairing, DeviceInformationKind,
    DeviceInformationUpdate, DevicePairingKinds, DevicePairingProtectionLevel,
    DevicePairingRequestedEventArgs, DevicePairingResultStatus, DeviceUnpairingResultStatus,
    DeviceWatcher, DeviceWatcherStatus,
};
use ::windows::Devices::Radios::{Radio, RadioState};
use ::windows::Foundation::{IPropertyValue, PropertyType, TypedEventHandler};
use std::collections::HashMap;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};
use tracing::{info, warn};
use windows_collections::IIterable;

pub(crate) const FIRST: Adapter = Adapter::NoAdapter;

/// Classic Bluetooth and Bluetooth LE association endpoints.
const BLUETOOTH: &str = "(System.Devices.Aep.ProtocolId:=\"{e0cbf06c-cd8b-4647-bb8a-263b43f0f974}\" OR System.Devices.Aep.ProtocolId:=\"{bb7bb05e-5972-42b5-94fc-76eaa7084d49}\")";
const ADDRESS: &str = "System.Devices.Aep.DeviceAddress";
const PAIRED: &str = "System.Devices.Aep.IsPaired";
const COD_MAJOR: &str = "System.Devices.Aep.Bluetooth.Cod.Major";
const COD_MINOR: &str = "System.Devices.Aep.Bluetooth.Cod.Minor";
const APPEARANCE: &str = "System.Devices.Aep.Bluetooth.Le.Appearance";
/// How often a running search reads the found devices again.
const TICK: Duration = Duration::from_secs(1);
/// A watcher stops within a few hundred milliseconds; a pair waits for it this long at most.
const STOP_WAIT: Duration = Duration::from_secs(3);
/// `IOCTL_BTH_DISCONNECT_DEVICE`, from bthioctl.h.
const DISCONNECT: u32 = 0x0041_000C;

type Seen = Arc<Mutex<HashMap<String, DeviceInformation>>>;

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
    read: Read,
    search: Search,
    watcher: Option<DeviceWatcher>,
    /// Windows refused to start this search; it is not asked again until the search ends.
    refused: bool,
    /// What the search has seen, by endpoint id. Kept while a pair restarts the watcher, so
    /// the other found controllers stay on the board.
    seen: Seen,
    devices: HashMap<DeviceId, DeviceInformation>,
    found: Vec<Found>,
}

impl Worker {
    fn new(shared: Arc<Mutex<Shared>>) -> Worker {
        Worker {
            shared,
            read: Read::NoAdapter,
            search: Search::Idle,
            watcher: None,
            refused: false,
            seen: Seen::default(),
            devices: HashMap::new(),
            found: Vec::new(),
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
                Some(Cmd::TurnOff(id)) => self.turn_off(id),
                Some(Cmd::Forget(id)) => self.forget(id),
                Some(Cmd::PowerOn) => self.power_on(),
                Some(Cmd::Refresh) | None => {}
            }
            self.search = self.search.tick(now);
            self.discover();
            self.read();
        }
        self.stop_watch();
    }

    /// Reads the adapter and what the search has seen, then publishes a snapshot.
    fn read(&mut self) {
        self.read = match radio().and_then(|r| r.State()) {
            Ok(state) => Read::Adapter {
                powered: state == RadioState::On,
            },
            Err(_) => Read::NoAdapter,
        };
        self.devices.clear();
        self.found.clear();
        let seen: Vec<DeviceInformation> = lock(&self.seen).values().cloned().collect();
        for di in seen {
            let Some(id) = text(&di, ADDRESS).and_then(|a| DeviceId::from_address(&a)) else {
                continue;
            };
            if let Some((name, family)) = offer(&device_props(&di)) {
                self.found.push(Found { id, name, family });
            }
            self.devices.insert(id, di);
        }
        self.found
            .sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        let mut shared = lock(&self.shared);
        shared.snapshot.adapter = adapter_state(self.read, self.search.searching());
        shared.snapshot.found = self.found.clone();
    }

    /// Starts or stops the watcher so that it runs exactly while the search does.
    fn discover(&mut self) {
        let want = self.search.searching() && self.read == Read::Adapter { powered: true };
        if want == self.watcher.is_some() || (want && self.refused) {
            return;
        }
        if !want {
            self.refused = false;
            self.stop_watch();
            lock(&self.seen).clear();
            return info!(searching = false, "bluetooth search changed");
        }
        match watch(&self.seen) {
            Ok(w) => {
                self.watcher = Some(w);
                info!(searching = true, "bluetooth search changed");
            }
            Err(e) => {
                self.refused = true;
                warn!(code = e.code().0, "bluetooth search did not start");
            }
        }
    }

    /// Stops the watcher and waits until Windows says it has stopped.
    fn stop_watch(&mut self) {
        let Some(watcher) = self.watcher.take() else {
            return;
        };
        let _ = watcher.Stop();
        let until = Instant::now() + STOP_WAIT;
        while watcher
            .Status()
            .is_ok_and(|s| s == DeviceWatcherStatus::Stopping)
            && Instant::now() < until
        {
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// The snapshot's pair is written here and by [`crate::Bluetooth::pair`] alone: a read
    /// between them would show the last pair's outcome as the new pair's.
    fn set_pair(&mut self, id: DeviceId, step: PairStep) {
        lock(&self.shared).snapshot.pair = Some(Pair { id, step });
    }

    fn pair(&mut self, id: DeviceId) {
        let Some(di) = self.devices.get(&id).cloned() else {
            warn!("bluetooth pair asked for a device the search did not see");
            return self.set_pair(id, PairStep::Failed);
        };
        let family = self.found.iter().find(|f| f.id == id).map(|f| f.family);
        self.set_pair(id, PairStep::Pairing);
        // The loop's next `discover` starts a new watcher while the search still runs.
        self.stop_watch();
        match pair(&di) {
            Ok(DevicePairingResultStatus::Paired | DevicePairingResultStatus::AlreadyPaired) => {
                info!(?family, "bluetooth controller paired");
                lock(&self.seen).retain(|_, d| d.Id() != di.Id());
                self.set_pair(id, PairStep::Done);
            }
            Ok(status) => {
                warn!(
                    status = status.0,
                    "bluetooth controller pair did not finish"
                );
                self.set_pair(id, PairStep::Failed);
            }
            Err(e) => {
                warn!(
                    code = e.code().0,
                    "bluetooth controller pair did not finish"
                );
                self.set_pair(id, PairStep::Failed);
            }
        }
    }

    fn forget(&mut self, id: DeviceId) {
        let Some(di) = paired(id) else {
            return warn!("bluetooth forget asked for no controller Windows has paired");
        };
        match di.Pairing().and_then(|p| p.UnpairAsync()?.join()?.Status()) {
            Ok(DeviceUnpairingResultStatus::Unpaired) => info!("bluetooth controller forgotten"),
            Ok(status) => warn!(status = status.0, "bluetooth forget did not finish"),
            Err(e) => warn!(code = e.code().0, "bluetooth forget did not finish"),
        }
    }

    fn turn_off(&mut self, id: DeviceId) {
        let address = paired(id)
            .and_then(|di| text(&di, ADDRESS))
            .and_then(|a| u64::from_str_radix(&a.replace([':', '-'], ""), 16).ok());
        let Some(address) = address else {
            return warn!("bluetooth turn off asked for no controller Windows has paired");
        };
        match disconnect(address) {
            Ok(()) => info!("bluetooth controller turned off"),
            Err(code) => warn!(code, "bluetooth turn off did not finish"),
        }
    }

    fn power_on(&mut self) {
        match radio().and_then(|r| r.SetStateAsync(RadioState::On)?.join()) {
            Ok(status) => info!(status = status.0, "bluetooth adapter asked to switch on"),
            Err(e) => warn!(code = e.code().0, "bluetooth adapter did not switch on"),
        }
    }
}

/// The default adapter's radio. An error when the machine has no adapter.
fn radio() -> ::windows::core::Result<Radio> {
    BluetoothAdapter::GetDefaultAsync()?
        .join()?
        .GetRadioAsync()?
        .join()
}

fn props() -> IIterable<HSTRING> {
    [ADDRESS, PAIRED, COD_MAJOR, COD_MINOR, APPEARANCE]
        .into_iter()
        .map(HSTRING::from)
        .collect::<Vec<_>>()
        .into()
}

/// A started watcher over unpaired Bluetooth endpoints, whose events keep `seen`.
fn watch(seen: &Seen) -> ::windows::core::Result<DeviceWatcher> {
    let aqs = HSTRING::from(format!(
        "{BLUETOOTH} AND {PAIRED}:=System.StructuredQueryType.Boolean#False"
    ));
    let watcher = DeviceInformation::CreateWatcherWithKindAqsFilterAndAdditionalProperties(
        &aqs,
        &props(),
        DeviceInformationKind::AssociationEndpoint,
    )?;
    let s = seen.clone();
    watcher.Added(&TypedEventHandler::new(
        move |_: Ref<DeviceWatcher>, di: Ref<DeviceInformation>| {
            let di = di.ok()?.clone();
            lock(&s).insert(di.Id()?.to_string(), di);
            Ok(())
        },
    ))?;
    let s = seen.clone();
    watcher.Updated(&TypedEventHandler::new(
        move |_: Ref<DeviceWatcher>, up: Ref<DeviceInformationUpdate>| {
            let up = up.ok()?;
            if let Some(di) = lock(&s).get(&up.Id()?.to_string()) {
                di.Update(up)?;
            }
            Ok(())
        },
    ))?;
    let s = seen.clone();
    watcher.Removed(&TypedEventHandler::new(
        move |_: Ref<DeviceWatcher>, up: Ref<DeviceInformationUpdate>| {
            lock(&s).remove(&up.ok()?.Id()?.to_string());
            Ok(())
        },
    ))?;
    watcher.Start()?;
    Ok(watcher)
}

/// Pairs `di` without a dialog: every request this pair raises is accepted here.
fn pair(di: &DeviceInformation) -> ::windows::core::Result<DevicePairingResultStatus> {
    let custom: DeviceInformationCustomPairing = di.Pairing()?.Custom()?;
    let token = custom.PairingRequested(&TypedEventHandler::new(
        |_: Ref<DeviceInformationCustomPairing>, args: Ref<DevicePairingRequestedEventArgs>| {
            args.ok()?.Accept()
        },
    ))?;
    let kinds = DevicePairingKinds::ConfirmOnly
        | DevicePairingKinds::ConfirmPinMatch
        | DevicePairingKinds::DisplayPin;
    let result = custom
        .PairWithProtectionLevelAsync(kinds, DevicePairingProtectionLevel::Default)
        .and_then(|op| op.join()?.Status());
    let _ = custom.RemovePairingRequested(token);
    result
}

/// The paired Bluetooth controller whose address gives `id`. Any other device is `None`.
fn paired(id: DeviceId) -> Option<DeviceInformation> {
    let aqs = HSTRING::from(format!(
        "{BLUETOOTH} AND {PAIRED}:=System.StructuredQueryType.Boolean#True"
    ));
    let all = DeviceInformation::FindAllAsyncWithKindAqsFilterAndAdditionalProperties(
        &aqs,
        &props(),
        DeviceInformationKind::AssociationEndpoint,
    )
    .and_then(|op| op.join())
    .ok()?;
    all.into_iter().find(|di| {
        text(di, ADDRESS).and_then(|a| DeviceId::from_address(&a)) == Some(id)
            && is_controller(&device_props(di))
    })
}

/// Asks the first radio to drop the link to `address`, which turns a controller off.
fn disconnect(address: u64) -> Result<(), u32> {
    use windows_sys::Win32::Devices::Bluetooth::{
        BluetoothFindFirstRadio, BluetoothFindRadioClose, BLUETOOTH_FIND_RADIO_PARAMS,
    };
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError};
    use windows_sys::Win32::System::IO::DeviceIoControl;
    let params = BLUETOOTH_FIND_RADIO_PARAMS {
        dwSize: std::mem::size_of::<BLUETOOTH_FIND_RADIO_PARAMS>() as u32,
    };
    let mut radio = std::ptr::null_mut();
    // SAFETY: `params` is initialised with its own size and `radio` is a valid out pointer.
    let find = unsafe { BluetoothFindFirstRadio(&params, &mut radio) };
    if find.is_null() {
        // SAFETY: reads this thread's last error; no pointers.
        return Err(unsafe { GetLastError() });
    }
    let mut returned = 0u32;
    // SAFETY: `radio` is the open handle above; the input is the 8 bytes of `address`, which
    // outlives the call; no output buffer and no overlapped I/O.
    let ok = unsafe {
        DeviceIoControl(
            radio,
            DISCONNECT,
            (&raw const address).cast(),
            8,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    let result = if ok != 0 {
        Ok(())
    } else {
        // SAFETY: reads this thread's last error before any other call can change it.
        Err(unsafe { GetLastError() })
    };
    // SAFETY: both handles came from `BluetoothFindFirstRadio` and are closed once.
    unsafe {
        CloseHandle(radio);
        BluetoothFindRadioClose(find);
    }
    result
}

fn device_props(di: &DeviceInformation) -> DeviceProps {
    let major = number(di, COD_MAJOR);
    let minor = number(di, COD_MINOR);
    DeviceProps {
        name: di.Name().ok().map(|n| n.to_string()),
        // A Class of Device with the major class in bits 8–12 and the minor in bits 2–7.
        class: major.map(|m| (m << 8) | (minor.unwrap_or(0) << 2)),
        appearance: number(di, APPEARANCE).and_then(|a| u16::try_from(a).ok()),
        // The watcher reports only devices in range that are not paired.
        heard: true,
        paired: false,
        ..DeviceProps::default()
    }
}

fn value(di: &DeviceInformation, key: &str) -> Option<IPropertyValue> {
    let v = di.Properties().ok()?.Lookup(&HSTRING::from(key)).ok()?;
    v.cast::<IPropertyValue>().ok()
}

fn text(di: &DeviceInformation, key: &str) -> Option<String> {
    let v = value(di, key)?;
    (v.Type().ok()? == PropertyType::String)
        .then(|| v.GetString().ok().map(|s| s.to_string()))
        .flatten()
}

fn number(di: &DeviceInformation, key: &str) -> Option<u32> {
    let v = value(di, key)?;
    match v.Type().ok()? {
        PropertyType::UInt8 => v.GetUInt8().ok().map(u32::from),
        PropertyType::UInt16 => v.GetUInt16().ok().map(u32::from),
        PropertyType::UInt32 => v.GetUInt32().ok(),
        _ => None,
    }
}
