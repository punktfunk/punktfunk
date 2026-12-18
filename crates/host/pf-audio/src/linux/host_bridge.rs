//! What the operator hears while a session runs, next to the stream sink.
//!
//! Both jobs key on `host`: the output the claim found elected before it
//! pointed the default at the stream sink ([`super::stream_sink::host_sink`]).
//!
//! * Playthrough (`audio.output_mode = host_and_client`): link the stream
//!   sink's monitor ports to that output, channel by channel, so the host
//!   plays what the clients hear. An isolated session plays through a fold
//!   sink instead, where a channel the output lacks joins the nearest it has
//!   3 dB down ([`playthrough_channels`]). The links belong to this connection;
//!   parking the capturer takes them down.
//! * An isolated session's desktop sink plays into its held sink, the one the
//!   capture reads.
//! * Voice chat on the host (`PUNKTFUNK_AUDIO_VOICE_CHAT=host`): pin voice
//!   apps' output streams to that output (`target.object` on the `default`
//!   metadata, as `pactl move-sink-input` does) so the clients never hear
//!   their own voices back. Cleared at session end; the app follows the
//!   default again.
//!
//! Nodes, ports, the metadata object and the host name all arrive on their
//! own schedule; every event ends in [`HostBridge::sync`], which does what it
//! can with what is known.

use pipewire as pw;
use pw::proxy::ProxyT;
use std::collections::{HashMap, HashSet};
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

/// The level of a channel played on a neighbour, the standard downmix's −3 dB.
const FOLD_GAIN: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// The host output's channels that play the sink's `channel`: the same one, else the nearest it
/// has. Empty for a subwoofer channel with no subwoofer.
fn playthrough_channels(channel: &str, has: impl Fn(&str) -> bool) -> Vec<&str> {
    if has(channel) {
        return vec![channel];
    }
    let nearest: &[&'static str] = match channel {
        "FC" => return vec!["FL", "FR"],
        "SL" => &["RL", "FL"],
        "SR" => &["RR", "FR"],
        "RL" => &["SL", "FL"],
        "RR" => &["SR", "FR"],
        _ => &[],
    };
    nearest
        .iter()
        .copied()
        .find(|c| has(c))
        .into_iter()
        .collect()
}

struct PortInfo {
    node: u32,
    output: bool,
    monitor: bool,
    channel: String,
}

/// The links that play sink `from`'s monitor on node `to`: monitor port, input port, channel.
/// `fold`: a channel `to` lacks plays on the nearest it has; else only equal channels link.
/// Ports are announced one at a time, so a channel's place can change until the last one is here.
fn monitor_links(
    ports: &HashMap<u32, PortInfo>,
    from: u32,
    to: u32,
    fold: bool,
) -> Vec<(u32, u32, String)> {
    let input = |channel: &str| {
        ports
            .iter()
            .find(|(_, p)| p.node == to && !p.output && p.channel == channel)
            .map(|(id, _)| *id)
    };
    let mut links = Vec::new();
    for (out_id, out) in ports {
        if out.node != from || !out.output || !out.monitor {
            continue;
        }
        let channels = match fold {
            true => playthrough_channels(&out.channel, |c| input(c).is_some()),
            false => vec![out.channel.as_str()],
        };
        for in_id in channels.into_iter().filter_map(input) {
            links.push((*out_id, in_id, out.channel.clone()));
        }
    }
    links
}

/// Per channel of a fold sink laid out as `channels`, its level on an output that `has` some
/// channels: full on its own channel, [`FOLD_GAIN`] on a neighbour's.
fn fold_volumes<'a>(
    channels: impl IntoIterator<Item = &'a str>,
    has: impl Fn(&str) -> bool,
) -> Vec<f32> {
    channels
        .into_iter()
        .map(|c| if has(c) { 1.0 } else { FOLD_GAIN })
        .collect()
}

/// A null sink a bridge made, which ends with its connection.
pub(super) struct MadeSink {
    name: String,
    _node: pw::node::Node,
    _listener: pw::proxy::ProxyListener,
    /// Set once the registry announces the node.
    levels: Option<Levels>,
}

/// A fold sink's channel levels, written again whenever the node reports others: a write that
/// lands while WirePlumber still sets the node up is lost.
struct Levels {
    node: std::rc::Rc<pw::node::Node>,
    _listener: pw::node::NodeListener,
    wanted: std::rc::Rc<std::cell::RefCell<Vec<f32>>>,
}

impl Levels {
    fn watch(node: pw::node::Node) -> Levels {
        let node = std::rc::Rc::new(node);
        let wanted = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let _listener = node
            .add_listener_local()
            .param({
                let (node, wanted) = (std::rc::Rc::downgrade(&node), wanted.clone());
                move |_seq, id, _index, _next, param| {
                    if id != pw::spa::param::ParamType::Props {
                        return;
                    }
                    let wanted = wanted.borrow();
                    let now = param.and_then(|p| channel_volumes(p.as_bytes()));
                    let off = now.is_some_and(|v| !same_levels(&v, &wanted));
                    if let (true, Some(node)) = (off && !wanted.is_empty(), node.upgrade()) {
                        write_levels(&node, &wanted);
                    }
                }
            })
            .register();
        node.subscribe_params(&[pw::spa::param::ParamType::Props]);
        Levels {
            node,
            _listener,
            wanted,
        }
    }

    fn set(&self, levels: Vec<f32>) {
        if !same_levels(&self.wanted.borrow(), &levels) {
            write_levels(&self.node, &levels);
            *self.wanted.borrow_mut() = levels;
        }
    }
}

fn write_levels(node: &pw::node::Node, levels: &[f32]) {
    match super::pad_card_volume::channel_volumes(levels) {
        Ok(pod) => {
            if let Some(pod) = pw::spa::pod::Pod::from_bytes(&pod) {
                node.set_param(pw::spa::param::ParamType::Props, 0, pod);
            }
        }
        Err(e) => tracing::warn!(error = %format!("{e:#}"), "fold levels not written"),
    }
}

fn same_levels(a: &[f32], b: &[f32]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-4)
}

/// The `channelVolumes` of a node's `Props` pod.
fn channel_volumes(pod: &[u8]) -> Option<Vec<f32>> {
    use pw::spa::pod::{deserialize::PodDeserializer, Value, ValueArray};
    let (_, Value::Object(obj)) = PodDeserializer::deserialize_any_from(pod).ok()? else {
        return None;
    };
    obj.properties
        .into_iter()
        .find_map(|p| match (p.key, p.value) {
            (pw::spa::sys::SPA_PROP_channelVolumes, Value::ValueArray(ValueArray::Float(v))) => {
                Some(v)
            }
            _ => None,
        })
}

impl MadeSink {
    pub(super) fn new(
        core: &pw::core::CoreRc,
        name: &str,
        channels: u32,
        rate_hz: u32,
    ) -> anyhow::Result<MadeSink> {
        let (_node, _listener) = super::create_null_sink(core, name, channels, rate_hz)?;
        Ok(MadeSink {
            name: name.to_owned(),
            _node,
            _listener,
            levels: None,
        })
    }
}

/// A link this bridge made, by its monitor port and input port.
struct Wire {
    out: u32,
    inp: u32,
    link: pw::link::Link,
    _listener: pw::proxy::ProxyListener,
}

pub(super) struct HostBridge {
    playthrough: bool,
    voice: bool,
    voice_apps: Vec<String>,
    /// Our stream sink's `node.name`.
    sink: String,
    /// An isolated session's desktop sink, which plays into `sink`.
    pub(super) desktop: Option<MadeSink>,
    /// An isolated session's playthrough: `sink` plays into it, it plays on the host output.
    pub(super) fold: Option<MadeSink>,
    host: Option<String>,
    nodes: HashMap<u32, NodeInfo>,
    ports: HashMap<u32, PortInfo>,
    links: Vec<Wire>,
    /// Some link reaches the host output.
    plays_host: bool,
    /// Voice streams pinned to `host`, by node id.
    routed: HashSet<u32>,
    /// The `default` metadata and its global id; WirePlumber re-creates it on restart.
    metadata: Option<(u32, pw::metadata::Metadata)>,
    /// [`clear`](Self::clear) has written an undo on this connection.
    wrote_undo: bool,
}

impl HostBridge {
    /// `playthrough` / `voice`: whether this bridge does each job.
    pub(super) fn new(sink: &str, playthrough: bool, voice: bool) -> HostBridge {
        HostBridge {
            playthrough,
            voice,
            voice_apps: pf_host_config::config().audio_voice_apps.clone(),
            sink: sink.to_owned(),
            desktop: None,
            fold: None,
            host: None,
            nodes: HashMap::new(),
            ports: HashMap::new(),
            links: Vec::new(),
            plays_host: false,
            routed: HashSet::new(),
            metadata: None,
            wrote_undo: false,
        }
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
        self.plays_host && self.host.as_deref() == Some(name)
    }

    /// Record a registry global, flagging voice-chat and [`POW2_QUANTUM_APPS`] output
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
                if let Some(fold) = self.fold.as_mut().filter(|f| f.name == name) {
                    fold.levels = registry.bind(global).ok().map(Levels::watch);
                }
                let voice = output && pf_host_config::voice_app_matches(app(), &self.voice_apps);
                let pow2 = output && pow2_quantum_app(app());
                self.nodes.insert(
                    global.id,
                    NodeInfo {
                        name: name.to_owned(),
                        serial: props.get("object.serial").map(str::to_owned),
                        voice,
                        pow2,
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
    /// WirePlumber a new metadata: either way every pin is written again on the next sync.
    pub(super) fn on_remove(&mut self, id: u32) {
        let host_gone = self
            .nodes
            .get(&id)
            .is_some_and(|n| self.host.as_deref() == Some(n.name.as_str()));
        let metadata_gone = self.metadata.as_ref().is_some_and(|(m, _)| *m == id);
        if metadata_gone {
            self.metadata = None;
        }
        if host_gone || metadata_gone {
            for r in self.routed.drain() {
                release_pin(r);
            }
        }
        self.nodes.remove(&id);
        self.ports.remove(&id);
        if self.routed.remove(&id) {
            release_pin(id);
        }
        self.links.retain(|w| w.out != id && w.inp != id);
    }

    /// The claim reports the host output after every claim. A change drops the
    /// old pins; the next [`sync`](Self::sync) relinks and pins again.
    pub(super) fn set_host(&mut self, host: Option<String>) {
        if self.host == host {
            return;
        }
        for r in self.routed.drain() {
            release_pin(r);
        }
        self.host = host;
    }

    /// Proxies this bridge created, whose errors are theirs alone (a refused link).
    pub(super) fn owns_proxy(&self, id: u32) -> bool {
        self.links.iter().any(|w| w.link.upcast_ref().id() == id)
            || self
                .metadata
                .as_ref()
                .is_some_and(|(_, m)| m.upcast_ref().id() == id)
    }

    /// Destroyed on the server: a dropped proxy leaves the link up until the connection ends.
    fn drop_links(&mut self, core: &pw::core::CoreRc) {
        for w in self.links.drain(..) {
            let _ = core.destroy_object(w.link);
        }
    }

    fn node_id(&self, name: &str) -> Option<u32> {
        self.nodes
            .iter()
            .find(|(_, n)| n.name == name)
            .map(|(id, _)| *id)
    }

    pub(super) fn sync(&mut self, core: &pw::core::CoreRc) {
        let host = self.host.as_deref().and_then(|h| self.node_id(h));
        self.link(core, host);
        if let (true, Some(host_id)) = (self.voice, host) {
            let serial = self.nodes[&host_id].serial.clone();
            self.pin(host_id, serial.as_deref());
        }
    }

    /// Every link the nodes known so far allow: the desktop sink into the stream sink, and the
    /// stream sink, through the fold sink if there is one, onto the host output.
    fn wanted(&self, host: Option<u32>) -> Vec<(u32, u32, String)> {
        let Some(sink) = self.node_id(&self.sink) else {
            return Vec::new();
        };
        let made = |m: &Option<MadeSink>| m.as_ref().and_then(|m| self.node_id(&m.name));
        let mut links = Vec::new();
        if let Some(desktop) = made(&self.desktop) {
            links.extend(monitor_links(&self.ports, desktop, sink, false));
        }
        let host = host.filter(|_| self.playthrough);
        match (made(&self.fold), host) {
            (Some(fold), Some(host)) => {
                links.extend(monitor_links(&self.ports, sink, fold, false));
                links.extend(monitor_links(&self.ports, fold, host, true));
            }
            (None, Some(host)) => links.extend(monitor_links(&self.ports, sink, host, false)),
            _ => {}
        }
        links
    }

    /// Make the [`wanted`](Self::wanted) links that are missing, take down the rest, and set the
    /// fold sink's levels for the host output's channels.
    fn link(&mut self, core: &pw::core::CoreRc, host: Option<u32>) {
        let mut pairs = self.wanted(host);
        let wanted = |o: u32, i: u32| pairs.iter().any(|(a, b, _)| (*a, *b) == (o, i));
        let (kept, stale) = std::mem::take(&mut self.links)
            .into_iter()
            .partition(|w| wanted(w.out, w.inp));
        self.links = stale;
        self.drop_links(core);
        self.links = kept;
        pairs.retain(|(o, i, _)| !self.links.iter().any(|w| (w.out, w.inp) == (*o, *i)));
        self.set_fold_volumes(host);
        let host_inputs: HashSet<u32> = (self.ports.iter())
            .filter(|(_, p)| host.is_some_and(|h| p.node == h) && !p.output)
            .map(|(id, _)| *id)
            .collect();
        let first = !self.plays_host && pairs.iter().any(|(_, i, _)| host_inputs.contains(i));
        for (out_id, in_id, channel) in pairs {
            let (Some(out), Some(inp)) = (self.ports.get(&out_id), self.ports.get(&in_id)) else {
                continue;
            };
            let mut props = pw::properties::PropertiesBox::new();
            props.insert("link.output.node", out.node.to_string());
            props.insert("link.output.port", out_id.to_string());
            props.insert("link.input.node", inp.node.to_string());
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
                    self.links.push(Wire {
                        out: out_id,
                        inp: in_id,
                        link,
                        _listener: listener,
                    });
                }
                Err(e) => tracing::warn!(error = %e, "host playthrough link not created"),
            }
        }
        self.plays_host = self.links.iter().any(|w| host_inputs.contains(&w.inp));
        if first {
            tracing::info!(
                host = self.host.as_deref().unwrap_or(""),
                channels = self.links.len(),
                "host playthrough linked — the host plays what the clients hear"
            );
        }
    }

    /// Set the fold sink's levels for the channels the host output's ports say it has.
    fn set_fold_volumes(&self, host: Option<u32>) {
        let (Some(fold), Some(host)) = (&self.fold, host.filter(|_| self.playthrough)) else {
            return;
        };
        let Some(levels) = &fold.levels else {
            return;
        };
        let inputs = || (self.ports.values()).filter(|p| p.node == host && !p.output);
        if inputs().next().is_none() {
            return;
        }
        let order = punktfunk_core::audio::spa_channel_order(8);
        let has = |c: &str| inputs().any(|p| p.channel == c);
        levels.set(fold_volumes(order.iter().map(|(_, n)| *n), has));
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

    /// Take the links down and undo the pins no other bridge holds, so the apps follow the
    /// default again. `true` = an undo was written on this connection, now or at an earlier
    /// clear, and the caller must flush before disconnecting: `idle` clears, and the quit that
    /// follows can land in the same loop turn, before PipeWire got the writes.
    pub(super) fn clear(&mut self, core: &pw::core::CoreRc) -> bool {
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
        self.wrote_undo |= wrote;
        self.wrote_undo
    }
}

#[cfg(test)]
mod tests {
    use super::{
        fold_volumes, monitor_links, playthrough_channels, pow2_quantum_app, PortInfo, FOLD_GAIN,
    };
    use std::collections::HashMap;

    /// No channel of a 7.1 sink is lost on smaller speakers, but the subwoofer's.
    #[test]
    fn playthrough_folds_the_channels_an_output_lacks() {
        let on = |host: &'static [&'static str], channel: &'static str| {
            playthrough_channels(channel, |c| host.contains(&c))
        };
        let stereo = &["FL", "FR"];
        assert_eq!(on(stereo, "FL"), ["FL"]);
        assert_eq!(on(stereo, "FC"), ["FL", "FR"]);
        assert_eq!(
            (on(stereo, "RL"), on(stereo, "SR")),
            (vec!["FL"], vec!["FR"])
        );
        assert!(on(stereo, "LFE").is_empty());
        let surround = &["FL", "FR", "FC", "LFE", "RL", "RR"];
        assert_eq!(on(surround, "FC"), ["FC"]);
        assert_eq!(
            (on(surround, "SL"), on(surround, "SR")),
            (vec!["RL"], vec!["RR"])
        );
    }

    /// A rear channel leaves the front speaker once the output's own rear port is announced.
    #[test]
    fn playthrough_moves_a_channel_to_a_port_that_comes_later() {
        let port = |node, output, channel: &str| PortInfo {
            node,
            output,
            monitor: output,
            channel: channel.into(),
        };
        let (sink, host) = (1, 2);
        let mut ports = HashMap::from([
            (10, port(sink, true, "RL")),
            (20, port(host, false, "FL")),
            (30, port(3, true, "RL")),
        ]);
        let links = monitor_links(&ports, sink, host, true);
        assert_eq!(links, [(10, 20, "RL".to_string())]);
        assert!(monitor_links(&ports, sink, host, false).is_empty());
        ports.insert(21, port(host, false, "RL"));
        let links = monitor_links(&ports, sink, host, true);
        assert_eq!(links, [(10, 21, "RL".to_string())]);
    }

    /// A shared sink plays on the host output by equal channels only: the fold is an isolated
    /// session's.
    #[test]
    fn a_shared_sink_links_equal_channels_only() {
        let mut bridge = super::HostBridge::new("sink", true, false);
        for (id, name) in [(1, "sink"), (2, "host")] {
            let node = super::NodeInfo {
                name: name.into(),
                serial: None,
                voice: false,
                pow2: false,
            };
            bridge.nodes.insert(id, node);
        }
        let port = |node, output, channel: &str| PortInfo {
            node,
            output,
            monitor: output,
            channel: channel.into(),
        };
        bridge.ports = HashMap::from([
            (10, port(1, true, "FL")),
            (11, port(1, true, "FC")),
            (20, port(2, false, "FL")),
            (21, port(2, false, "FR")),
        ]);
        assert_eq!(bridge.wanted(Some(2)), [(10, 20, "FL".to_string())]);
        assert_eq!(
            monitor_links(&bridge.ports, 1, 2, true).len(),
            3,
            "a fold would"
        );
    }

    /// A channel played on a neighbour is 3 dB down; one the output has is at full level.
    #[test]
    fn a_folded_channel_plays_3_db_down() {
        let seven_one = ["FL", "FR", "FC", "LFE", "RL", "RR", "SL", "SR"];
        let stereo = |c: &str| ["FL", "FR"].contains(&c);
        let levels = fold_volumes(seven_one, stereo);
        let g = FOLD_GAIN;
        assert_eq!(levels, [1.0, 1.0, g, g, g, g, g, g]);
        assert!((20.0 * g.log10() + 3.0).abs() < 0.02);
        let five_one = |c: &str| ["FL", "FR", "FC", "LFE", "RL", "RR"].contains(&c);
        let levels = fold_volumes(seven_one, five_one);
        assert_eq!(levels, [1.0, 1.0, 1.0, 1.0, 1.0, 1.0, g, g]);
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
