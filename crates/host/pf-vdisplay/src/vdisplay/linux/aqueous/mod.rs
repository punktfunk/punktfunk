//! Aqueous backend: one named virtual output per [`create`](VirtualDisplay::create), made and
//! set to the client's mode over Aqueous's output socket, read over `zwlr_output_manager_v1`,
//! and captured directly over `ext-image-copy-capture-v1`. There is no PipeWire node (`node_id` 0), so a
//! session needs a GPU encoder.
//!
//! Aqueous owns a virtual output, not the connection that asked for it: teardown removes it by
//! name, and the journal removes one a dead host left. Names are the host's own
//! ([`crate::output_name::head_name`]).
//! The desk around the output (workspaces, `exclusive`, windows) is [`desktop`]; the two
//! sockets are [`ipc`].

pub(crate) mod desktop;
mod ipc;

use super::{Mode, SessionCast, VirtualDisplay, VirtualOutput};
use crate::output_mgmt::{self, HeadState};
use crate::output_name::{head_name, is_managed_output};
use crate::topology_journal::{self as journal, Undo};
use anyhow::{bail, Context, Result};
use std::time::{Duration, Instant};

pub(crate) use desktop::focus_output;

/// How long a created output may take to reach the head list, and a mode to show there.
const LIST_WAIT: Duration = Duration::from_millis(1500);

/// An Aqueous session is running for this user.
pub(crate) fn is_available() -> bool {
    crate::session::aqueous_socket().is_some()
}

/// The output socket answers, from an Aqueous that makes virtual outputs.
pub(crate) fn probe() -> Result<()> {
    ipc::probe()
}

/// Every head Aqueous lists, for the monitor picker, the mirror pin and the journal.
pub(crate) fn list_monitors() -> Result<Vec<crate::monitors::PhysicalMonitor>> {
    let mut out: Vec<_> = output_mgmt::heads()?
        .into_iter()
        .map(|h| {
            let (width, height, refresh_mhz) = h.mode.unwrap_or_default();
            crate::monitors::PhysicalMonitor {
                description: crate::monitors::describe(&h.make, &h.model, &h.name),
                width,
                height,
                refresh_mhz,
                x: h.x,
                y: h.y,
                scale: if h.scale > 0.0 { h.scale } else { 1.0 },
                primary: false,
                enabled: h.enabled,
                extent: None,
                managed: is_managed_output(&h.name),
                connector: h.name,
            }
        })
        .collect();
    out.sort_by_key(|m| (m.x, m.y, m.connector.clone()));
    Ok(out)
}

/// Stream a head Aqueous already has (the monitor-mirror pin): the host captures it directly by
/// name, so there is nothing to start here.
pub(crate) fn stream_existing_output(connector: &str) -> crate::mirror::MirrorStream {
    tracing::info!(output = %connector, "aqueous: mirroring by direct capture");
    crate::mirror::MirrorStream {
        node_id: 0,
        remote_fd: None,
        cursor_mode: None,
        keepalive: Box::new(()),
        deferred: None,
    }
}

/// Whether Aqueous lists an output named `name`. An Aqueous that does not answer lists
/// everything.
fn listed(name: &str) -> bool {
    match output_mgmt::heads() {
        Ok(heads) => heads.iter().any(|h| h.name == name),
        Err(_) => true,
    }
}

/// Poll the head list until `name` reads as `ok` wants. `false` when `within` runs out.
pub(crate) fn wait_head(name: &str, within: Duration, ok: impl Fn(&HeadState) -> bool) -> bool {
    let deadline = Instant::now() + within;
    loop {
        if output_mgmt::heads().is_ok_and(|h| h.iter().any(|h| h.name == name && ok(h))) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// One virtual output, journaled before it exists. Drop removes it and settles the entry; a
/// removal refused for an output Aqueous no longer lists settles it too.
struct OutputGuard {
    name: String,
    seq: u64,
}

impl Drop for OutputGuard {
    fn drop(&mut self) {
        match ipc::remove_output(&self.name) {
            Ok(()) => {
                journal::done(self.seq);
                tracing::info!(output = %self.name, "aqueous: virtual output removed")
            }
            Err(_) if !listed(&self.name) => journal::done(self.seq),
            Err(e) => tracing::warn!(
                output = %self.name, error = %format!("{e:#}"),
                "aqueous: virtual output not removed"
            ),
        }
    }
}

#[derive(Default)]
pub struct AqueousDisplay {
    /// Whose display this is, for the per-device topology resolved inside `create`.
    client_fp: Option<[u8; 32]>,
    /// The session's topology ([`VirtualDisplay::set_topology`]).
    topology: Option<crate::policy::Topology>,
    /// The identity slot `create` resolves for `client_fp`, peeked by `set_client_identity`
    /// before it: the owner key of this output once kept.
    last_slot: Option<u32>,
    /// Journal seqs of the heads `exclusive` turned off, across every `create` of this instance.
    /// The registry takes them; [`Drop`] runs what a create that never reached the pool left.
    pending_undo: Vec<u64>,
    /// The output the last `create` or reuse served: the next `create` takes its windows.
    prev_output: Option<String>,
}

impl Drop for AqueousDisplay {
    fn drop(&mut self) {
        let seqs = std::mem::take(&mut self.pending_undo);
        journal::apply(&seqs, self);
    }
}

impl VirtualDisplay for AqueousDisplay {
    fn kind(&self) -> crate::DisplayKind {
        crate::DisplayKind::Own(crate::Compositor::Aqueous)
    }

    /// Every head Aqueous lists: what the journal reads back after an `EnableHeads` undo.
    fn heads(&self) -> Result<Vec<crate::monitors::PhysicalMonitor>> {
        list_monitors()
    }

    fn place_heads(&mut self, moves: &[(String, i32, i32)]) -> Result<()> {
        ipc::place(moves)
    }

    /// Direct capture paints Aqueous's pointer into the frames and has no cursor metadata.
    fn last_portal_cursor_mode(&self) -> Option<crate::PortalCursorMode> {
        Some(crate::PortalCursorMode::Embedded)
    }

    /// Called before every `create`; peeks the slot `create` will resolve, as on Umbriel.
    fn set_client_identity(&mut self, fingerprint: Option<[u8; 32]>) {
        self.client_fp = fingerprint;
        self.last_slot = crate::identity::peek_slot(fingerprint, (0, 0));
    }

    fn client_identity(&self) -> Option<[u8; 32]> {
        self.client_fp
    }

    fn set_topology(&mut self, topology: Option<crate::policy::Topology>) {
        self.topology = topology;
    }

    fn topology(&self) -> Option<crate::policy::Topology> {
        Some(crate::create_topology(self.topology, self.client_fp))
    }

    fn last_identity_slot(&self) -> Option<u32> {
        self.last_slot
    }

    fn take_undo_seqs(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.pending_undo)
    }

    fn undo(&mut self, undo: &Undo) -> Result<()> {
        desktop::undo(undo)
    }

    /// A keep-alive reconnect reuses the kept output by name, for the device that owns it.
    fn accepts_kept(&self, identity_slot: Option<u32>, output_name: Option<&str>) -> bool {
        output_name.is_some() && crate::identity::may_reuse(identity_slot, self.client_fp)
    }

    /// No cast to start: the capture opens the kept output by name. Recorded so the next
    /// `create` takes its windows.
    fn session_cast_for(&mut self, name: &str) -> Result<Option<SessionCast>> {
        self.prev_output = Some(name.to_string());
        Ok(None)
    }

    fn create(&mut self, screen: &crate::Screen) -> Result<VirtualOutput> {
        let mode: Mode = screen.mode();
        probe()?;
        self.last_slot = crate::identity::resolve_slot(self.client_fp, (mode.width, mode.height));
        let mhz = mode.millihz().max(1000);
        let name = head_name(self.last_slot, listed);
        let seq = journal::push(
            crate::Compositor::Aqueous.id(),
            Undo::RemoveOutput {
                name: name.clone(),
                instance: ipc::instance(),
            },
        );
        // Owned before the request: every error from here on drops the guard, whose removal
        // takes back what the request made, and a removal of nothing settles the entry.
        let output = OutputGuard {
            name: name.clone(),
            seq,
        };
        ipc::create_output(&name).context("create an aqueous virtual output")?;
        if !wait_head(&name, LIST_WAIT, |_| true) {
            bail!("aqueous listed no {name} within {LIST_WAIT:?}")
        }
        let (w, h) = (mode.width, mode.height);
        ipc::set_mode(&name, w, h, mhz)
            .with_context(|| format!("set {name} to {w}x{h}@{mhz}mHz"))?;
        if !wait_head(&name, LIST_WAIT, |head| {
            head.mode.is_some_and(|(hw, hh, _)| (hw, hh) == (w, h))
        }) {
            bail!("aqueous did not size {name} to {w}x{h} within {LIST_WAIT:?}")
        }
        focus_output(&name);
        tracing::info!(
            output = %name, w = mode.width, h = mode.height, mhz,
            "aqueous virtual output ready"
        );
        // Last: nothing fails after this, so no path turns heads off and then unwinds.
        if crate::backend::exclusive_wanted("aqueous", self.topology, self.client_fp) {
            desktop::disable_other_heads(&name, &mut self.pending_undo);
        }
        if let Some(prev) = self.prev_output.replace(name.clone()) {
            desktop::adopt_windows(&prev, &name);
        }
        let mut out = VirtualOutput::owned(
            0,
            Some((mode.width, mode.height, mode.refresh_hz)),
            Box::new(output),
        );
        out.refresh_mhz = Some(mhz);
        // Direct capture and absolute input find the output by its `wl_output` name.
        out.output_name = Some(name);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The journal reads the heads back after every `EnableHeads` undo; a backend that lists
    /// none keeps the entry forever.
    #[test]
    fn aqueous_lists_its_heads_for_the_journal() {
        let d = AqueousDisplay::default();
        let err = VirtualDisplay::heads(&d)
            .err()
            .map(|e| format!("{e:#}"))
            .unwrap_or_default();
        assert!(!err.contains("lists no heads"), "{err}");
    }

    fn wait(what: &str, ok: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ok() {
            assert!(Instant::now() < deadline, "{what}");
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Against a running Aqueous 1.8.0 or newer with one lit output of the user's.
    /// `PF_AQUEOUS_WINDOW=1` says a window is open, for the window checks.
    #[test]
    #[ignore = "needs a running Aqueous: AQUEOUS_SOCKET and WAYLAND_DISPLAY"]
    fn against_a_running_aqueous() {
        let _ = tracing_subscriber::fmt().with_test_writer().try_init();
        use crate::policy::Topology;
        let head = |n: &str| {
            output_mgmt::heads()
                .unwrap()
                .into_iter()
                .find(|h| h.name == n)
        };
        let lit = |n: &str| head(n).is_some_and(|h| h.enabled);
        probe().unwrap();
        let before = list_monitors().unwrap();
        eprintln!("before: {before:#?}");
        let desk: Vec<(String, i32, i32)> = before
            .iter()
            .filter(|m| m.enabled && !m.managed)
            .map(|m| (m.connector.clone(), m.x, m.y))
            .collect();
        assert!(!desk.is_empty(), "a lit output of the user's");

        // A new output at the asked mode; `exclusive` turns the desk off.
        let mode = Mode {
            width: 1280,
            height: 720,
            refresh_hz: 90,
            refresh_mhz: 0,
        };
        let mut display = AqueousDisplay::default();
        display.topology = Some(Topology::Exclusive);
        let screen = crate::Screen::without_client(display.kind(), mode);
        let out = display.create(&screen).unwrap();
        let name = out.output_name.clone().unwrap();
        let h = head(&name).unwrap();
        eprintln!("ours: {h:?}");
        assert!(h.enabled && is_managed_output(&name));
        assert_eq!(h.mode, Some((1280, 720, 90_000)));
        for (n, ..) in &desk {
            assert!(!lit(n), "{n} still lit under exclusive");
        }
        assert!(!display.pending_undo.is_empty());

        // The launch gets a workspace of the new output, read back, and lets it go.
        let (claimed, restore) = desktop::claim_workspace(&name, None).expect("a workspace");
        eprintln!("workspace {claimed}, restore {restore}");
        desktop::focus_workspace(&name, restore).unwrap();

        // The desk comes back where it was.
        drop(display);
        for (n, x, y) in &desk {
            let m = list_monitors().unwrap();
            let m = m.iter().find(|m| &m.connector == n).unwrap();
            assert_eq!(
                (m.enabled, m.x, m.y),
                (true, *x, *y),
                "{n} after the restore"
            );
        }

        // A window moves onto ours, goes full screen there, and moves back.
        if std::env::var_os("PF_AQUEOUS_WINDOW").is_some() {
            let w = desktop::toplevels(None).remove(0);
            eprintln!("window: {w:?}");
            desktop::move_to_output(&w.id, &desk[0].0).unwrap();
            desktop::move_to_output(&w.id, &name).unwrap();
            let c = crate::Compositor::Aqueous;
            let verb = crate::toplevels::WindowVerb::Fullscreen;
            crate::toplevels::window_action(c, &name, verb, &w.id).unwrap();
            wait("full screen", || {
                desktop::toplevels(Some(&name))
                    .iter()
                    .any(|t| t.id == w.id && t.fullscreen)
            });
            desktop::move_to_output(&w.id, &desk[0].0).unwrap();
        }

        // Teardown removes the output; the journal entry is settled with it.
        drop(out);
        wait("removed", || head(&name).is_none());
        eprintln!("after: {:#?}", list_monitors().unwrap());
    }
}
