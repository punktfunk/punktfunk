//! Which app streams reach the stream sink, and what the operator hears beside it.
//!
//! * Remembered outputs: an app pinned to another output (WirePlumber restores
//!   a past pick as `target.object` on the `default` metadata) never follows the
//!   claim, so the clients hear nothing of it. Each such stream gets `-1`, "no
//!   target", for the session and follows the default; its output is written
//!   back at session end. A host that keeps its default (monitor mode) lifts nothing.
//! * Playthrough (`audio.output_mode = host_and_client`): link the stream
//!   sink's monitor ports to `host`, the output the claim found elected
//!   ([`super::stream_sink::host_sink`]), so the host plays what the clients
//!   hear. The links die with this connection.
//! * Voice chat on the host (`PUNKTFUNK_AUDIO_VOICE_CHAT=host`): pin voice
//!   apps' output streams to `host`, as `pactl move-sink-input` does, so the
//!   clients never hear their own voices back. Cleared at session end.
//!
//! Nodes, ports, the metadata object and its targets all arrive on their own
//! schedule; every event ends in [`HostBridge::sync`], which does what it can
//! with what is known.

use pipewire as pw;
use pw::proxy::ProxyT;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Weak;
use std::sync::{LazyLock, Mutex};

/// Voice pins held per node id by every bridge in this process: an isolated and a shared
/// session can pin the same app, and only the last to let go may unpin it.
static PIN_HOLDS: LazyLock<Mutex<HashMap<u32, u32>>> = LazyLock::new(Mutex::default);

fn hold_pin(id: u32) {
    *PIN_HOLDS.lock().unwrap().entry(id).or_default() += 1;
}

/// Host stopping: unpin every app this process still pins, so its streams follow the default
/// again. The process exits without the bridges' own [`HostBridge::clear`].
pub(super) fn release_all_pins() {
    let ids: Vec<u32> = PIN_HOLDS
        .lock()
        .unwrap()
        .drain()
        .map(|(id, _)| id)
        .collect();
    if ids.is_empty() {
        return;
    }
    let Ok(session) = super::pw_oneshot::OneShot::connect("unpin", super::pw_oneshot::TIMEOUT)
    else {
        return;
    };
    let Ok((metadata, _)) = session.default_metadata() else {
        return;
    };
    for id in ids {
        metadata.set_property(id, "target.object", None, None);
    }
    let _ = session.round(); // flush before the proxies drop
}

/// Streams some bridge in this process has lifted. One owner per stream: two bridges that both
/// lifted a pin would each read the other's write-back as the user moving the app.
static LIFTS: LazyLock<Mutex<HashSet<u32>>> = LazyLock::new(Mutex::default);

/// One stream's lift.
enum Lift {
    /// Our `-1` stands; the output to write back (`None`: delete ours, the app's ask returns).
    Held(Option<String>),
    /// The user picked an output since; that pick stands.
    Left,
}

/// `true` = no other bridge still holds `id`'s pin.
fn release_pin(id: u32) -> bool {
    let mut holds = PIN_HOLDS.lock().unwrap();
    match holds.get_mut(&id) {
        Some(n) if *n > 1 => {
            *n -= 1;
            false
        }
        _ => {
            holds.remove(&id);
            true
        }
    }
}

struct NodeInfo {
    name: String,
    serial: Option<String>,
    /// An output stream of a voice-chat app.
    voice: bool,
    /// An output stream of an app in [`POW2_QUANTUM_APPS`].
    pow2: bool,
    /// An app's output stream the metadata may re-route: not the host's own, not a filter's or
    /// loopback's half (moving one into the stream sink can feed it back), not `node.dont-move`.
    movable: bool,
    /// The output the app itself asked for (`target.object`: a serial or a name).
    asked: Option<String>,
    /// An app pinned here stays pinned; see [`keeps_its_apps`].
    keeps_apps: bool,
}

/// The node an app stream is pinned to, if it is pinned at all. The metadata's `target.object`
/// wins over the app's own ask, as in WirePlumber's `find-defined-target`; `-1` is no target.
/// `resolve` maps a serial or a name to a live node. A target that resolves to nothing already
/// falls back to the default.
fn pinned_output<'a, T>(
    metadata: Option<&str>,
    asked: Option<&str>,
    resolve: impl Fn(&str) -> Option<&'a T>,
) -> Option<&'a T> {
    match metadata.or(asked)? {
        "-1" => None,
        target => resolve(target),
    }
}

/// Whether an app pinned to this node belongs there: a session's stream sink and a virtual pad's
/// speaker are ours (`punktfunk-…`, pads by the gamepad form factor), and a game drives any
/// gamepad's speaker on purpose. The legacy headless `punktfunk` sink is not captured.
fn keeps_its_apps(name: &str, form_factor: Option<&str>) -> bool {
    name.starts_with("punktfunk-") || form_factor == Some("gamepad")
}

/// Apps whose pulse stream crackles at the null sink's 240-frame quantum and plays clean on a
/// power-of-two one. Ryujinx's SDL2 backend plays silence whenever the game's next buffer is
/// late.
const POW2_QUANTUM_APPS: &[&str] = &["ryujinx"];

/// Whether a stream's `application.process.binary` / `application.name` names one of
/// [`POW2_QUANTUM_APPS`]. Case-insensitive: the AUR source build runs as `ryujinx`.
fn pow2_quantum_app<'a>(names: impl IntoIterator<Item = &'a str>) -> bool {
    names
        .into_iter()
        .map(str::to_ascii_lowercase)
        .any(|n| POW2_QUANTUM_APPS.iter().any(|a| n.contains(a)))
}

struct PortInfo {
    node: u32,
    output: bool,
    monitor: bool,
    channel: String,
}

pub(super) struct HostBridge {
    playthrough: bool,
    voice: bool,
    voice_apps: Vec<String>,
    /// Our stream sink's `node.name`.
    sink: String,
    host: Option<String>,
    nodes: HashMap<u32, NodeInfo>,
    ports: HashMap<u32, PortInfo>,
    /// `(monitor port, output port)` pairs holding a live link.
    links: Vec<(u32, u32, pw::link::Link, pw::proxy::ProxyListener)>,
    /// Voice streams pinned to `host`, by node id.
    routed: HashSet<u32>,
    /// Lift remembered outputs: only a topology that claims the default.
    lift: bool,
    /// Streams this bridge lifted; each id is also in [`LIFTS`].
    lifted: HashMap<u32, Lift>,
    /// `target.object` per subject on the `default` metadata, as its listener last reported.
    targets: HashMap<u32, String>,
    /// The `default` metadata and its global id; WirePlumber re-creates it on restart.
    metadata: Option<(u32, pw::metadata::Metadata)>,
    metadata_listener: Option<pw::metadata::MetadataListener>,
    /// [`clear`](Self::clear) has written an undo on this connection.
    wrote_undo: bool,
}

impl HostBridge {
    /// `playthrough` / `voice` / `lift`: whether this topology can do each job at all;
    /// the operator's settings decide whether the first two do.
    pub(super) fn new(sink: &str, playthrough: bool, voice: bool, lift: bool) -> HostBridge {
        let cfg = pf_host_config::config();
        HostBridge {
            playthrough: playthrough && cfg.audio_output_mode.prefers_host_hardware(),
            voice: voice && cfg.audio_voice_chat == pf_host_config::VoiceChatRoute::Host,
            voice_apps: cfg.audio_voice_apps.clone(),
            sink: sink.to_owned(),
            host: None,
            nodes: HashMap::new(),
            ports: HashMap::new(),
            links: Vec::new(),
            routed: HashSet::new(),
            lift,
            lifted: HashMap::new(),
            targets: HashMap::new(),
            metadata: None,
            metadata_listener: None,
            wrote_undo: false,
        }
    }

    /// Follow the bound metadata's `target.object` writes: WirePlumber restores an app's
    /// remembered output there just after the app's node appears. A no-op until bound. The
    /// closure holds only a weak bridge and no core, so it never keeps the connection open.
    pub(super) fn watch_targets(&mut self, me: &Weak<RefCell<HostBridge>>) {
        if self.metadata_listener.is_some() {
            return;
        }
        let Some((_, md)) = &self.metadata else {
            return;
        };
        let me = me.clone();
        let listener = md
            .add_listener_local()
            .property(move |subject, key, _type, value| {
                // `key` None: every key of `subject` went.
                if key.is_some_and(|k| k != "target.object") {
                    return 0;
                }
                if let Some(Ok(mut b)) = me.upgrade().as_deref().map(RefCell::try_borrow_mut) {
                    b.on_target(subject, value);
                }
                0
            })
            .register();
        self.metadata_listener = Some(listener);
    }

    /// After a lift only our own `-1` echoes back, so any other value is the user moving the app.
    fn on_target(&mut self, subject: u32, value: Option<&str>) {
        match value {
            Some(v) => self.targets.insert(subject, v.to_owned()),
            None => self.targets.remove(&subject),
        };
        if value != Some("-1") {
            if let Some(lift) = self.lifted.get_mut(&subject) {
                *lift = Lift::Left;
            }
        }
        if self.lift {
            self.lift_pins();
        }
    }

    fn release_lift(&mut self, id: u32) -> Option<Lift> {
        let lift = self.lifted.remove(&id)?;
        LIFTS.lock().unwrap().remove(&id);
        Some(lift)
    }

    pub(super) fn node_name(&self, id: u32) -> Option<&str> {
        self.nodes.get(&id).map(|n| n.name.as_str())
    }

    /// Whether an app in [`POW2_QUANTUM_APPS`] has an output stream in the graph.
    pub(super) fn wants_pow2_quantum(&self) -> bool {
        self.nodes.values().any(|n| n.pow2)
    }

    /// Whether `name` is the output the playthrough links feed — the node
    /// that then clocks the capture group, by design.
    pub(super) fn is_host(&self, name: &str) -> bool {
        self.playthrough && !self.links.is_empty() && self.host.as_deref() == Some(name)
    }

    /// Record a registry global, flagging voice-chat, [`POW2_QUANTUM_APPS`] and movable output
    /// streams. Binds the `default` metadata once.
    pub(super) fn on_global(
        &mut self,
        global: &pw::registry::GlobalObject<&pw::spa::utils::dict::DictRef>,
        registry: &pw::registry::RegistryRc,
    ) {
        let Some(props) = global.props else { return };
        match global.type_ {
            pw::types::ObjectType::Node => {
                let Some(name) = props.get("node.name") else {
                    return;
                };
                let output = props.get("media.class") == Some("Stream/Output/Audio");
                let app = || {
                    [
                        props.get("application.name"),
                        props.get("application.process.binary"),
                    ]
                    .into_iter()
                    .flatten()
                };
                let voice = output && pf_host_config::voice_app_matches(app(), &self.voice_apps);
                let pow2 = output && pow2_quantum_app(app());
                let movable = output
                    && props.get("application.process.binary") != Some("punktfunk-host")
                    && props.get("node.link-group").is_none()
                    && props.get("node.dont-move") != Some("true");
                self.nodes.insert(
                    global.id,
                    NodeInfo {
                        name: name.to_owned(),
                        serial: props.get("object.serial").map(str::to_owned),
                        voice,
                        pow2,
                        movable,
                        asked: props.get("target.object").map(str::to_owned),
                        keeps_apps: keeps_its_apps(name, props.get("device.form_factor")),
                    },
                );
            }
            pw::types::ObjectType::Port => {
                let Some(node) = props.get("node.id").and_then(|v| v.parse().ok()) else {
                    return;
                };
                self.ports.insert(
                    global.id,
                    PortInfo {
                        node,
                        output: props.get("port.direction") == Some("out"),
                        monitor: props.get("port.monitor") == Some("true"),
                        channel: props.get("audio.channel").unwrap_or("").to_owned(),
                    },
                );
            }
            pw::types::ObjectType::Metadata
                if self.metadata.is_none() && props.get("metadata.name") == Some("default") =>
            {
                self.metadata = registry
                    .bind::<pw::metadata::Metadata, _>(global)
                    .ok()
                    .map(|m| (global.id, m));
            }
            _ => {}
        }
    }

    /// A re-created host output (modeset, reconnect) has a new serial, and a restarted
    /// WirePlumber a new metadata: either way every pin is written again on the next sync. A
    /// restarted WirePlumber has also dropped every `-1`, so the lifts start over.
    pub(super) fn on_remove(&mut self, id: u32) {
        let host_gone = self
            .nodes
            .get(&id)
            .is_some_and(|n| self.host.as_deref() == Some(n.name.as_str()));
        let metadata_gone = self.metadata.as_ref().is_some_and(|(m, _)| *m == id);
        if metadata_gone {
            self.metadata_listener = None;
            self.metadata = None;
            self.targets.clear();
            for l in self.lifted.keys().copied().collect::<Vec<_>>() {
                self.release_lift(l);
            }
        }
        if host_gone || metadata_gone {
            for r in self.routed.drain() {
                release_pin(r);
            }
        }
        self.nodes.remove(&id);
        self.ports.remove(&id);
        self.targets.remove(&id);
        self.release_lift(id);
        if self.routed.remove(&id) {
            release_pin(id);
        }
        self.links.retain(|(out, inp, ..)| *out != id && *inp != id);
    }

    /// The claim reports the host output after every claim. A change drops the
    /// old links and pins; the next [`sync`](Self::sync) rebuilds them.
    pub(super) fn set_host(&mut self, core: &pw::core::CoreRc, host: Option<String>) {
        if self.host == host {
            return;
        }
        self.drop_links(core);
        for r in self.routed.drain() {
            release_pin(r);
        }
        self.host = host;
    }

    /// Proxies this bridge created, whose errors are theirs alone (a refused link).
    pub(super) fn owns_proxy(&self, id: u32) -> bool {
        self.links
            .iter()
            .any(|(.., link, _)| link.upcast_ref().id() == id)
            || self
                .metadata
                .as_ref()
                .is_some_and(|(_, m)| m.upcast_ref().id() == id)
    }

    /// Destroyed on the server: a dropped proxy leaves the link up until the connection ends.
    fn drop_links(&mut self, core: &pw::core::CoreRc) {
        for (.., link, _) in self.links.drain(..) {
            let _ = core.destroy_object(link);
        }
    }

    pub(super) fn sync(&mut self, core: &pw::core::CoreRc) {
        if self.lift {
            self.lift_pins();
        }
        let Some(host) = self.host.clone() else {
            return;
        };
        let Some((host_id, serial)) = self
            .nodes
            .iter()
            .find(|(_, n)| n.name == host)
            .map(|(id, n)| (*id, n.serial.clone()))
        else {
            return;
        };
        if self.playthrough {
            self.link(core, host_id);
        }
        if self.voice {
            self.pin(host_id, serial.as_deref());
        }
    }

    fn link(&mut self, core: &pw::core::CoreRc, host_id: u32) {
        let Some(sink_id) = self
            .nodes
            .iter()
            .find(|(_, n)| n.name == self.sink)
            .map(|(id, _)| *id)
        else {
            return;
        };
        let mut pairs = Vec::new();
        for (out_id, out) in &self.ports {
            if out.node != sink_id || !out.output || !out.monitor {
                continue;
            }
            // Same-channel links only: a 5.1 sink on stereo speakers loses C/LFE/rear here.
            let Some(in_id) = self
                .ports
                .iter()
                .find(|(_, p)| p.node == host_id && !p.output && p.channel == out.channel)
                .map(|(id, _)| *id)
            else {
                continue;
            };
            if self
                .links
                .iter()
                .any(|(o, i, ..)| *o == *out_id && *i == in_id)
            {
                continue;
            }
            pairs.push((*out_id, in_id, out.channel.clone()));
        }
        let first = self.links.is_empty() && !pairs.is_empty();
        for (out_id, in_id, channel) in pairs {
            let mut props = pw::properties::PropertiesBox::new();
            props.insert("link.output.node", sink_id.to_string());
            props.insert("link.output.port", out_id.to_string());
            props.insert("link.input.node", host_id.to_string());
            props.insert("link.input.port", in_id.to_string());
            match core.create_object::<pw::link::Link>("link-factory", &props) {
                Ok(link) => {
                    let listener = link
                        .upcast_ref()
                        .add_listener_local()
                        .error(move |_seq, res, message| {
                            tracing::warn!(
                                channel,
                                res,
                                message,
                                "host playthrough link refused — the host stays silent on \
                                 this channel"
                            );
                        })
                        .register();
                    self.links.push((out_id, in_id, link, listener));
                }
                Err(e) => tracing::warn!(error = %e, "host playthrough link not created"),
            }
        }
        if first {
            tracing::info!(
                host = self.host.as_deref().unwrap_or(""),
                channels = self.links.len(),
                "host playthrough linked — the host plays what the clients hear"
            );
        }
    }

    fn pin(&mut self, host_id: u32, serial: Option<&str>) {
        let Some((_, md)) = &self.metadata else {
            return;
        };
        let host_name = self.nodes[&host_id].name.as_str();
        // pipewire-pulse pins by `object.serial`; a name is what older WirePlumber matched.
        let (type_, value) = match serial {
            Some(s) => (Some("Spa:Id"), s),
            None => (None, host_name),
        };
        for (id, node) in &self.nodes {
            if !node.voice || self.routed.contains(id) {
                continue;
            }
            md.set_property(*id, "target.object", type_, Some(value));
            tracing::info!(
                app = node.name,
                target = host_name,
                "voice-chat stream kept on the host output"
            );
            if self.routed.insert(*id) {
                hold_pin(*id);
            }
        }
    }

    /// Give each pinned app stream `-1` so it follows the claimed default, once per stream. A
    /// voice app the voice route keeps on the host stays put. WirePlumber forgets the app's
    /// remembered output on the write; [`clear`](Self::clear) writes it back.
    fn lift_pins(&mut self) {
        let Some((_, md)) = &self.metadata else {
            return;
        };
        let resolve = |t: &str| {
            self.nodes
                .values()
                .find(|n| n.name == t || n.serial.as_deref() == Some(t))
        };
        let mut lifts = Vec::new();
        for (id, node) in &self.nodes {
            if !node.movable || (self.voice && node.voice) || self.lifted.contains_key(id) {
                continue;
            }
            let meta = self.targets.get(id).map(String::as_str);
            let Some(output) = pinned_output(meta, node.asked.as_deref(), resolve) else {
                continue;
            };
            if !output.keeps_apps && LIFTS.lock().unwrap().insert(*id) {
                // Only a pin the metadata held is ours to write back.
                lifts.push((*id, node.name.clone(), output.name.clone(), meta.is_some()));
            }
        }
        for (id, app, output, held) in lifts {
            md.set_property(id, "target.object", Some("Spa:Id"), Some("-1"));
            tracing::info!(app, output, "app stream lifted off its remembered output");
            self.lifted.insert(id, Lift::Held(held.then_some(output)));
        }
    }

    /// Take the links down, undo the pins no other bridge holds, and give each lifted stream
    /// its remembered output back. `true` = an undo was written on this connection, now or at
    /// an earlier clear, and the caller must flush before disconnecting: `idle` clears, and the
    /// quit that follows can land in the same loop turn, before PipeWire got the writes.
    ///
    /// An app that closed during the session, or was lifted when the host died, keeps no
    /// remembered output: WirePlumber takes a target only through a live stream. It follows the
    /// default after that.
    pub(super) fn clear(&mut self, core: &pw::core::CoreRc) -> bool {
        // The session is over: the write-back's echo must not lift the stream again.
        self.lift = false;
        self.drop_links(core);
        let mut wrote = false;
        for id in self.routed.drain() {
            if release_pin(id) {
                if let Some((_, md)) = &self.metadata {
                    md.set_property(id, "target.object", None, None);
                    wrote = true;
                }
            }
        }
        for id in self.lifted.keys().copied().collect::<Vec<_>>() {
            let (Some(Lift::Held(output)), Some((_, md))) = (self.release_lift(id), &self.metadata)
            else {
                continue;
            };
            // Back by its current serial: a re-created output has a new one.
            let serial = output
                .and_then(|o| self.nodes.values().find(|n| n.name == o))
                .and_then(|n| n.serial.as_deref());
            md.set_property(id, "target.object", serial.map(|_| "Spa:Id"), serial);
            wrote = true;
        }
        self.wrote_undo |= wrote;
        self.wrote_undo
    }
}

#[cfg(test)]
mod tests {
    use super::{keeps_its_apps, pinned_output, pow2_quantum_app};

    #[test]
    fn a_pin_comes_from_the_metadata_before_the_app() {
        let nodes = [("desk", "40"), ("punktfunk-speaker-1-0", "41")];
        let resolve = |t: &str| {
            nodes
                .iter()
                .find(|(n, s)| *n == t || *s == t)
                .map(|(n, _)| n)
        };
        assert_eq!(pinned_output(Some("40"), None, resolve), Some(&"desk"));
        assert_eq!(pinned_output(None, Some("desk"), resolve), Some(&"desk"));
        assert_eq!(
            pinned_output(Some("41"), Some("desk"), resolve),
            Some(&"punktfunk-speaker-1-0")
        );
        assert_eq!(pinned_output(Some("-1"), Some("desk"), resolve), None);
        // Nothing to resolve to: the stream already falls back to the default.
        assert_eq!(pinned_output(Some("99"), None, resolve), None);
        assert_eq!(pinned_output(None, None, resolve), None);
    }

    #[test]
    fn apps_stay_on_our_nodes_and_on_gamepads() {
        assert!(keeps_its_apps("punktfunk-speaker-3445-6", None));
        let pad = "alsa_output.usb-Sony_Interactive_Entertainment_DualSense-00.HiFi__Speaker__sink";
        assert!(keeps_its_apps(pad, Some("gamepad")));
        assert!(!keeps_its_apps(
            "alsa_output.pci-0000_01_00.1.hdmi-stereo",
            None
        ));
        assert!(!keeps_its_apps("punktfunk", None));
    }

    #[test]
    fn pow2_quantum_app_matches_ryujinx_builds() {
        assert!(pow2_quantum_app(["Ryujinx"]));
        assert!(pow2_quantum_app(["Audio Stream", "ryujinx"]));
        assert!(pow2_quantum_app(["Ryujinx.Ava"]));
        assert!(!pow2_quantum_app(["wine64-preloader", "Umineko"]));
        assert!(!pow2_quantum_app([]));
    }
}
