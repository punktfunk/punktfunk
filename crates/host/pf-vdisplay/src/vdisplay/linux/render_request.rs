//! Ask the compositor to render one output with a plain wlr-screencopy copy of it. Hyprland up to
//! 0.53 gives a new screen cast its first frame only when the output renders, and an idle output
//! never does. The copy makes it render, and that render serves every capture waiting on the
//! output. The copy is destroyed in the same flush, so nothing is read back.

use anyhow::{bail, Context, Result};
use std::os::fd::AsFd;
use std::time::{Duration, Instant};
use wayland_client::protocol::wl_buffer::{self, WlBuffer};
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_shm::{self, WlShm};
use wayland_client::protocol::wl_shm_pool::{self, WlShmPool};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1::{self as frame, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::{self as manager, ZwlrScreencopyManagerV1},
};

/// A first frame is waiting; a compositor slower than this is asked again later.
const BUDGET: Duration = Duration::from_millis(250);

#[derive(Default)]
struct State {
    manager: Option<ZwlrScreencopyManagerV1>,
    shm: Option<WlShm>,
    outputs: Vec<(WlOutput, String)>,
    /// `(format, width, height, stride)` of the shm buffer the compositor offers.
    buffer: Option<(wl_shm::Format, u32, u32, u32)>,
    /// The offer is complete: `buffer_done`, or the first `buffer` below version 3.
    offered: bool,
    failed: bool,
    sync_done: u32,
}

/// Whether this desktop needs asking: Hyprland up to 0.53. niri answers a copy with a full
/// render and readback, and the other compositors send a new capture its first frame unasked.
pub fn renders_on_request() -> bool {
    crate::session::hypr_signature().is_some()
}

/// Make the compositor render output `name` once. Fails where the compositor has no
/// wlr-screencopy (KWin, Mutter) or no output of that name.
pub fn request_render(name: &str) -> Result<()> {
    let conn = crate::session::wayland_connect().context("connect to the wayland socket")?;
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut st = State::default();
    let deadline = Instant::now() + BUDGET;
    // The first round trip binds the globals; the second reads each output's name.
    for serial in 1..=2 {
        let pumped =
            crate::wl_pump::sync_barrier(&conn, &mut queue, &mut st, serial, deadline, None)?;
        if !matches!(pumped, crate::wl_pump::Pumped::Done) {
            bail!("output list not read in time");
        }
    }
    let manager = st
        .manager
        .clone()
        .context("no zwlr_screencopy_manager_v1")?;
    let shm = st.shm.clone().context("no wl_shm")?;
    let output = (st.outputs.iter())
        .find(|(_, n)| n == name)
        .map(|(o, _)| o.clone())
        .with_context(|| format!("no output {name}"))?;
    let frame = manager.capture_output(0, &output, &qh, ());
    crate::wl_pump::pump_until(&conn, &mut queue, &mut st, Some(deadline), None, |s| {
        s.failed || s.offered
    })?;
    if st.failed {
        bail!("copy of {name} refused");
    }
    let (format, width, height, stride) = (st.buffer)
        .filter(|_| st.offered)
        .context("no shm buffer offered in time")?;
    let size = (stride.checked_mul(height))
        .and_then(|s| i32::try_from(s).ok())
        .context("offered buffer too large")?;
    let fd = rustix::fs::memfd_create(c"pf-render-request", rustix::fs::MemfdFlags::CLOEXEC)
        .context("memfd_create")?;
    // Sparse: nothing ever writes it, so no page is allocated.
    rustix::fs::ftruncate(&fd, size as u64).context("size the copy buffer")?;
    let pool = shm.create_pool(fd.as_fd(), size, &qh, ());
    let as_i32 = |v: u32| i32::try_from(v).unwrap_or(i32::MAX);
    let buffer = pool.create_buffer(
        0,
        as_i32(width),
        as_i32(height),
        as_i32(stride),
        format,
        &qh,
        (),
    );
    // One flush: the copy makes the output render, and the destroy that follows drops the
    // frame before that render would fill it.
    frame.copy(&buffer);
    frame.destroy();
    buffer.destroy();
    pool.destroy();
    let pumped = crate::wl_pump::sync_barrier(&conn, &mut queue, &mut st, 3, deadline, None)?;
    if !matches!(pumped, crate::wl_pump::Pumped::Done) {
        bail!("copy of {name} not answered in time");
    }
    Ok(())
}

impl Dispatch<WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        else {
            return;
        };
        if interface == ZwlrScreencopyManagerV1::interface().name {
            state.manager = Some(registry.bind(name, version.min(3), qh, ()));
        } else if interface == WlShm::interface().name {
            state.shm = Some(registry.bind(name, 1, qh, ()));
        } else if interface == WlOutput::interface().name && version >= 4 {
            let output = registry.bind(name, 4, qh, ());
            state.outputs.push((output, String::new()));
        }
    }
}

impl Dispatch<WlOutput, ()> for State {
    fn event(
        state: &mut Self,
        proxy: &WlOutput,
        event: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event {
            if let Some((_, n)) = state.outputs.iter_mut().find(|(o, _)| o == proxy) {
                *n = name;
            }
        }
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, ()> for State {
    fn event(
        state: &mut Self,
        proxy: &ZwlrScreencopyFrameV1,
        event: frame::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            frame::Event::Buffer {
                format: WEnum::Value(format),
                width,
                height,
                stride,
            } => {
                state.buffer = Some((format, width, height, stride));
                state.offered |= proxy.version() < 3;
            }
            frame::Event::BufferDone => state.offered = true,
            frame::Event::Failed => state.failed = true,
            _ => {}
        }
    }
}

impl Dispatch<WlCallback, u32> for State {
    fn event(
        state: &mut Self,
        _: &WlCallback,
        event: wl_callback::Event,
        serial: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            state.sync_done = state.sync_done.max(*serial);
        }
    }
}

impl crate::wl_pump::SyncDone for State {
    fn sync_done(&self) -> u32 {
        self.sync_done
    }
}

// No events this client acts on; `bind` and the requests that create them demand the impls.
impl Dispatch<ZwlrScreencopyManagerV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ZwlrScreencopyManagerV1,
        _: manager::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlShm, ()> for State {
    fn event(
        _: &mut Self,
        _: &WlShm,
        _: wl_shm::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlShmPool, ()> for State {
    fn event(
        _: &mut Self,
        _: &WlShmPool,
        _: wl_shm_pool::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlBuffer, ()> for State {
    fn event(
        _: &mut Self,
        _: &WlBuffer,
        _: wl_buffer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
