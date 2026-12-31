//! What a parent writes to a running `punktfunk-session --ctl-stdin`, and the session's
//! answers. The lines the session writes on stdout are [`crate::orchestrate::SessionLine`].
//!
//! One line on stdin is one JSON message: an object with one key, which names what to set
//! and carries the value it takes, as `{"mute":true}`. A command with no value is its bare
//! name, as `"quit"`. A value is a state and never a toggle, so a parent sends what it wants
//! without knowing what the session has.
//!
//! The session answers on stdout. [`State`] is written once the session is connected and
//! again when one of its values changes, whoever changed it. [`Rejected`] answers a line the
//! session did not apply. Stdin closing ends the session as `"quit"` does.
//!
//! A controller session reads `quit` and `mute` alone. It starts muted, and unmuted it also
//! plays the host's sound here. Its `state` line holds `mute` alone ([`emit_mute`]), and comes
//! only toward a host that sends its sound on request: a parent shows its switch on one.
//!
//! The console (`--browse`) reads [`CONSOLE_COMMANDS`] alone, and outlives a closed pipe.
//!
//! A new command is a [`Command`] variant and its name in [`COMMANDS`]. The `hello` line
//! lists those names, so a parent can tell what the build it started reads.

use crate::settings::MouseMode;
use punktfunk_core::config::Mode;
use punktfunk_core::hud::StatsVerbosity;
use serde::{Deserialize, Serialize};
use std::sync::mpsc::Receiver;

/// The session flag that turns the channel on.
pub const STDIN_ARG: &str = "--ctl-stdin";

/// The name of every command this build reads, as the `hello` line lists them.
pub const COMMANDS: &[&str] = &["quit", "mode", "mute", "stats", "mouse", "fullscreen"];

/// The name of every command the console reads.
pub const CONSOLE_COMMANDS: &[&str] = &["quit", "yield"];

/// The most characters of a refused line that [`Rejected`] sends back.
const LINE_ECHO_MAX: usize = 256;

/// One command off stdin.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Command {
    /// End the session as closing its window does: the host is told, and the exit code is 0.
    Quit,
    /// Ask the host for another mode. The host may refuse it.
    Mode(ModeSpec),
    /// Silence this device's speakers. The host and its other viewers keep the sound.
    Mute(bool),
    /// The statistics overlay's tier. The `stats` line is written at every tier.
    Stats(StatsVerbosity),
    /// The mouse model that runs. Game Mode on the host keeps the mouse captured.
    Mouse(MouseMode),
    Fullscreen(bool),
    /// End the console unless a stream runs in it. A running stream then says that it runs.
    Yield,
}

/// A mode on the wire: `{"w":1920,"h":1080,"hz":60}`. `hz` takes a fraction, as `59.94`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModeSpec {
    pub w: u32,
    pub h: u32,
    /// The rate in millihertz.
    #[serde(rename = "hz", with = "hertz")]
    pub mhz: u32,
}

impl From<Mode> for ModeSpec {
    fn from(mode: Mode) -> ModeSpec {
        ModeSpec {
            w: mode.width,
            h: mode.height,
            mhz: mode.millihz(),
        }
    }
}

impl From<ModeSpec> for Mode {
    fn from(mode: ModeSpec) -> Mode {
        Mode::exact(mode.w, mode.h, mode.mhz)
    }
}

/// `hz` as JSON: a whole rate is written as an integer, any other as a decimal.
mod hertz {
    pub fn serialize<S: serde::Serializer>(mhz: &u32, to: S) -> Result<S::Ok, S::Error> {
        match mhz % 1000 {
            0 => to.serialize_u32(mhz / 1000),
            _ => to.serialize_f64(f64::from(*mhz) / 1000.0),
        }
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(from: D) -> Result<u32, D::Error> {
        let hz = <f64 as serde::Deserialize>::deserialize(from)?;
        // The cast saturates: a negative or non-finite rate reads as zero, which no mode has.
        Ok((hz * 1000.0).round() as u32)
    }
}

/// What the commands set, as it is now. A field has its command's name and its value's form,
/// so any field of a `state` line can be sent back as a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct State {
    pub mode: ModeSpec,
    pub mute: bool,
    pub stats: StatsVerbosity,
    pub mouse: MouseMode,
    pub fullscreen: bool,
}

/// The `state` line of a controller session, which has no picture to set.
fn mute_line(muted: bool) -> String {
    format!(r#"{{"state":{{"mute":{muted}}}}}"#)
}

/// Write a controller session's [`State`] to stdout, as [`crate::orchestrate::emit`] writes a
/// line: a reader that is gone is no error.
pub fn emit_mute(muted: bool) {
    use std::io::Write as _;
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{}", mute_line(muted));
    let _ = out.flush();
}

/// Why a line was not applied: a stable word for a program to branch on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// This build has no command of that name. A newer build may.
    Unknown,
    /// The line is not a command, or its value has the wrong form.
    Invalid,
    /// A good command that this session can't apply.
    Unavailable,
    /// The host said no.
    Refused,
}

/// The answer to a line the session did not apply.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Rejected {
    /// The line as it came, cut at [`LINE_ECHO_MAX`] characters.
    pub line: String,
    pub reason: Reason,
    /// English, for the developer of the parent. A program branches on `reason`.
    pub detail: String,
}

impl Rejected {
    pub fn new(line: &str, reason: Reason, detail: impl Into<String>) -> Rejected {
        Rejected {
            line: line.chars().take(LINE_ECHO_MAX).collect(),
            reason,
            detail: detail.into(),
        }
    }
}

/// A command and the line it came on, which a later [`Rejected`] sends back.
#[derive(Clone, Debug, PartialEq)]
pub struct Received {
    pub command: Command,
    pub line: String,
}

/// Read one stdin line. `Err` is the answer to write.
pub fn parse(line: &str) -> Result<Command, Rejected> {
    let rejected = |reason, detail: String| Rejected::new(line, reason, detail);
    let value: serde_json::Value = serde_json::from_str(line)
        .map_err(|e| rejected(Reason::Invalid, format!("not JSON: {e}")))?;
    let name = match &value {
        serde_json::Value::String(name) => name.as_str(),
        serde_json::Value::Object(map) if map.len() == 1 => {
            map.keys().next().map_or("", String::as_str)
        }
        _ => {
            let detail = "a command is a name or an object with one key";
            return Err(rejected(Reason::Invalid, detail.into()));
        }
    };
    if !COMMANDS.contains(&name) && !CONSOLE_COMMANDS.contains(&name) {
        let detail = format!("no command named {name} in this build");
        return Err(rejected(Reason::Unknown, detail));
    }
    match serde_json::from_value(value) {
        Ok(Command::Mode(mode)) if mode.w == 0 || mode.h == 0 || mode.mhz == 0 => {
            let detail = "a mode needs w, h and hz above zero";
            Err(rejected(Reason::Invalid, detail.into()))
        }
        Ok(command) => Ok(command),
        Err(e) => Err(rejected(Reason::Invalid, e.to_string())),
    }
}

/// Read commands off `from` on a thread of its own until it closes. A line that does not
/// parse goes to `reject`. The end of `from` sends [`Command::Quit`]: the parent closed the
/// pipe or is gone.
pub fn listen(
    from: impl std::io::Read + Send + 'static,
    mut reject: impl FnMut(Rejected) + Send + 'static,
) -> std::io::Result<Receiver<Received>> {
    let (tx, rx) = std::sync::mpsc::channel();
    let read = move || {
        use std::io::BufRead as _;
        for line in std::io::BufReader::new(from).lines() {
            let line = match line {
                Ok(line) => line,
                Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                    reject(Rejected::new("", Reason::Invalid, "the line is not UTF-8"));
                    continue;
                }
                Err(_) => break,
            };
            if line.trim().is_empty() {
                continue;
            }
            match parse(&line) {
                Ok(command) => {
                    if tx.send(Received { command, line }).is_err() {
                        return;
                    }
                }
                Err(rejected) => reject(rejected),
            }
        }
        let _ = tx.send(Received {
            command: Command::Quit,
            line: String::new(),
        });
    };
    std::thread::Builder::new()
        .name("pf-session-stdin".into())
        .spawn(read)?;
    Ok(rx)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The lines the developer docs show, each with the command it is.
    #[test]
    fn the_documented_lines_parse() {
        let mode = ModeSpec {
            w: 1920,
            h: 1080,
            mhz: 60_000,
        };
        let lines = [
            (r#""quit""#, Command::Quit),
            (
                r#"{"mode":{"w":1920,"h":1080,"hz":60}}"#,
                Command::Mode(mode),
            ),
            (r#"{"mute":true}"#, Command::Mute(true)),
            (r#"{"stats":"off"}"#, Command::Stats(StatsVerbosity::Off)),
            (r#"{"mouse":"desktop"}"#, Command::Mouse(MouseMode::Desktop)),
            (r#"{"fullscreen":false}"#, Command::Fullscreen(false)),
        ];
        for (line, command) in lines {
            assert_eq!(parse(line), Ok(command), "{line}");
        }
        // One documented line per name: a command left out of the list is refused as unknown.
        assert_eq!(lines.len(), COMMANDS.len());
        assert_eq!(parse(r#""yield""#), Ok(Command::Yield));
        let fraction = parse(r#"{"mode":{"w":1280,"h":720,"hz":59.94}}"#);
        assert!(matches!(fraction, Ok(Command::Mode(m)) if m.mhz == 59_940));
    }

    /// A refusal names why, and sends the line back.
    #[test]
    fn a_line_that_is_no_command_says_why() {
        let reason = |line: &str| parse(line).map_err(|r| r.reason);
        assert_eq!(reason(r#"{"bitrate_kbps":20000}"#), Err(Reason::Unknown));
        assert_eq!(reason(r#""pause""#), Err(Reason::Unknown));
        assert_eq!(reason("quit"), Err(Reason::Invalid));
        assert_eq!(reason(r#"{"mute":"yes"}"#), Err(Reason::Invalid));
        assert_eq!(
            reason(r#"{"mute":true,"stats":"off"}"#),
            Err(Reason::Invalid)
        );
        assert_eq!(reason(r#"{"stats":"loud"}"#), Err(Reason::Invalid));
        for zero in [
            r#"{"mode":{"w":0,"h":1080,"hz":60}}"#,
            r#"{"mode":{"w":1920,"h":1080,"hz":0}}"#,
            r#"{"mode":{"w":1920,"h":1080,"hz":-60}}"#,
        ] {
            assert_eq!(reason(zero), Err(Reason::Invalid), "{zero}");
        }
        let long = format!(r#"{{"mute":"{}"}}"#, "é".repeat(400));
        let Err(rejected) = parse(&long) else {
            panic!("a string is no mute value");
        };
        assert_eq!(rejected.line.chars().count(), LINE_ECHO_MAX);
    }

    /// The `state` line's fields are the commands: each goes back in as one.
    #[test]
    fn a_state_field_is_a_command() {
        let state = State {
            mode: ModeSpec {
                w: 2560,
                h: 1440,
                mhz: 119_880,
            },
            mute: true,
            stats: StatsVerbosity::Compact,
            mouse: MouseMode::Capture,
            fullscreen: true,
        };
        assert_eq!(
            serde_json::to_string(&state).unwrap(),
            r#"{"mode":{"w":2560,"h":1440,"hz":119.88},"mute":true,"stats":"compact","mouse":"capture","fullscreen":true}"#
        );
        let json = serde_json::to_value(state).unwrap();
        let fields = json.as_object().unwrap();
        assert_eq!(fields.len() + 1, COMMANDS.len(), "every command but quit");
        for (name, value) in fields {
            let line = serde_json::json!({ name: value }).to_string();
            assert!(parse(&line).is_ok(), "{line}");
        }
        let told = crate::orchestrate::parse_session_line(&mute_line(true));
        assert_eq!(told, Some(crate::orchestrate::SessionEvent::Muted(true)));
        let line: serde_json::Value = serde_json::from_str(&mute_line(true)).unwrap();
        assert_eq!(parse(&line["state"].to_string()), Ok(Command::Mute(true)));
    }

    /// Commands arrive in order, a bad line is answered and skipped, and the end of the
    /// input quits.
    #[test]
    fn the_end_of_input_quits() {
        let input = "{\"mute\":true}\n\n{\"nope\":1}\n\"quit\"\n{\"mute\":false}";
        let (tx, refused) = std::sync::mpsc::channel();
        let commands = listen(std::io::Cursor::new(input), move |r| {
            let _ = tx.send(r.reason);
        })
        .unwrap();
        let got: Vec<Command> = commands.iter().map(|r| r.command).collect();
        assert_eq!(
            got,
            [
                Command::Mute(true),
                Command::Quit,
                Command::Mute(false),
                Command::Quit
            ]
        );
        assert_eq!(refused.iter().collect::<Vec<_>>(), [Reason::Unknown]);
    }
}
