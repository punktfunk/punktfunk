//! The desk around an Aqueous virtual output: the launch's workspace, the heads `exclusive`
//! turns off, and the window list and verbs.
//!
//! Output management says which heads are lit, at what mode and where. The output socket
//! turns one off or on, and Aqueous keeps a dark head's mode and place. The shell IPC says which workspace each output shows and where each window is, and
//! takes the window and workspace commands. Its ids last one Aqueous session, so each command
//! looks its target up in a fresh snapshot. Aqueous may answer a command before it ran: a step
//! that matters is read back. It has no power command, so no head is put to sleep here.

use super::ipc::{self, Desk};
use super::{list_monitors, wait_head};
use crate::monitors::DISABLE_BUDGET;
use crate::output_mgmt;
use crate::toplevels::{Toplevel, WindowVerb};
use crate::topology_journal::{self as journal, Head, Undo};
use anyhow::{bail, Context, Result};
use serde_json::json;
use std::thread;
use std::time::{Duration, Instant};

/// How long a command Aqueous answered has to show in the desk.
const SETTLE: Duration = Duration::from_millis(1500);

/// Poll the desk until `done` reads what it waits for. `false` when [`SETTLE`] runs out or the
/// desk cannot be read.
fn settled(done: impl Fn(&Desk) -> bool) -> bool {
    let deadline = Instant::now() + SETTLE;
    loop {
        match ipc::desk() {
            Ok(desk) if done(&desk) => return true,
            Err(_) => return false,
            Ok(_) if Instant::now() >= deadline => return false,
            Ok(_) => thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// One workspace of an output: its 1-based place there, whether the output shows it, and
/// whether a window is on it.
struct Space<'a> {
    number: i64,
    id: &'a str,
    shown: bool,
    occupied: bool,
}

/// The workspaces of the output whose connector is `output`. None when Aqueous lists no such
/// output.
fn spaces<'a>(desk: &'a Desk, output: &str) -> Vec<Space<'a>> {
    let Some(head) = desk.output(output) else {
        return Vec::new();
    };
    let on = |id: &Option<String>, want: &str| id.as_deref() == Some(want);
    desk.workspaces
        .iter()
        .filter(|w| on(&w.output, &head.id))
        .map(|w| Space {
            number: w.number,
            id: &w.id,
            shown: on(&head.active_workspace, &w.id),
            occupied: desk.windows.iter().any(|x| on(&x.workspace, &w.id)),
        })
        .collect()
}

fn shown(spaces: &[Space]) -> Option<i64> {
    spaces.iter().find(|s| s.shown).map(|s| s.number)
}

/// `(claimed, restore)` for a launch on an output, as workspace numbers there.
///
/// `want` is the number an earlier session claimed, honoured while the output has it. Otherwise
/// an empty workspace: the one it shows when that is empty, else the lowest. `None` when every
/// workspace holds a window.
fn pick_launch_workspace(spaces: &[Space], want: Option<i64>) -> Option<(i64, i64)> {
    let restore = shown(spaces)?;
    let number = want
        .filter(|w| spaces.iter().any(|s| s.number == *w))
        .or_else(|| {
            spaces
                .iter()
                .filter(|s| !s.occupied)
                .min_by_key(|s| (!s.shown, s.number))
                .map(|s| s.number)
        })?;
    Some((number, restore))
}

/// Workspace this launch gets on head `name`, as `(claimed, restore)`, switched to and read
/// back. `None` when the workspaces cannot be read or the switch did not take: the launch then
/// opens on what the head already shows.
pub(crate) fn claim_workspace(name: &str, want: Option<i64>) -> Option<(i64, i64)> {
    let desk = ipc::desk().ok()?;
    let (number, restore) = pick_launch_workspace(&spaces(&desk, name), want)?;
    if number != restore {
        let switched = focus_workspace(name, number).and_then(|()| {
            if settled(|d| shown(&spaces(d, name)) == Some(number)) {
                return Ok(());
            }
            bail!("{name} does not show workspace {number}")
        });
        if let Err(e) = switched {
            tracing::warn!(
                workspace = number, output = %name, error = %format!("{e:#}"),
                "aqueous: workspace switch did not take — this launch opens beside whatever the \
                 streamed head is already showing"
            );
            return None;
        }
    }
    Some((number, restore))
}

/// Show workspace `number` on `output`. Aqueous also selects that output for the seat, so the
/// next window opens there.
pub(crate) fn focus_workspace(output: &str, number: i64) -> Result<()> {
    let desk = ipc::desk()?;
    let spaces = spaces(&desk, output);
    let space = spaces
        .iter()
        .find(|s| s.number == number)
        .with_context(|| format!("{output} has no workspace {number}"))?;
    ipc::command("workspace.activate", json!({"id": space.id}))
}

/// Select `name` for the seat by activating the workspace it shows: new windows open on the
/// selected output. A new output gets its workspaces a moment after it is listed.
pub(crate) fn focus_output(name: &str) {
    let shows = |d: &Desk| d.output(name).and_then(|o| o.active_workspace.clone());
    settled(|d| shows(d).is_some());
    let focused = ipc::desk().and_then(|desk| {
        let id = shows(&desk).with_context(|| format!("{name} shows no workspace"))?;
        ipc::command("workspace.activate", json!({"id": id}))
    });
    if let Err(e) = focused {
        tracing::warn!(output = %name, error = %format!("{e:#}"), "aqueous: output not focused");
    }
}

/// Carry every window on `prev` onto `new`. Removing `prev` would hand them to an output of
/// Aqueous's choosing, which may be the operator's screen.
pub(crate) fn adopt_windows(prev: &str, new: &str) {
    let moving = toplevels(Some(prev));
    for w in &moving {
        if let Err(e) = move_to_output(&w.id, new) {
            tracing::warn!(
                window = %w.id, from = %prev, to = %new, error = %format!("{e:#}"),
                "aqueous: window not carried onto the replacement head"
            );
        }
    }
    if !moving.is_empty() {
        tracing::info!(
            from = %prev, to = %new, windows = moving.len(),
            "aqueous: carried the streamed windows onto the replacement head"
        );
    }
}

/// Turn off the heads an `exclusive` session darkens ([`crate::monitors::disable_for_exclusive`]),
/// journaling each by name onto `pending` before the first goes dark: Aqueous keeps a dark
/// head's mode and place. `keep_monitors` stays lit and a managed sibling is never touched. A
/// config reload lights a head `outputs.toml` enables; that is not watched.
pub(crate) fn disable_other_heads(ours: &str, pending: &mut Vec<u64>) {
    let keep = crate::policy::prefs().get().keep_monitors;
    let journaled = |plan: &[String]| {
        let head = |name: &String| Head {
            name: name.clone(),
            mode: None,
            at: None,
            asleep: false,
        };
        pending.push(journal::push(
            crate::Compositor::Aqueous.id(),
            Undo::EnableHeads {
                heads: plan.iter().map(head).collect(),
            },
        ))
    };
    crate::monitors::disable_for_exclusive(
        "aqueous",
        list_monitors(),
        ours,
        &keep,
        disable_head,
        focus_output,
        journaled,
    );
}

fn disable_head(name: &str) -> Result<()> {
    ipc::set_enabled(name, false)?;
    if wait_head(name, DISABLE_BUDGET, |h| !h.enabled) {
        return Ok(());
    }
    bail!("aqueous accepted the disable of {name} but it stayed lit")
}

/// Light `h` again, at the mode and place Aqueous kept for it. `Ok(false)` when it is gone or
/// already lit.
fn restore_head(h: &Head) -> Result<bool> {
    let heads = output_mgmt::heads()?;
    if !heads.iter().any(|now| now.name == h.name && !now.enabled) {
        return Ok(false);
    }
    ipc::set_enabled(&h.name, true)?;
    if wait_head(&h.name, DISABLE_BUDGET, |h| h.enabled) {
        return Ok(true);
    }
    bail!(
        "aqueous accepted the re-enable of {} but it stayed off",
        h.name
    )
}

/// Take back one journaled desk change: re-light heads, or remove an output this Aqueous
/// session named and still lists. Another session's output died with it.
pub(crate) fn undo(undo: &Undo) -> Result<()> {
    match undo {
        Undo::EnableHeads { heads } => {
            let mut dark = Vec::new();
            for h in heads {
                match restore_head(h) {
                    Ok(true) => tracing::info!(
                        output = %h.name, "aqueous: re-lit the output the stream turned off"
                    ),
                    Ok(false) => {}
                    Err(e) => {
                        tracing::warn!(
                            output = %h.name, error = %format!("{e:#}"),
                            "aqueous: output not re-lit"
                        );
                        dark.push(h.name.clone());
                    }
                }
            }
            if dark.is_empty() {
                return Ok(());
            }
            bail!(
                "{} still off — `wlr-randr --output <name> --on` re-lights it",
                dark.join(", ")
            )
        }
        Undo::RemoveOutput { name, instance } => {
            if journal::foreign_output(
                crate::Compositor::Aqueous.id(),
                name,
                instance,
                &ipc::instance(),
            ) {
                return Ok(());
            }
            if !output_mgmt::heads()?.iter().any(|h| &h.name == name) {
                return Ok(());
            }
            ipc::remove_output(name).with_context(|| format!("remove virtual output {name}"))
        }
        Undo::Takeover { .. } => bail!("no undo in aqueous for {undo:?}"),
    }
}

/// Windows on head `output`, or on every head with `None`. A window on no output is dropped:
/// its head is unproven. Aqueous reports no pid.
fn parse_toplevels(desk: &Desk, output: Option<&str>) -> Vec<Toplevel> {
    desk.windows
        .iter()
        .filter_map(|w| {
            let on = desk.connector(w.output.as_deref()?)?;
            let space = desk
                .workspaces
                .iter()
                .find(|s| Some(&s.id) == w.workspace.as_ref());
            output.is_none_or(|want| want == on).then(|| Toplevel {
                id: w.id.clone(),
                title: w.title.clone().unwrap_or_default(),
                app_id: w.app_id.clone().or(w.class.clone()).unwrap_or_default(),
                pid: None,
                focused: w.focused,
                fullscreen: w.fullscreen,
                workspace: space.map(|s| s.number.to_string()).unwrap_or_default(),
                output: on.to_string(),
            })
        })
        .collect()
}

/// Windows on head `output`, or on every head with `None`. Empty on a failed read.
pub(crate) fn toplevels(output: Option<&str>) -> Vec<Toplevel> {
    match ipc::desk() {
        Ok(desk) => parse_toplevels(&desk, output),
        Err(e) => {
            tracing::debug!(output = ?output, error = %format!("{e:#}"), "aqueous: no window list");
            Vec::new()
        }
    }
}

/// Carry window `id` onto the workspace `dest` shows, read back.
pub(crate) fn move_to_output(id: &str, dest: &str) -> Result<()> {
    let desk = ipc::desk()?;
    let output = desk
        .output(dest)
        .with_context(|| format!("aqueous lists no output {dest}"))?;
    ipc::command("window.move", json!({"id": id, "output": output.id}))?;
    if settled(|d| parse_toplevels(d, Some(dest)).iter().any(|w| w.id == id)) {
        return Ok(());
    }
    bail!("aqueous accepted the move of window {id} but it is not on {dest}")
}

/// Run one verb on window `id`. Both are safe to repeat.
pub(crate) fn window_action(verb: WindowVerb, id: &str) -> Result<()> {
    match verb {
        WindowVerb::Focus => ipc::command("window.activate", json!({"id": id})),
        WindowVerb::Fullscreen => {
            ipc::command("window.fullscreen", json!({"id": id, "value": true}))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ipc::{Output, Window, Workspace};

    /// Two outputs with three workspaces each; `windows` are `(id, workspace id)`.
    fn desk(windows: &[(&str, &str)]) -> Desk {
        let output = |id: &str, name: &str, shows: &str| Output {
            id: id.into(),
            name: name.into(),
            active_workspace: Some(shows.into()),
        };
        let space = |id: i64, output: &str, number: i64| Workspace {
            id: id.to_string(),
            output: Some(output.into()),
            number,
        };
        let on = |space: &str| if space < "20" { "1" } else { "2" };
        Desk {
            outputs: vec![output("1", "DP-1", "11"), output("2", "PF-3", "22")],
            workspaces: vec![
                space(11, "1", 1),
                space(12, "1", 2),
                space(21, "2", 1),
                space(22, "2", 2),
                space(23, "2", 3),
            ],
            windows: windows
                .iter()
                .map(|(id, space)| Window {
                    id: id.to_string(),
                    workspace: Some(space.to_string()),
                    output: Some(on(space).into()),
                    class: Some("steam".into()),
                    ..Window::default()
                })
                .collect(),
        }
    }

    /// A launch takes the shown workspace while it is empty, else the lowest empty one of its
    /// own output; an earlier claim is honoured while the output has that number.
    #[test]
    fn a_launch_takes_an_empty_workspace_of_its_output() {
        let pick = |d: &Desk, want| pick_launch_workspace(&spaces(d, "PF-3"), want);
        assert_eq!(pick(&desk(&[]), None), Some((2, 2)));
        assert_eq!(pick(&desk(&[("a", "11")]), None), Some((2, 2)));
        assert_eq!(pick(&desk(&[("a", "22")]), None), Some((1, 2)));
        assert_eq!(pick(&desk(&[("a", "22"), ("b", "21")]), None), Some((3, 2)));
        let full = desk(&[("a", "21"), ("b", "22"), ("c", "23")]);
        assert_eq!(pick(&full, None), None);
        assert_eq!(pick(&full, Some(3)), Some((3, 2)));
        assert_eq!(pick(&desk(&[]), Some(9)), Some((2, 2)), "no workspace 9");
        assert!(spaces(&desk(&[]), "HDMI-A-1").is_empty());
    }

    /// A window is listed under its output's connector and its workspace's number, with the
    /// Xwayland class where it has no `app_id`. One on no output is left out.
    #[test]
    fn a_window_is_listed_on_the_head_it_is_on() {
        let mut d = desk(&[("a", "11"), ("b", "23")]);
        d.windows.push(Window {
            id: "c".into(),
            ..Window::default()
        });
        let ours = parse_toplevels(&d, Some("PF-3"));
        assert_eq!(ours.len(), 1);
        let w = &ours[0];
        assert_eq!((w.id.as_str(), w.output.as_str()), ("b", "PF-3"));
        assert_eq!((w.workspace.as_str(), w.app_id.as_str()), ("3", "steam"));
        assert_eq!(w.pid, None);
        let all: Vec<String> = parse_toplevels(&d, None)
            .into_iter()
            .map(|w| w.id)
            .collect();
        assert_eq!(all, ["a", "b"]);
    }
}
