//! The GPU a compositor renders on: linux-dmabuf v4's default feedback names it as the main
//! device. Bound at v4, where the event is not yet deprecated.

use super::protocol::dmabuf::zwp_linux_dmabuf_feedback_v1::{
    Event as FeedbackEvent, ZwpLinuxDmabufFeedbackV1 as Feedback,
};
use super::protocol::dmabuf::zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1 as LinuxDmabuf;
use super::session::{pipe, wait_readable};
use std::path::Path;
use std::time::{Duration, Instant};
use wayland_client::protocol::{wl_callback, wl_registry};
use wayland_client::{Connection, Dispatch, QueueHandle};

/// How long the probe waits for the compositor. A stopped compositor must not hold a handshake.
const WAIT: Duration = Duration::from_secs(2);

#[derive(Default)]
struct Probe {
    dmabuf: Option<LinuxDmabuf>,
    main_device: Option<u64>,
    /// The registry has listed every global: a compositor without linux-dmabuf v4 is done here.
    listed: bool,
    done: bool,
}

/// The `dev_t` the compositor listening on `socket` names as its main device. `None` when it
/// does not answer within [`WAIT`] or has no linux-dmabuf v4.
pub(crate) fn main_device(socket: &Path) -> Option<u64> {
    let conn = Connection::from_socket(connect(socket)?).ok()?;
    let (wake_r, _wake_w) = pipe().ok()?;
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    // Answered after every global the registry lists.
    let _listed = conn.display().sync(&qh, ());
    let mut st = Probe::default();
    let until = Instant::now() + WAIT;
    let mut asked = false;
    while !st.done && (!st.listed || st.dmabuf.is_some()) && Instant::now() < until {
        if !asked && let Some(dmabuf) = st.dmabuf.as_ref() {
            dmabuf.get_default_feedback(&qh, ());
            asked = true;
        }
        conn.flush().ok()?;
        wait_readable(&conn, &wake_r, Duration::from_millis(50)).ok()?;
        queue.dispatch_pending(&mut st).ok()?;
    }
    st.main_device
}

/// A connection to `socket` within [`WAIT`]. A compositor that stopped accepting fills its
/// queue, and a plain `connect` then blocks for good.
fn connect(socket: &Path) -> Option<std::os::unix::net::UnixStream> {
    use socket2::{Domain, SockAddr, Socket, Type};
    let s = Socket::new(Domain::UNIX, Type::STREAM, None).ok()?;
    s.connect_timeout(&SockAddr::unix(socket).ok()?, WAIT)
        .ok()?;
    s.set_nonblocking(false).ok()?;
    Some(s.into())
}

impl Dispatch<wl_callback::WlCallback, ()> for Probe {
    fn event(
        st: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        st.listed = true;
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for Probe {
    fn event(
        st: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
            && interface == "zwp_linux_dmabuf_v1"
            && version >= 4
        {
            st.dmabuf = Some(registry.bind(name, 4, qh, ()));
        }
    }
}

impl Dispatch<LinuxDmabuf, ()> for Probe {
    fn event(
        _: &mut Self,
        _: &LinuxDmabuf,
        _: <LinuxDmabuf as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<Feedback, ()> for Probe {
    fn event(
        st: &mut Self,
        _: &Feedback,
        event: FeedbackEvent,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            FeedbackEvent::MainDevice { device } => st.main_device = dev_t(&device),
            FeedbackEvent::Done => st.done = true,
            _ => {}
        }
    }
}

/// The `dev_t` the event carries in host byte order. Its size is the platform's.
fn dev_t(bytes: &[u8]) -> Option<u64> {
    match bytes.len() {
        8 => Some(u64::from_ne_bytes(bytes.try_into().ok()?)),
        4 => Some(u64::from(u32::from_ne_bytes(bytes.try_into().ok()?))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_device_array_reads_as_a_dev_t() {
        assert_eq!(super::dev_t(&0xE281u64.to_ne_bytes()), Some(0xE281));
        assert_eq!(super::dev_t(&0xE281u32.to_ne_bytes()), Some(0xE281));
        assert_eq!(super::dev_t(&[1, 2, 3]), None);
    }
}
