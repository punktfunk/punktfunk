//! The seat supervisor's slot in the service: the ledger, the seat hosts it starts, and the
//! `\\.\pipe\punktfunk-seats` pipe the console host reaches it through.
//!
//! Seat hosts run in the supervisor's own jobs, never the console host's, so a console relaunch
//! leaves them running; the service stopping logs their accounts off. Autostart seats come up
//! one at a time once TermService runs, beside the pipe, which waits out a name another process
//! holds. Without `HKLM\SOFTWARE\Punktfunk\Seats` the ledger is still served and every start
//! answers `seats_off`. A slot that cannot open logs the reason and stays inert: seats never stop
//! the service.

use super::*;
use pf_seats::windows::lent::{Attached, Hardware, Holder};
use pf_seats::windows::pipe::{wake, PipeServer};
use pf_seats::{SeatService, WindowsBackend};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// How often the service narrows Remote Desktop to this PC again, as the idle check runs.
const RDP_LOCAL_TICK_SECS: u64 = 300;

pub(super) struct SeatsSlot {
    stop: Arc<AtomicBool>,
    backend: Option<WindowsBackend>,
}

/// The box's USB and Bluetooth devices and the desk fence over them, for the pads a seat is lent.
struct DeskPads;

impl Hardware for DeskPads {
    fn present(&self) -> Vec<Attached> {
        let attached = |device: pf_inject::desk_fence::AttachedDevice| Attached {
            instance: device.instance,
            vendor_id: device.vendor_id,
            product_id: device.product_id,
            name: device.name,
            interfaces: device.interfaces,
            controller: device.controller,
        };
        pf_inject::desk_fence::attached_devices()
            .into_iter()
            .map(attached)
            .collect()
    }

    fn hand(&self, instance: &str, holder: Holder, restart: bool) -> Result<(), String> {
        let session = match holder {
            Holder::Desk => None,
            Holder::Parked => Some(pf_inject::desk_fence::PARKED),
            Holder::Session(session) => Some(session),
        };
        pf_inject::desk_fence::hand(instance, session, restart).map_err(|e| format!("{e:#}"))
    }
}

impl SeatsSlot {
    /// Opens the ledger beside the host config and serves it in the background. `exe` is this
    /// service's own `punktfunk-host.exe`, which every seat host runs.
    pub(super) fn start(exe: &Path) -> SeatsSlot {
        let stop = Arc::new(AtomicBool::new(false));
        let root = pf_seats::persistence::default_root();
        let opened = WindowsBackend::open(&root, exe.to_path_buf())
            .map_err(anyhow::Error::from)
            .and_then(|backend| {
                let backend = backend.with_seat_limit(pf_host_config::config().seat_limit);
                let service = SeatService::open(&root, backend.clone())?;
                Ok((backend, Arc::new(service)))
            });
        let (backend, service) = match opened {
            Ok(opened) => opened,
            Err(error) => {
                tracing::error!(root = %root.display(), "seat supervisor did not open: {error:#}");
                return SeatsSlot {
                    stop,
                    backend: None,
                };
            }
        };
        let (steams, steams_stop) = (backend.clone(), Arc::clone(&stop));
        let spawned = std::thread::Builder::new()
            .name("seats-steam".into())
            .spawn(move || steams.keep_steams_apart(&steams_stop));
        if let Err(error) = spawned {
            tracing::error!("seat steam thread did not start: {error}");
        }
        backend.equip_pads(Arc::new(DeskPads), &service.ledger());
        let loop_stop = Arc::clone(&stop);
        let loop_backend = backend.clone();
        let spawned = std::thread::Builder::new()
            .name("seats".into())
            .spawn(move || serve(service, &loop_backend, &loop_stop));
        if let Err(error) = spawned {
            tracing::error!("seat supervisor thread did not start: {error}");
        }
        // Windows takes about a minute to answer the first role query after a restart. Asked
        // here, the Seats dialog an operator opens after signing in is answered at once. The
        // firewall goes first and again on every tick: a rule added or reset since, or a
        // firewall not up yet at boot, must not leave Remote Desktop open to the network.
        let (warm, checks_stop) = (backend.clone(), Arc::clone(&stop));
        let _ = std::thread::Builder::new()
            .name("seats-checks".into())
            .spawn(move || {
                warm.keep_rdp_local();
                drop(pf_seats::backend::PlatformBackend::seating(&warm));
                warm.delete_owed_profiles();
                let tick = std::time::Duration::from_secs(RDP_LOCAL_TICK_SECS);
                while !crate::seats::lifecycle::wait_stop(&checks_stop, tick) {
                    warm.keep_rdp_local();
                }
            });
        SeatsSlot {
            stop,
            backend: Some(backend),
        }
    }
}

/// The pipe until the slot stops, with autostart seats, then the seats of recent players, coming
/// up beside it: a start takes minutes, and the console reads the seats meanwhile. They come up
/// while the pipe waits for its name too. A start's first failure is logged here; the supervisor
/// logs every failure after that.
fn serve(
    service: Arc<SeatService<WindowsBackend>>,
    backend: &WindowsBackend,
    stop: &Arc<AtomicBool>,
) {
    {
        let (service, backend, stop) = (Arc::clone(&service), backend.clone(), Arc::clone(stop));
        let spawned = std::thread::Builder::new()
            .name("seats-warm".into())
            .spawn(move || warm(&service, &backend, &stop));
        if let Err(error) = spawned {
            tracing::warn!("seat warm-up did not start: {error}");
        }
    }
    let Some(server) = PipeServer::bind_until(pf_seats::ipc::PIPE_NAME, service, stop) else {
        return;
    };
    tracing::info!(pipe = pf_seats::ipc::PIPE_NAME, "seat supervisor serving");
    server.serve_until(stop);
}

/// Autostart seats, the seats of recent players, then the idle watch until the slot stops. They
/// wait for TermService first: the service starts at boot without it, and a seat can't start
/// before it.
fn warm(
    service: &Arc<SeatService<WindowsBackend>>,
    backend: &WindowsBackend,
    stop: &Arc<AtomicBool>,
) {
    backend.wait_for_termservice(stop);
    if stop.load(Ordering::SeqCst) {
        return;
    }
    if let Err(error) = service.reconcile_startup() {
        tracing::warn!(code = ?error.code, "seat autostart: {}", error.message);
    }
    crate::seats::lifecycle::keep_warm(&**service);
    for seat in service.ledger().seats {
        if seat.runtime.state == pf_seats::RuntimeState::Failed {
            let why = seat.runtime.detail.as_deref().unwrap_or("no detail");
            tracing::warn!(seat = %seat.id, name = %seat.name, "seat did not start: {why}");
        }
    }
    if !stop.load(Ordering::SeqCst) {
        crate::seats::lifecycle::stop_idle(&**service, stop);
    }
}

impl Drop for SeatsSlot {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        crate::seats::lifecycle::wake_stopped();
        wake(pf_seats::ipc::PIPE_NAME);
        if let Some(backend) = &self.backend {
            backend.stop_all();
        }
    }
}
