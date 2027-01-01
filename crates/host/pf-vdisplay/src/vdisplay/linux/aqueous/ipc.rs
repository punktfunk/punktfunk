//! Aqueous's two sockets, both under `$XDG_RUNTIME_DIR/<instance>/`.
//!
//! `outputd.sock` makes and removes virtual outputs and changes any output's mode, place and
//! on or off: one JSON line asked, one answered. It is the socket `aqueousctl` talks to. A
//! change there leaves an output's place automatic unless it gives one. A head configured over
//! output management gets a fixed place, and Aqueous then moves every automatically placed
//! monitor to its right, so the host changes nothing that way. `<session>/ipc.sock` is the shell IPC, read
//! for the desk (outputs, workspaces, windows) and sent window and workspace commands: a `hello`
//! first, then requests that carry the session token `hello` answered, their ids counting up.
//!
//! The shell IPC has output requests too, but refuses them while the session is locked, and a
//! locked desk must still start a stream. outputd does not read the lock.
//!
//! Reply types ignore fields they do not name, and every optional field defaults.

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// One request's budget. Aqueous answers from its event loop; a wedged compositor must not
/// wedge the session thread that asked.
const BUDGET: Duration = Duration::from_secs(2);

/// Name the probe asks outputd to remove. Nothing ever creates it.
const PROBE_NAME: &str = "punktfunk-probe";

/// outputd's answer to a request it has no handler for: an Aqueous older than 1.8.0.
const UNKNOWN_OP: &str = "unknown op";

/// Aqueous answered a request with an error. The text is Aqueous's own.
#[derive(Debug)]
pub(crate) struct Refused(pub String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "aqueous refused the request: {}", self.0)
    }
}

impl std::error::Error for Refused {}

/// The live shell socket, resolved per call: an Aqueous restart opens a new one.
fn shell_socket() -> Result<PathBuf> {
    crate::session::aqueous_socket()
        .map(PathBuf::from)
        .context("find the Aqueous IPC socket (no AQUEOUS_SOCKET, no aqueous/*/ipc.sock)")
}

/// `outputd.sock` of the Aqueous whose shell socket is `shell`: beside its session folder.
fn outputd_beside(shell: &Path) -> Option<PathBuf> {
    Some(shell.parent()?.parent()?.join("outputd.sock"))
}

/// The Aqueous this host talks to, as its shell socket path, whose folder is random per
/// session: what a journal entry records as its `instance`. Empty when none is found, which an
/// undo reads as "not this one".
pub(crate) fn instance() -> String {
    crate::session::aqueous_socket().unwrap_or_default()
}

fn connect(path: &Path) -> Result<BufReader<UnixStream>> {
    let stream =
        UnixStream::connect(path).with_context(|| format!("connect {}", path.display()))?;
    stream.set_read_timeout(Some(BUDGET))?;
    stream.set_write_timeout(Some(BUDGET))?;
    Ok(BufReader::new(stream))
}

/// Send `request` as one line and read one line back.
fn exchange(stream: &mut BufReader<UnixStream>, request: &Value) -> Result<Value> {
    stream
        .get_mut()
        .write_all(format!("{request}\n").as_bytes())
        .with_context(|| format!("write aqueous request {request}"))?;
    let mut reply = String::new();
    stream
        .read_line(&mut reply)
        .with_context(|| format!("read aqueous reply to {request}"))?;
    serde_json::from_str(reply.trim())
        .with_context(|| format!("parse aqueous reply {:?}", reply.trim()))
}

/// An outputd reply when it says `ok` and turned no change down, else [`Refused`] with its
/// error text or the changes it rejected. A `set` says `ok` when any of its changes applied.
fn outputd_reply(reply: Value) -> Result<Value> {
    let rejected =
        (reply.get("rejections")).filter(|r| r.as_array().is_some_and(|a| !a.is_empty()));
    match (reply.get("error").and_then(Value::as_str), rejected) {
        (Some(error), _) => Err(Refused(error.to_string()).into()),
        (None, Some(rejected)) => Err(Refused(rejected.to_string()).into()),
        (None, None) if reply.get("ok").and_then(Value::as_bool) == Some(true) => Ok(reply),
        (None, None) => bail!("aqueous outputd reply is neither ok nor an error: {reply}"),
    }
}

fn outputd(request: Value) -> Result<Value> {
    let shell = shell_socket()?;
    let path = outputd_beside(&shell)
        .with_context(|| format!("no outputd.sock beside {}", shell.display()))?;
    outputd_reply(exchange(&mut connect(&path)?, &request)?)
}

fn create_request(name: &str) -> Value {
    json!({"op": "create_virtual", "name": name})
}

fn remove_request(name: &str) -> Value {
    json!({"op": "remove_virtual", "name": name})
}

/// Whether outputd's refusal of a [`PROBE_NAME`] removal comes from an Aqueous that has the
/// request. Every refusal but [`UNKNOWN_OP`] does.
fn has_virtual_outputs(refusal: &str) -> bool {
    !refusal.starts_with(UNKNOWN_OP)
}

/// outputd answers, from an Aqueous that makes virtual outputs. It is asked to remove an output
/// nothing ever creates.
pub(crate) fn probe() -> Result<()> {
    let Err(e) = outputd(remove_request(PROBE_NAME)) else {
        return Ok(());
    };
    match e.downcast_ref::<Refused>() {
        Some(r) if has_virtual_outputs(&r.0) => Ok(()),
        Some(_) => bail!("this Aqueous can't make a virtual output; update it to 1.8.0 or newer"),
        None => Err(e.context("ask aqueous over its output socket")),
    }
}

/// Make a virtual output named `name`. It starts enabled, at 1920x1080.
pub(crate) fn create_output(name: &str) -> Result<()> {
    outputd(create_request(name)).map(drop)
}

/// Remove the virtual output `name`. Aqueous refuses any output it did not make at runtime.
pub(crate) fn remove_output(name: &str) -> Result<()> {
    outputd(remove_request(name)).map(drop)
}

/// One `set`: each change names an output and what to change on it. Aqueous keeps every
/// setting a change leaves out, a dark output's mode and place included.
fn set_request(changes: Vec<Value>) -> Value {
    json!({"op": "set", "changes": changes})
}

/// A mode as Aqueous reads one, the rate to the millihertz.
fn mode_text(width: u32, height: u32, mhz: u32) -> String {
    format!("{width}x{height}@{}.{:03}", mhz / 1000, mhz % 1000)
}

/// Ask for `name` at this mode. Aqueous applies it after it answers: read the head back.
pub(crate) fn set_mode(name: &str, width: u32, height: u32, mhz: u32) -> Result<()> {
    let mode = mode_text(width, height, mhz);
    outputd(set_request(vec![json!({"name": name, "mode": mode})])).map(drop)
}

/// Ask for `name` on or off. Aqueous applies it after it answers: read the head back.
pub(crate) fn set_enabled(name: &str, on: bool) -> Result<()> {
    outputd(set_request(vec![json!({"name": name, "enabled": on})])).map(drop)
}

/// Move each head named to its `(x, y)`, all in one request.
pub(crate) fn place(moves: &[(String, i32, i32)]) -> Result<()> {
    let change = |(name, x, y): &(String, i32, i32)| json!({"name": name, "position": [x, y]});
    outputd(set_request(moves.iter().map(change).collect())).map(drop)
}

/// One shell IPC request. Every one after `hello` carries the session token.
fn shell_request(id: u64, session: Option<&str>, op: &str, params: Value) -> Value {
    let mut request = json!({"ipc": 1, "id": id.to_string(), "op": op, "params": params});
    if let Some(session) = session {
        request["session"] = json!(session);
    }
    request
}

/// The `result` of a shell reply, else [`Refused`] with its error code and message.
fn shell_result(mut reply: Value) -> Result<Value> {
    if reply.get("ok").and_then(Value::as_bool) == Some(true) {
        return Ok(reply.get_mut("result").map(Value::take).unwrap_or_default());
    }
    let text = |key: &str| reply["error"][key].as_str().unwrap_or_default().to_string();
    match (text("code"), text("message")) {
        (code, _) if code.is_empty() => bail!("aqueous reply is neither ok nor an error: {reply}"),
        (code, message) => Err(Refused(format!("{code}: {message}")).into()),
    }
}

/// One request on the shell IPC, on a connection of its own: `hello`, then `op`.
fn shell(op: &str, params: Value) -> Result<Value> {
    let mut stream = connect(&shell_socket()?)?;
    let hello = shell_result(exchange(
        &mut stream,
        &shell_request(1, None, "hello", json!({})),
    )?)?;
    let session = hello["session"]
        .as_str()
        .context("no session in the aqueous hello")?;
    shell_result(exchange(
        &mut stream,
        &shell_request(2, Some(session), op, params),
    )?)
}

/// An output as the shell IPC reports it. `id` lasts one Aqueous session; `name` is the
/// connector.
#[derive(Clone, Debug, Default, Deserialize)]
pub(crate) struct Output {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub active_workspace: Option<String>,
}

/// One of an output's workspaces. `number` is its 1-based place there.
#[derive(Clone, Debug, Default, Deserialize)]
pub(crate) struct Workspace {
    pub id: String,
    #[serde(default)]
    pub output: Option<String>,
    #[serde(default)]
    pub number: i64,
}

/// A mapped window. `workspace` and `output` are ids, absent on a window that is on neither.
#[derive(Clone, Debug, Default, Deserialize)]
pub(crate) struct Window {
    pub id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub app_id: Option<String>,
    /// What an Xwayland window has in place of `app_id`.
    #[serde(default)]
    pub class: Option<String>,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub output: Option<String>,
    #[serde(default)]
    pub focused: bool,
    #[serde(default)]
    pub fullscreen: bool,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Entity {
    Output(Output),
    Workspace(Workspace),
    Window(Window),
    #[serde(other)]
    Other,
}

/// The desk at one moment: every output, workspace and mapped window.
#[derive(Clone, Debug, Default)]
pub(crate) struct Desk {
    pub outputs: Vec<Output>,
    pub workspaces: Vec<Workspace>,
    pub windows: Vec<Window>,
}

impl Desk {
    /// The output whose connector is `name`.
    pub(crate) fn output(&self, name: &str) -> Option<&Output> {
        self.outputs.iter().find(|o| o.name == name)
    }

    /// The connector of the output with id `id`.
    pub(crate) fn connector(&self, id: &str) -> Option<&str> {
        let output = self.outputs.iter().find(|o| o.id == id)?;
        Some(output.name.as_str())
    }
}

/// The desk in a `snapshot` result.
pub(crate) fn parse_desk(result: &Value) -> Result<Desk> {
    let entities = result["batch"]["upsert"]
        .as_array()
        .context("no batch.upsert in the aqueous snapshot")?;
    let mut desk = Desk::default();
    for entity in entities {
        let decoded = Entity::deserialize(entity)
            .with_context(|| format!("decode aqueous entity {entity}"))?;
        match decoded {
            Entity::Output(o) => desk.outputs.push(o),
            Entity::Workspace(w) => desk.workspaces.push(w),
            Entity::Window(w) => desk.windows.push(w),
            Entity::Other => {}
        }
    }
    Ok(desk)
}

pub(crate) fn desk() -> Result<Desk> {
    parse_desk(&shell("snapshot", json!({}))?)
}

/// Run one command: `action` with its own `fields`. Aqueous refuses every command while the
/// session is locked.
pub(crate) fn command(action: &str, fields: Value) -> Result<()> {
    shell("command", json!({"action": action, "fields": fields})).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The lines as Aqueous 1.8.0 reads them. outputd counts the keys of a request, so neither
    /// carries one more.
    #[test]
    fn requests_are_the_lines_aqueous_reads() {
        let line = |text: &str| serde_json::from_str::<Value>(text).unwrap();
        assert_eq!(
            create_request("PF-3"),
            line(r#"{"op":"create_virtual","name":"PF-3"}"#)
        );
        assert_eq!(
            remove_request("PF-3"),
            line(r#"{"op":"remove_virtual","name":"PF-3"}"#)
        );
        assert_eq!(
            set_request(vec![
                json!({"name": "PF-3", "mode": mode_text(1280, 720, 59_940)})
            ]),
            line(r#"{"op":"set","changes":[{"name":"PF-3","mode":"1280x720@59.940"}]}"#)
        );
        assert_eq!(
            shell_request(1, None, "hello", json!({})),
            line(r#"{"ipc":1,"id":"1","op":"hello","params":{}}"#)
        );
        let command = json!({"action": "window.fullscreen", "fields": {"id": "w", "value": true}});
        assert_eq!(
            shell_request(2, Some("6b94"), "command", command),
            line(
                r#"{"ipc":1,"id":"2","session":"6b94","op":"command","params":{"action":"window.fullscreen","fields":{"id":"w","value":true}}}"#
            )
        );
        assert!(!create_request("PF-3").to_string().contains('\n'));
    }

    fn refusal(r: Result<Value>) -> String {
        r.unwrap_err().downcast::<Refused>().unwrap().0
    }

    #[test]
    fn a_reply_is_its_payload_or_aqueous_own_refusal() {
        let made = json!({"ok": true, "name": "PF-3", "output": {"name": "PF-3"}});
        assert_eq!(outputd_reply(made.clone()).unwrap(), made);
        let taken = json!({"ok": false, "error": "output already exists"});
        assert_eq!(refusal(outputd_reply(taken)), "output already exists");
        assert!(outputd_reply(json!({})).is_err());
        // A `set` that applied one change and turned another down still says `ok`.
        let partial = json!({"ok": true, "applied": 1, "rejected": 1, "outputs": [],
            "rejections": [{"matcher": "DP-9", "error": "unknown output"}]});
        assert!(refusal(outputd_reply(partial)).contains("DP-9"));
        let applied = json!({"ok": true, "applied": 1, "rejected": 0, "rejections": []});
        assert!(outputd_reply(applied).is_ok());

        let hello = json!({"ipc": 1, "id": "1", "ok": true, "result": {"session": "6b94"}});
        assert_eq!(shell_result(hello).unwrap()["session"], "6b94");
        let locked = json!({"ipc": 1, "id": "2", "ok": false,
            "error": {"code": "locked", "message": "Session is locked"}});
        assert_eq!(refusal(shell_result(locked)), "locked: Session is locked");
        assert!(shell_result(json!({"ipc": 1})).is_err());
    }

    /// Only an Aqueous with no such request answers the probe `unknown op`.
    #[test]
    fn the_probe_tells_an_aqueous_without_virtual_outputs() {
        assert!(!has_virtual_outputs("unknown op"));
        for refusal in ["output not found", "display preview busy"] {
            assert!(has_virtual_outputs(refusal), "{refusal}");
        }
    }

    #[test]
    fn outputd_sits_beside_the_session_folder() {
        let shell = Path::new("/run/user/1000/aqueous-git/6b94a179/ipc.sock");
        assert_eq!(
            outputd_beside(shell).unwrap(),
            Path::new("/run/user/1000/aqueous-git/outputd.sock")
        );
        assert!(outputd_beside(Path::new("ipc.sock")).is_none());
    }

    /// A snapshot as 1.8.0 writes one, cut to the fields read here and one kind that is not.
    #[test]
    fn a_snapshot_decodes_to_the_desk() {
        let result = json!({"batch": {"schema": 1, "type": "snapshot", "removed": [], "upsert": [
            {"kind": "output", "id": "2", "name": "PF-3", "enabled": true, "powered": true,
             "scale": 1.0, "active_workspace": "7"},
            {"kind": "workspace", "id": "7", "output": "2", "name": "1", "number": 1,
             "active": true, "urgent": false},
            {"kind": "window", "id": "abc", "backend": "xwayland", "app_id": null,
             "class": "steam", "title": "Steam", "workspace": "7", "output": "2",
             "focused": true, "fullscreen": false},
            {"kind": "window", "id": "def", "workspace": null, "output": null},
            {"kind": "seat", "id": "seat0", "output": "2"},
            {"kind": "session", "id": "session", "locked": false},
        ]}});
        let desk = parse_desk(&result).unwrap();
        assert_eq!(desk.output("PF-3").unwrap().id, "2");
        assert_eq!(desk.connector("2"), Some("PF-3"));
        assert_eq!(desk.connector("9"), None);
        assert_eq!(
            desk.output("PF-3").unwrap().active_workspace.as_deref(),
            Some("7")
        );
        assert_eq!(desk.workspaces.len(), 1);
        assert_eq!(desk.workspaces[0].number, 1);
        assert_eq!(desk.windows.len(), 2);
        assert_eq!(desk.windows[0].class.as_deref(), Some("steam"));
        assert!(desk.windows[0].app_id.is_none() && desk.windows[1].output.is_none());
        assert!(parse_desk(&json!({"batch": {}})).is_err());
    }
}
