//! `punktfunk` — the headless client CLI (design/client-architecture-split.md §4).
//!
//! One console-subsystem binary over the same brain the GUI shells use, so a script gets the
//! same behaviour a click does — including wake-then-connect, which the Linux shell's
//! exec-style `--connect` never had. It is a FRONT-END, not the brain: policy lives in
//! `pf_client_core`, and the shells call the same functions in-process rather than shelling
//! out to this. That is the whole point of the split — if the GUI shelled out for connects,
//! trust prompts and wake progress would have to squeeze through an IPC contract.
//!
//! Existing surfaces are a frozen compatibility contract and are NOT replaced by this: the
//! Linux shell keeps its headless flags (Decky invokes them), and `punktfunk-probe` stays the
//! diagnostics tool. This is the door new consumers should use — the Playnite importer shells
//! to `punktfunk library <host> --json`.
//!
//! Exit codes extend the session binary's: 0 ok, 2 connect failed, 3 trust rejected,
//! 4 renderer failed, 5 could not resolve what was asked for, 6 refused because it needs a
//! human (pairing, an unknown host). A machine consumer can branch on those without parsing
//! prose.

#![forbid(unsafe_code)]

#[cfg(any(target_os = "linux", windows))]
mod cli {
    use pf_client_core::deeplink::{self, DeepLink, HostResolution};
    use pf_client_core::display_targets::{self, BoundPreset, Pick, RowKind, Targets};
    use pf_client_core::host_text::shown;
    use pf_client_core::orchestrate::{
        self, ConnectOutcome, ConnectPlan, HostTarget, PlanOutcome, SessionEvent, Woken,
        WAKE_TIMEOUT_SECS,
    };
    use pf_client_core::presets::PresetsFile;
    use pf_client_core::profiles::{self, ListedProfile};
    use pf_client_core::session::Join;
    use pf_client_core::trust::{self, AddOutcome, HostEdit, KnownHost, KnownHosts, Settings};
    use pf_client_core::{host_actions, library, start, wol};
    use punktfunk_core::client::health::{self, CleanRound, FindingId, HealthReport, LegShape};
    use punktfunk_core::client::{ConnectParams, ProbeOutcome};
    use punktfunk_core::config::Mode;
    use std::time::Duration;

    pub const OK: u8 = 0;
    // The session's own codes pass through; 5 and 6 are the CLI's.
    pub use orchestrate::exit::{CONNECT_FAILED, RENDERER_FAILED, TRUST_REJECTED};
    /// Nothing here matches what you named (host, preset, game).
    pub const UNRESOLVED: u8 = 5;
    /// Refused because it needs a person: pairing, or trusting an unknown host.
    pub const NEEDS_INTERACTION: u8 = 6;

    const PROBE_TIMEOUT: Duration = Duration::from_millis(2500);

    /// For a connect that runs probes and never presents: every Hello field at its default.
    const PROBE_MODE: Mode = Mode {
        width: 1280,
        height: 720,
        refresh_hz: 60,
        refresh_mhz: 0,
    };

    /// What `join` gives the way to the host's first answer, and then the connect. The host's
    /// operator has ten minutes of their own.
    const JOIN_TIMEOUT: Duration = Duration::from_secs(15);

    /// The handshake budget `--request-access` runs on: just over the host's
    /// `PENDING_APPROVAL_WAIT`. The connect is PARKED for that long while an operator decides, so
    /// anything shorter would give up while the approval prompt is still on their screen.
    const REQUEST_ACCESS_TIMEOUT_SECS: u64 = 185;

    const USAGE: &str = "\
punktfunk — the Punktfunk client, headless

  punktfunk discover [--json] [--timeout SECS]
  punktfunk pair <host[:port]> [--pin - | --request-access] [--name LABEL] [--json]
  punktfunk join <-|--link-file FILE|punktfunk://invite/…> [--name LABEL] [--json]
  punktfunk hosts list [--probe] [--json]
  punktfunk hosts add <host[:port]> [--name LABEL] [--fp HEX [--pq HEX]]
  punktfunk hosts forget <host-ref>
  punktfunk default-host [<host-ref>] [--clear]
  punktfunk wake <host-ref> [--wait]
  punktfunk library [<host-ref>] [--json]
  punktfunk end-game [<host-ref>] --game ID [--json]
  punktfunk actions [<host-ref>] [--json] [--run ID]
  punktfunk screen [<host-ref>] [--json] [--pick ID]
  punktfunk launch [<host-ref>] [--game ID] [--preset REF] [--as PROFILE]
                                [--request-access] [--exec] [--fullscreen]
  punktfunk profiles <host-ref> [--json] [--pick PROFILE | --clear]
  punktfunk open <punktfunk://…> [--yes]
  punktfunk reachable <host-ref>
  punktfunk speed-test <host-ref>
  punktfunk network-check <host-ref> [--json]
  punktfunk presets list [--json]
  punktfunk device-code [--json]
  punktfunk reset

A <host-ref> is a saved host's id, its name, or an address — the same reference a
punktfunk:// link takes. Where it is optional, leaving it out means the default host.
Exit codes: 0 ok, 2 connect, 3 trust, 4 renderer, 5 not found, 6 needs a person.

\"punktfunk help <command>\" (or any command with --help) explains that command.";

    /// The long help for one verb — `punktfunk help <verb>`, or `--help` after the verb.
    /// Each entry documents its flags and the behaviour a script would need to know
    /// (what goes to stdout vs stderr, and which exit codes mean what).
    fn verb_help(verb: &str) -> Option<&'static str> {
        Some(match verb {
            "discover" => {
                "\
punktfunk discover [--json] [--timeout SECS] — browse the LAN for hosts

Listens for Punktfunk hosts advertising over mDNS and prints what answered:
name TAB addr:port TAB saved|new TAB paired|unpaired. `saved` means this
device already has a record for it, matched by fingerprint first and address
second — the same rule every other surface joins the two lists by.

  --timeout SECS  how long to browse (default 3, capped at 30) — a bounded
                  call, so a panel can wait for it
  --json          {\"hosts\":[{\"name\",\"addr\",\"port\",\"fp\",\"pq\",\"pair\",\"id\",
                  \"mgmt\",\"os\",\"saved\",\"paired\"}]}. pq is the host's ML-DSA-87
                  fingerprint

Nothing answering is an answer, not a failure: an empty list exits 0. A host
mDNS never sees (Tailscale, another subnet) will not appear here — save it by
address with `punktfunk hosts add` and it shows in `hosts list --probe`."
            }
            "pair" => {
                "\
punktfunk pair <host[:port]> [--json] — enrol this device with a host (PIN ceremony)

  --pin -       read the PIN from stdin (one line). Without it the command asks,
                and refuses (exit 6) when there is no terminal to ask on
  --request-access
                no PIN: wait (up to ~185 s) for somebody to approve this device
                in the host's console or web UI. Needs the host's fingerprint:
                --fp, or the one saved for it. Prints this device's code once
                the host holds the request. Never streams
  --fp HEX      with --request-access: the host's ML-DSA-87 fingerprint, which
                it must show. The host's web console and `punktfunk-host ctl
                status` print it. Without it the one saved for this address is
                used — the newest when the address names two hosts, as a
                dual-boot box does. With neither the command refuses (exit 5):
                pair with the PIN
  --pq HEX      the ML-DSA-87 fingerprint, when --fp is the P-256 one that names
                the host (`discover --json` prints both as pq and fp, as the
                network announces them). A saved host is held to its own
  --name LABEL  the label the host files this device under
                (default: this machine's name)
  --json        stdout is one object: {\"ok\":true,\"addr\",\"port\",\"fp\"}, or
                {\"ok\":false,\"kind\",\"reject\"}. kind is rejected, crypto (a
                wrong PIN), timeout, unreachable or failed; reject is the host's
                refusal token (`not-armed`, `denied`, …) or null. The stderr
                lines and the exit code do not change

Pairing verifies the host end-to-end and pins its fingerprint in the saved-hosts
store, so every later connect — here, in the desktop client or the console — is
silent. The port defaults to 9777. Prints `paired <addr>:<port> fp=<hex>` on
success; exit 3 if the host refuses or the PIN is wrong."
            }
            "join" => {
                "\
punktfunk join <-|--link-file FILE|punktfunk://invite/…> [--json] — join a
friend's host by the invite link they sent

  -                 read the link from stdin (one line)
  --link-file FILE  read the link from FILE. Either keeps the invite's secret
                    out of the process list, where the link as an argument is
  --name LABEL      the label the host files this device under
                    (default: this machine's name)
  --json            stdout is one object per line. While the host's operator
                    decides: {\"waiting\":true,\"code\"}. Last, one of
                    {\"ok\":true,\"host\",\"fp\"} and
                    {\"ok\":false,\"kind\",\"reject\"}. kind is as `pair` has it,
                    `incomplete-invite` or another link error, or how the join
                    ended: `invite-server-unreachable`, `invite-gone` (the host
                    may be off), `invite-ended`, `invite-too-many-waiting`,
                    `invite-app-outdated`, `invite-server-outdated`,
                    `invite-no-path`

Prints this device's code while the person who sent the link decides, which
may take ten minutes: they approve it when the two codes match. The host is
then saved with its invite and `punktfunk launch` streams from it; this verb
never streams. Prints `joined <name> fp=<hex>` on success, with the host's
ML-DSA-87 fingerprint. Exit 2 when the invite leads to no host, 3 when the host
turns this device away, 5 for a link that is no invite."
            }
            "hosts" => {
                "\
punktfunk hosts — the saved-hosts store (shared with the desktop client)

  punktfunk hosts list [--probe] [--json]
      Every saved host, name TAB addr:port TAB paired/trusted TAB state.
      --probe asks each host directly (no mDNS, so routed/VPN hosts answer
      too); --json emits one object with per-host detail, presets included,
      and \"local\": true for this device's own host.

  punktfunk hosts add <host[:port]> [--name LABEL] [--fp HEX [--pq HEX]]
      Save a host by address — the door for a box mDNS never sees (Tailscale,
      another subnet). Without --fp it is a placeholder to pair later; with a
      64-hex fingerprint it is pinned immediately (still unpaired). A connect
      holds the host to its ML-DSA-87 fingerprint: give it as --fp, or as --pq
      beside the P-256 one. A host pinned to its P-256 one alone pairs by PIN.

      Idempotent, and keyed on the FINGERPRINT once there is one: re-running it
      for a host already saved is a no-op, and giving a known fingerprint a new
      address MOVES that host's record there rather than filing a second one
      (which is how a host that changed DHCP lease stays reachable by its id).
      A different fingerprint for an address already saved is kept as a second
      host there (the other OS of a dual-boot box); `hosts forget` removes one.

  punktfunk hosts forget <host-ref>
      Remove a saved host with its pinned fingerprint and cached game list,
      and stop opening on it by default. A later connect must pair or trust
      it again."
            }
            "default-host" => {
                "\
punktfunk default-host [<host-ref>] [--clear] — the host a bare launch opens on

Prints `name TAB addr:port TAB explicit|derived`, or `none`. With a <host-ref> it
points the setting at that host and prints the record it wrote; with --clear it
unsets it.

The pointer is only half the answer: with exactly one paired host saved, that host
is the default with nothing written here, which is what `derived` means. Naming one
explicitly matters once a second host is paired — a derived default is dropped then,
an explicit one survives. An unpaired host is refused (exit 6): a launch cannot pair,
so the setting would never resolve.

Every client reads this: `punktfunk launch` and `library` with no <host-ref>, and the
console, desktop and mobile shells at startup, subject to their Start in setting."
            }
            "wake" => {
                "\
punktfunk wake <host-ref> [--wait] — Wake-on-LAN

Sends a magic packet to a saved host's MAC (learned from its advert while it
was awake; exit 5 if none is known yet). With --wait, keeps sending every 6 s
and polls presence every second for up to 90 s, exiting 0 the moment the host
answers — the same cadence every graphical shell uses."
            }
            "library" => {
                "\
punktfunk library [<host-ref>] [--json] — the host's game library

TSV on stdout by default (id TAB store TAB title), one game per line; --json
emits {\"games\":[…]} for tools — the Playnite importer shells to exactly
this. Needs a paired host (exit 6 otherwise).

With no <host-ref> it asks the default host (`punktfunk default-host`), and
exits 5 when there is none."
            }
            "end-game" => {
                "\
punktfunk end-game [<host-ref>] --game ID [--json] — end a title this device launched

Asks the host to close the game, live stream included. The host ends only a
title this device launched; one another device started stays up. Prints the
outcome on stdout; --json prints {\"outcome\",\"reason\"} instead, the outcome one
of ended, not_running, unsupported, expired, failed, for a plugin to word.

Exit 0 when it ended, 5 when the host had nothing of it running, 3 when this
device's access expired, 2 when the host couldn't be asked or is too old,
6 when the host isn't paired."
            }
            "actions" => {
                "\
punktfunk actions [<host-ref>] [--json] [--run ID] — the host's own actions

Lists what the host lets this device run — sleep, restart, shut down, … — as
id TAB label TAB available (or the host's reason it can't now). --json emits
{\"actions\":[{\"id\",\"label\",\"danger\",\"available\",\"unavailable_reason\"}]}.
Only actions this device's access grants are listed; an unreachable host lists
none. Needs a paired host (exit 6 otherwise).

  --run ID   run one, by id (`power.sleep`, `power.reboot`, …). The host ends
             every stream and acts about a second later. Prints the outcome on
             stdout; exit 0 when the host accepted it, 2 when it didn't. With
             --json: {\"outcome\",\"reason\"}, the outcome sent or failed."
            }
            "screen" => {
                "\
punktfunk screen [<host-ref>] [--json] [--pick ID] — this device's host screen

Lists the host card's Screen section as id TAB label TAB detail TAB why it is
greyed or what it does, with `*` on what a connect gets now: the roles `only`,
`main` and `second`, then the host's monitors by connector. When the host, or
the preset bound to it, decides the screen, only that row is listed and the
reason follows on a line of its own. --json emits {\"rows\":[{\"kind\",\"id\",
\"label\",\"detail\",\"header\",\"checked\",\"pickable\",\"in_use_by\",\"off\"}],
\"note\",\"preset\",\"may_choose\"}; note is null, locked, host_decides or preset.
An unreachable host lists none. Needs a paired host (exit 6 otherwise).

  --pick ID  use that row from the next session on, then list the rows again.
             Exit 5 when there is no such row; 2 when it is already picked,
             can't be picked now, or the host refused it or didn't answer, with
             the reason on stdout. Picking needs Choose its screen in this
             device's access."
            }
            "launch" => {
                "\
punktfunk launch [<host-ref>] [--game ID] [--preset REF] [--as PROFILE]
                              [--take-over] [--request-access] [--exec] [--fullscreen]

Start a stream — waking the host first if it is asleep and its MAC is known.
The stream runs in the punktfunk-session renderer; this command supervises it
and relays its lifecycle to stderr. With no <host-ref> it streams the default
host (`punktfunk default-host`), and exits 5 when there is none.

  --game ID      ask the host to launch this library title into the stream
  --preset REF   use a preset (id or name) for this connect only;
                 without it the host's own binding applies
  --as PROFILE   play as this profile (id or name) for this connect only;
                 without it the profile saved for this host applies
                 (`punktfunk profiles`), else the host's default. On a Linux
                 terminal, asks for a locked profile's account password or PIN
                 with echo off (cancel exits 0)
  --take-over    move the profile to this device while another one plays
                 as it; the host refuses it where that isn't allowed
  --fullscreen   start the stream window fullscreen
  --exec         become the session process instead of supervising it — the
                 gamescope-wrapper mode, where the launched process must BE
                 the streaming one for focus and lifecycle to work
  --request-access
                 ask the host's operator to let this device in instead of
                 typing a PIN. The host PARKS the connect until somebody
                 approves it in its console or web UI (up to ~185 s), then
                 admits it and the stream starts by itself; the host is
                 recorded as paired once that happens, so later streams are
                 silent. Needs the host's ML-DSA-87 fingerprint pinned already
                 (`punktfunk hosts add <addr> --fp <hex>`), and
                 cannot be combined with --exec — under --exec there is no
                 process left to record the approval.

Exit 0 when the stream ends cleanly, 2 connect failed, 3 the host no longer
trusts this device (re-pair), 4 the renderer could not start.

On this device's own host nothing streams: the host starts --game on its own
screen, and exits 5 without one. --exec then waits until the title has ended.
Exit 0 once it is started (or, under --exec, ended), 2 when the host refused it
or the title stopped, with the reason on stderr."
            }
            "profiles" => {
                "\
punktfunk profiles <host-ref> [--json] [--pick PROFILE | --clear]

Who plays on the host: id TAB name TAB a note (`Steam sign-in once`, `In use
by Ben's Apple TV`), with `*` on the profile this device plays as there.
--json emits {\"profiles\":[…],\"picked\":id|null}. A profile somebody else uses
may carry `last_used`, the card's line, and `take_over`, the question to ask
before `launch --take-over`.

  --pick PROFILE  play as this profile (id or name) from now on; prints it
  --clear         forget the pick; the host's default applies again

Exit 5 when the host has no such profile, or no profiles at all; 6 when it
isn't paired. Without a <host-ref> and without --pick, `punktfunk profiles`
lists settings presets, as it did before presets were renamed."
            }
            "open" => {
                "\
punktfunk open <punktfunk://…> — follow a punktfunk:// link, headless

Same parser and same refusal rules as clicking the link in a shell: a
contradicted fingerprint refuses and says so, an ambiguous name refuses
rather than guessing, and an unknown host is never trusted from a URL —
that is a decision for a person, at a surface that can show the fingerprint
(exit 6 points at `punktfunk pair`). --exec as in launch.

A link that names its host by the stable record id opens straight away. One
that names it by label or address is a guess anything could make, so it asks
first; --yes answers for a script, and without a terminal it refuses (exit 6)
rather than opening unasked."
            }
            "reachable" => {
                "\
punktfunk reachable <host-ref> — one bounded reachability probe

Asks the host directly (no mDNS), so routed/VPN hosts answer too. The
reference may be an unsaved address — this verb answers \"can I reach it\",
not \"do I know it\". Exit 0 reachable, 2 not; one line either way."
            }
            "network-check" => {
                "\
punktfunk network-check <host-ref> [--json] — what the path to a host does

Opens a diagnostic session that streams nothing, runs the speed test, two
bursty legs at the clean round's rate and a slow round, reads both ends'
network facts, and names what it found: a faster host port, a receiver that
drops line-rate bursts, a small receive buffer, a link fault, a queue, Wi-Fi.
Exit 0 when the check ran, whatever it found."
            }
            "speed-test" => {
                "\
punktfunk speed-test <host-ref> [--json] — measure the real data plane

Runs the host's bandwidth probe over an actual session connect and prints the
measured throughput, loss, and the bitrate it recommends. Deliberately does
NOT apply the result: which layer a bitrate belongs in (a bound preset, the
global default) is a decision the GUI makes with the user, and a CLI silently
rewriting settings would be exactly the surprise that rule exists to prevent."
            }
            "presets" => {
                "\
punktfunk presets list [--json] — the stream presets on this device

One line per preset: id TAB name TAB how many settings it overrides.
Presets are created and edited in the desktop client; a connect uses one via
`punktfunk launch --preset` or a punktfunk:// link that names it.
`punktfunk profiles` with no host is the old spelling; its --json keeps the
`profiles` key."
            }
            "device-code" => {
                "\
punktfunk device-code [--json] — the code that names this device to a host

Prints sixteen hex digits in four groups, the start of this device's
fingerprint. While `pair --request-access` waits, the host's console shows
the same code beside the request: approve only when the two match.

  --json   stdout is one object: {\"code\":\"4F2A 91C3 07BE D512\"}

A first run makes this device's identity, as a request would."
            }
            "reset" => {
                "\
punktfunk reset — forget every saved host and reset stream settings

Asks for confirmation, and refuses (exit 6) when there is no terminal to ask
on. This device's identity keypair is deliberately kept, so hosts that knew
this machine still recognise it after re-pairing; delete the identity files
from the config directory for a true factory reset."
            }
            _ => return None,
        })
    }

    /// The value after `--flag`, if any.
    fn value(args: &[String], flag: &str) -> Option<String> {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
            .filter(|v| !v.starts_with("--"))
            .cloned()
    }

    fn has(args: &[String], flag: &str) -> bool {
        args.iter().any(|a| a == flag)
    }

    /// `flag` is given but [`value`] finds nothing after it: the argv ends or a flag follows.
    fn lacks_value(args: &[String], flag: &str) -> bool {
        has(args, flag) && value(args, flag).is_none()
    }

    /// The first argument that isn't a flag or a flag's value — the verb's subject.
    fn positional(args: &[String], skip: usize) -> Option<String> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < args.len() {
            if args[i].starts_with("--") {
                // Skip the flag and, when it takes one, its value.
                if args
                    .get(i + 1)
                    .is_some_and(|v| !v.starts_with("--") && flag_takes_value(&args[i]))
                {
                    i += 1;
                }
            } else {
                out.push(args[i].clone());
            }
            i += 1;
        }
        out.get(skip).cloned()
    }

    fn flag_takes_value(flag: &str) -> bool {
        matches!(
            flag,
            "--pin"
                | "--link-file"
                | "--name"
                | "--fp"
                | "--pq"
                | "--game"
                | "--preset"
                | "--profile"
                | "--port"
                | "--timeout"
                | "--as"
                | "--pick"
                | "--run"
        )
    }

    /// Resolve a host reference the way every other surface does: stable id, then a unique
    /// name, then `addr[:port]` (design/client-deep-links.md §2). Sharing `resolve_host` is
    /// what keeps `punktfunk launch desk` and `punktfunk://connect/desk` from disagreeing.
    ///
    /// [`HostResolution::Confirm`] — a guessable reference — is accepted WITHOUT a prompt here,
    /// and only here: this reference is an argument the user typed in their own terminal, so
    /// there is nobody else to confirm it with. The guessable-reference rule exists for URLs
    /// handed to us by someone else; that path is `open`, which does ask.
    fn resolve_in(known: &KnownHosts, reference: &str) -> Result<usize, u8> {
        let link = DeepLink {
            host_ref: reference.to_string(),
            ..Default::default()
        };
        match deeplink::resolve_host(&link, known) {
            HostResolution::Known(i) | HostResolution::Confirm(i) => Ok(i),
            HostResolution::Ambiguous => {
                eprintln!(
                    "more than one saved host is called \"{reference}\" — use its address or id"
                );
                Err(UNRESOLVED)
            }
            HostResolution::Unknown { addr, port, .. } => {
                eprintln!(
                    "{addr}:{port} isn't a saved host — pair it first (punktfunk pair {addr}:{port})"
                );
                Err(NEEDS_INTERACTION)
            }
            HostResolution::Unresolvable => {
                eprintln!("no saved host matches \"{reference}\"");
                Err(UNRESOLVED)
            }
        }
    }

    /// [`resolve_in`] the store as it loads now, handed back with the index.
    fn resolve(reference: &str) -> Result<(KnownHosts, usize), u8> {
        let known = KnownHosts::load();
        let i = resolve_in(&known, reference)?;
        Ok((known, i))
    }

    /// The host a verb acts on: the `<host-ref>` it was given, else the default host.
    /// Omitting the reference is how a script on a one-host box stops naming which box.
    fn resolve_or_default(args: &[String], usage: &str) -> Result<(KnownHosts, usize), u8> {
        if let Some(reference) = positional(args, 0) {
            return resolve(&reference);
        }
        let known = KnownHosts::load();
        match start::default_host(&Settings::load(), &known) {
            Some(i) => Ok((known, i)),
            None => {
                eprintln!("usage: {usage}");
                eprintln!("no default host is set — see `punktfunk default-host`");
                Err(UNRESOLVED)
            }
        }
    }

    /// Read, set, or clear `Settings::default_host` — the pointer every client's bare
    /// launch resolves through. A headless box (a Deck over ssh) has no other door to it.
    fn default_host_cmd(args: &[String]) -> u8 {
        if has(args, "--clear") {
            Settings::update(|s| {
                s.default_host = None;
                true
            });
            println!("cleared");
            return OK;
        }
        if let Some(reference) = positional(args, 0) {
            let (known, i) = match resolve(&reference) {
                Ok(v) => v,
                Err(code) => return code,
            };
            let host = &known.hosts[i];
            // The resolver ignores an unpaired record, so writing one here would set a
            // pointer that never resolves — refuse rather than lie about it.
            if !host.paired || host.fp_hex.is_empty() {
                eprintln!("{} isn't paired — pair it first", shown(&host.name));
                return NEEDS_INTERACTION;
            }
            let Some(id) = host.id.clone() else {
                eprintln!("{} has no record id — re-save it", shown(&host.name));
                return UNRESOLVED;
            };
            Settings::update(|s| {
                s.default_host = Some(id);
                true
            });
            println!("{}\t{}:{}", shown(&host.name), shown(&host.addr), host.port);
            return OK;
        }
        let known = KnownHosts::load();
        match start::default_host_with_source(&Settings::load(), &known) {
            (Some(i), source) => {
                let h = &known.hosts[i];
                let (name, addr) = (shown(&h.name), shown(&h.addr));
                println!("{name}\t{addr}:{}\t{}", h.port, source.as_str());
                OK
            }
            (None, _) => {
                println!("none");
                OK
            }
        }
    }

    pub fn run(args: Vec<String>) -> u8 {
        let Some(verb) = args.first().cloned() else {
            println!("{USAGE}");
            return OK;
        };
        let rest: Vec<String> = args[1..].to_vec();
        // `--help`/`-h` after any verb prints that verb's help — before dispatch, so a verb
        // never mistakes the flag for its subject (`punktfunk pair -h` must not dial "-h").
        if rest.iter().any(|a| a == "--help" || a == "-h") {
            println!("{}", verb_help(&verb).unwrap_or(USAGE));
            return OK;
        }
        match verb.as_str() {
            "discover" => discover(&rest),
            "pair" => pair(&rest),
            "join" => join(&rest),
            "hosts" => hosts(&rest),
            "default-host" => default_host_cmd(&rest),
            "wake" => wake(&rest),
            "library" => library_cmd(&rest),
            "end-game" => end_game_cmd(&rest),
            "actions" => actions_cmd(&rest),
            "screen" => screen_cmd(&rest),
            "launch" => launch(&rest),
            "open" => open(&rest),
            "reachable" => reachable(&rest),
            "speed-test" => speed_test(&rest),
            "network-check" => network_check(&rest),
            "presets" => presets(&rest, false),
            // `profiles` also lists presets, its pre-rename job: a bare call and `list` do.
            "profiles" => match positional(&rest, 0).as_deref() {
                None | Some("list") if !has(&rest, "--pick") => presets(&rest, true),
                _ => profiles_cmd(&rest),
            },
            "device-code" => device_code(&rest),
            "reset" => reset(),
            "-h" | "--help" | "help" => match positional(&rest, 0) {
                None => {
                    println!("{USAGE}");
                    OK
                }
                Some(topic) => match verb_help(&topic) {
                    Some(h) => {
                        println!("{h}");
                        OK
                    }
                    None => {
                        eprintln!("no command called \"{topic}\"\n\n{USAGE}");
                        UNRESOLVED
                    }
                },
            },
            "--version" | "version" => {
                println!("punktfunk {}", env!("CARGO_PKG_VERSION"));
                OK
            }
            other => {
                eprintln!("unknown command \"{other}\"\n\n{USAGE}");
                if has(&rest, "--json") {
                    println!("{}", unknown_command_json());
                }
                UNRESOLVED
            }
        }
    }

    /// How long `discover` browses when nobody says, and the ceiling on what they can ask for.
    /// The cap is not politeness: this verb is called from a Quick Access panel, and a typo'd
    /// `--timeout 3000` would hang that panel with no way to cancel it.
    const DISCOVER_DEFAULT_SECS: f64 = 3.0;
    const DISCOVER_MAX_SECS: f64 = 30.0;

    /// `discover [--json] [--timeout SECS]` — browse the LAN over mDNS and print what answered,
    /// annotated against the saved-hosts store.
    ///
    /// The annotation is the point: a caller wants "can I stream this", which is a question
    /// about BOTH lists, and joining them itself is how two surfaces end up disagreeing about
    /// the same host. So the match rule lives here, once, and is the same one every other
    /// surface uses — fingerprint first (survives a DHCP move), address second.
    fn discover(args: &[String]) -> u8 {
        let secs = value(args, "--timeout")
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|s| *s > 0.0)
            .unwrap_or(DISCOVER_DEFAULT_SECS)
            .min(DISCOVER_MAX_SECS);
        let found = pf_client_core::discovery::discover_for(Duration::from_secs_f64(secs));
        // `read`, not `load`: this verb has no business MINTING ids. `load` would mint them for
        // a pre-mint store and save them, racing the `hosts list` a caller is very likely running
        // at the same moment (the Decky panel issues both together) — after which the ids one of
        // them already handed out no longer resolve.
        let known = KnownHosts::read();
        let rows: Vec<(
            &pf_client_core::discovery::DiscoveredHost,
            Option<&KnownHost>,
        )> = found.iter().map(|d| (d, match_saved(&known, d))).collect();
        // The one write this verb makes: an advert is the only place a host's wake MAC is
        // published, and this is the only verb that sees one. Without it Wake-on-LAN cannot fire
        // on a Deck in Gaming Mode. `learn_from_advert` mints no id and writes only when the
        // advert taught the record something new, so a steady-state panel refresh touches no disk.
        for (d, saved) in &rows {
            if let Some(k) = saved {
                trust::learn_from_advert(&k.fp_hex, &k.addr, k.port, d);
            }
        }
        if has(args, "--json") {
            let hosts: Vec<serde_json::Value> = rows
                .iter()
                .map(|(d, saved)| {
                    serde_json::json!({
                        "name": d.name,
                        "addr": d.addr,
                        "port": d.port,
                        "fp": d.fp_hex,
                        // The host's ML-DSA-87 fingerprint; "" from an older host.
                        "pq": d.pq_hex,
                        "pair": d.pair,
                        "id": d.advertised_id(),
                        // 0 = not advertised, which is what a consumer's own "no mgmt port"
                        // already means — an older host simply omits the TXT.
                        "mgmt": d.mgmt_port.unwrap_or(0),
                        "os": d.os,
                        "saved": saved.is_some(),
                        // The record's stable id, so a consumer pairs the advert with the row
                        // it already listed instead of re-deriving the match. `null` when the
                        // record predates ids: this verb reads the store and never mints.
                        "saved_id": saved.and_then(|h| h.id.as_deref()),
                        "paired": saved.is_some_and(|h| h.paired),
                    })
                })
                .collect();
            println!("{}", serde_json::json!({ "hosts": hosts }));
        } else {
            for (d, saved) in &rows {
                println!(
                    "{}\t{}:{}\t{}\t{}",
                    shown(&d.name),
                    shown(&d.addr),
                    d.port,
                    if saved.is_some() { "saved" } else { "new" },
                    if saved.is_some_and(|h| h.paired) {
                        "paired"
                    } else {
                        "unpaired"
                    },
                );
            }
        }
        // An empty LAN is an answer, not a failure — a caller branching on the exit code is
        // asking "did the browse run", and it did.
        OK
    }

    /// The saved record an advert belongs to, if any: an exact fingerprint first, then
    /// [`same_host`](pf_client_core::discovery::same_host).
    ///
    /// Two known fingerprints settle it on their own, so a host that moved lease still matches
    /// its record and a different box at the old address (the other OS of a dual-boot machine,
    /// or whoever inherited the lease) does not inherit its pairing. The plugin's `mergeHosts`
    /// and the shells' hosts pages use the same rule.
    fn match_saved<'a>(
        known: &'a KnownHosts,
        advert: &pf_client_core::discovery::DiscoveredHost,
    ) -> Option<&'a KnownHost> {
        known
            .hosts
            .iter()
            .find(|h| !h.fp_hex.is_empty() && h.fp_hex.eq_ignore_ascii_case(&advert.fp_hex))
            .or_else(|| {
                known
                    .hosts
                    .iter()
                    .find(|h| pf_client_core::discovery::same_host(h, advert))
            })
    }

    /// Run the SPAKE2 ceremony, prompting on a terminal or reading `--pin -` from stdin.
    /// Literal PIN arguments are refused because process command lines are public metadata.
    /// `--request-access` pairs with no PIN once the host's operator approves.
    fn pair(args: &[String]) -> u8 {
        let Some(target) = positional(args, 0) else {
            eprintln!("usage: punktfunk pair <host[:port]> [--pin - | --request-access]");
            return UNRESOLVED;
        };
        let (addr, port) = split_host_port(&target);
        if has(args, "--request-access") {
            return request_access(args, &addr, port);
        }
        let pin = match value(args, "--pin").as_deref() {
            Some("-") => read_pin(None),
            Some(_) => {
                eprintln!("a PIN may not be passed in argv; use --pin - or an interactive prompt");
                return NEEDS_INTERACTION;
            }
            None if is_tty() => read_pin(Some(&addr)),
            None => {
                eprintln!("no --pin - and no terminal to ask on");
                return NEEDS_INTERACTION;
            }
        };
        let Some(pin) = pin else {
            eprintln!("no PIN on stdin");
            return NEEDS_INTERACTION;
        };
        let identity = match trust::load_or_create_identity() {
            Ok(i) => i,
            Err(e) => {
                eprintln!("client identity: {e:#}");
                return CONNECT_FAILED;
            }
        };
        let name = value(args, "--name").unwrap_or_else(trust::device_name);
        let host = HostTarget::typed(addr.clone(), addr.clone(), port);
        let paired = trust::pair_and_save(&[host], &identity, &pin, &name);
        report_paired(
            &addr,
            port,
            paired.map_err(|e| PairFailure::new(&e, trust::pair_error_message(&e))),
            has(args, "--json"),
        )
    }

    /// The pin `pair --request-access` holds the host to: `--fp` when given, else the one
    /// saved at this address, by [`KnownHosts::find_by_addr`] — the newest when the address
    /// names two hosts, as a dual-boot box does. `None`: nothing to hold the host to, so no request.
    fn access_pin(known: &KnownHosts, fp: Option<&str>, addr: &str, port: u16) -> Option<[u8; 32]> {
        match fp {
            Some(fp) => trust::parse_hex32(fp),
            None => known
                .find_by_addr(addr, port)
                .and_then(|h| trust::parse_hex32(&h.fp_hex)),
        }
    }

    /// `--pq`: the host's ML-DSA-87 fingerprint, `None` without the flag. `Err` is the exit
    /// code for a value that is no fingerprint, its reason already printed.
    fn pq_arg(args: &[String]) -> Result<Option<[u8; 32]>, u8> {
        let pq = value(args, "--pq");
        let parsed = pq.as_deref().and_then(trust::parse_hex32);
        if lacks_value(args, "--pq") || pq.is_some() != parsed.is_some() {
            eprintln!("--pq takes the host's 64-hex-digit ML-DSA-87 fingerprint");
            return Err(UNRESOLVED);
        }
        Ok(parsed)
    }

    /// `pair --request-access`: wait for the host's operator, pinned by [`access_pin`]. With no
    /// usable `--fp` and no saved fingerprint it refuses: it never trusts the first certificate.
    fn request_access(args: &[String], addr: &str, port: u16) -> u8 {
        let fp = value(args, "--fp");
        if lacks_value(args, "--fp")
            || fp
                .as_deref()
                .is_some_and(|fp| trust::parse_hex32(fp).is_none())
        {
            eprintln!("--fp takes the host's 64-hex-digit fingerprint");
            return UNRESOLVED;
        }
        let known = KnownHosts::load();
        let Some(pin) = access_pin(&known, fp.as_deref(), addr, port) else {
            eprintln!(
                "no fingerprint for {addr}: pass --fp from the host's web console, \
                 or pair with its PIN — punktfunk pair {addr}"
            );
            return UNRESOLVED;
        };
        let pq = match pq_arg(args) {
            Ok(pq) => pq,
            Err(code) => return code,
        };
        let identity = match trust::load_or_create_identity() {
            Ok(i) => i,
            Err(e) => {
                eprintln!("client identity: {e:#}");
                return CONNECT_FAILED;
            }
        };
        let name = value(args, "--name").unwrap_or_else(trust::device_name);
        eprintln!("asking {addr} for access…");
        let fp = trust::hex(&pin);
        let mut host = HostTarget::typed(addr.into(), addr.into(), port).dialing(&fp);
        host.pq = pq;
        // Only a typed fingerprint can be the host's P-256 one, which a request can't hold it to.
        let typed = pq.is_none() && known.find_by_fp(&fp).is_none();
        // The host's console shows the same code beside this request.
        let held = |code| eprintln!("waiting for approval — device code: {code}");
        let paired = trust::request_access_and_save(&host, &identity, &name, None, held);
        report_paired(
            addr,
            port,
            paired.map_err(|e| PairFailure::new(&e, access_refusal(&e, typed, addr))),
            has(args, "--json"),
        )
    }

    /// What a refused access request says. A host that shows another certificate than the one
    /// `--fp` names, `typed` for a host with no record, is no host to pair with again: the
    /// person passed its P-256 fingerprint, or another host's.
    fn access_refusal(e: &punktfunk_core::PunktfunkError, typed: bool, addr: &str) -> String {
        use punktfunk_core::{reject::RejectReason, PunktfunkError as E};
        match e {
            E::Rejected(RejectReason::PairAgain, _) if typed => format!(
                "--fp is not the ML-DSA-87 fingerprint of {addr}. Its web console shows that one \
                 under Host, Details. Or pair with the host's PIN: punktfunk pair {addr}"
            ),
            e => trust::access_error_message(e),
        }
    }

    /// Why a pairing did not happen: the sentence for a person, what kind of failure it was, and
    /// the host's refusal token when the host turned the device away.
    struct PairFailure {
        msg: String,
        kind: &'static str,
        reject: Option<&'static str>,
    }

    impl PairFailure {
        fn new(err: &punktfunk_core::PunktfunkError, msg: String) -> Self {
            use punktfunk_core::PunktfunkError as E;
            let (kind, reject) = match err {
                E::Rejected(reason, _) => ("rejected", Some(reason.as_str())),
                E::Invite(why) => (why.as_str(), None),
                E::Crypto => ("crypto", None),
                E::Timeout => ("timeout", None),
                E::Io(_) => ("unreachable", None),
                _ => ("failed", None),
            };
            Self { msg, kind, reject }
        }

        fn json(&self) -> String {
            serde_json::json!({"ok": false, "kind": self.kind, "reject": self.reject}).to_string()
        }
    }

    /// The `--json` answer of `pair`, printed in place of the `paired` line. The stderr lines
    /// and the exit code are the same with or without it.
    fn pair_json(addr: &str, port: u16, paired: &Result<trust::Paired, PairFailure>) -> String {
        match paired {
            Ok(p) => serde_json::json!({"ok": true, "addr": addr, "port": port, "fp": p.fp_hex})
                .to_string(),
            Err(f) => f.json(),
        }
    }

    /// The invite link `join` was given: on stdin for `-`, in `--link-file`, or as the argument.
    /// `Err` is the exit code, its reason already printed.
    fn link_arg(args: &[String]) -> Result<String, u8> {
        let read = match (value(args, "--link-file"), positional(args, 0)) {
            (Some(path), _) => std::fs::read_to_string(path),
            (None, Some(dash)) if dash == "-" => {
                let mut line = String::new();
                std::io::stdin().read_line(&mut line).map(|_| line)
            }
            (None, Some(link)) => Ok(link),
            (None, None) => {
                eprintln!("usage: punktfunk join <-|--link-file FILE|punktfunk://invite/…>");
                return Err(UNRESOLVED);
            }
        };
        read.map(|link| link.trim().to_string()).map_err(|e| {
            eprintln!("read the invite link: {e}");
            UNRESOLVED
        })
    }

    /// The host an invite link names, or why it names none: the sentence and its `kind`.
    fn invited(link: &str, known: &KnownHosts) -> Result<HostTarget, (String, &'static str)> {
        use orchestrate::LinkStep;
        let link = deeplink::parse(link).map_err(|e| (e.message(), e.code()))?;
        match orchestrate::link_step(&link, known, &PresetsFile::default(), &Settings::default()) {
            Ok(LinkStep::Join(req)) => Ok(req.host),
            _ => Err(("that is no invite link".into(), "not-an-invite")),
        }
    }

    /// `join`: the whole of an invite but the stream. The connect runs probes only, so the host
    /// opens no screen for it; it saves the host for `launch` to stream from.
    fn join(args: &[String]) -> u8 {
        let json = has(args, "--json");
        let link = match link_arg(args) {
            Ok(link) => link,
            Err(code) => return code,
        };
        let refuse = |failure: PairFailure, code: u8| {
            if json {
                println!("{}", failure.json());
            }
            eprintln!("{}", shown(&failure.msg));
            code
        };
        let host = match invited(&link, &KnownHosts::load()) {
            Ok(host) => host,
            Err((msg, kind)) => {
                let reject = None;
                return refuse(PairFailure { msg, kind, reject }, UNRESOLVED);
            }
        };
        let Some(join) = Join::saved(host.clone()) else {
            return UNRESOLVED;
        };
        let waiting = move |code| match json {
            true => println!("{}", serde_json::json!({ "waiting": true, "code": code })),
            false => {
                eprintln!("waiting for the person who invited you to approve this device…");
                eprintln!("device code: {code}");
            }
        };
        let params = ConnectParams {
            name: Some(value(args, "--name").unwrap_or_else(trust::device_name)),
            probe_only: true,
            on_pending: Some(std::sync::Arc::new(waiting)),
            ..ConnectParams::new("", 0, PROBE_MODE, JOIN_TIMEOUT)
        };
        match join.connect(params) {
            Ok(client) => {
                // The host's own name, saved with it. It may have none.
                let told = client.joined.as_ref().map(|j| j.host_name.as_str());
                let name = told.filter(|n| !n.is_empty()).unwrap_or(&host.name);
                // The host's ML-DSA-87 fingerprint, the one a join proves.
                let fp = trust::hex(&client.host_fingerprint);
                match json {
                    true => println!(
                        "{}",
                        serde_json::json!({"ok": true, "host": name, "fp": fp})
                    ),
                    false => println!("joined {} fp={fp}", shown(name)),
                }
                OK
            }
            Err(e) => {
                use punktfunk_core::PunktfunkError as E;
                let code = match e {
                    E::Rejected(..) | E::Crypto => TRUST_REJECTED,
                    _ => CONNECT_FAILED,
                };
                let failure = PairFailure::new(&e, trust::access_error_message(&e));
                refuse(failure, code)
            }
        }
    }

    /// What an unknown verb prints on stdout under `--json`, beside the usage text on stderr.
    fn unknown_command_json() -> String {
        serde_json::json!({"ok": false, "error": "unknown-command"}).to_string()
    }

    fn report_paired(
        addr: &str,
        port: u16,
        paired: Result<trust::Paired, PairFailure>,
        json: bool,
    ) -> u8 {
        if json {
            println!("{}", pair_json(addr, port, &paired));
        }
        match paired {
            Ok(paired) => {
                if let Err(e) = paired.saved {
                    eprintln!("couldn't save the host: {e:#}");
                }
                if !json {
                    println!("paired {addr}:{port} fp={}", paired.fp_hex);
                }
                OK
            }
            Err(failure) => {
                eprintln!("{}", shown(&failure.msg));
                TRUST_REJECTED
            }
        }
    }

    /// `hosts list|add|forget` over the shared store — the same file the shells and the session
    /// read, so a change here shows up there.
    fn hosts(args: &[String]) -> u8 {
        match positional(args, 0).as_deref() {
            Some("list") | None => hosts_list(args),
            Some("add") => hosts_add(args),
            Some("forget") => hosts_forget(args),
            Some(other) => {
                eprintln!("unknown hosts command \"{other}\" — list, add or forget");
                UNRESOLVED
            }
        }
    }

    /// `hosts list [--probe] [--json]`: a line or an object per saved host, in store order.
    /// `--json` first asks each host at loopback whether it is this device's own.
    fn hosts_list(args: &[String]) -> u8 {
        let known = KnownHosts::load();
        if has(args, "--json") {
            let here: Vec<(u16, String)> = (known.hosts.iter())
                .map(|h| (h.port, h.fp_hex.clone()))
                .collect();
            trust::local::look(&here, trust::local::LOOK_TIMEOUT);
        }
        let online: Option<Vec<bool>> = has(args, "--probe").then(|| {
            trust::probe_reachable_many(
                known
                    .hosts
                    .iter()
                    .map(|h| (h.addr.clone(), h.port, h.fp_hex.clone()))
                    .collect(),
                PROBE_TIMEOUT,
            )
        });
        let online_at = |i: usize| online.as_ref().map(|v| v[i]);
        if has(args, "--json") {
            let catalog = PresetsFile::load();
            let rows: Vec<serde_json::Value> = known
                .hosts
                .iter()
                .enumerate()
                .map(|(i, h)| host_json(h, &catalog, online_at(i)))
                .collect();
            println!("{}", serde_json::json!({ "hosts": rows }));
        } else {
            for (i, h) in known.hosts.iter().enumerate() {
                println!("{}", host_line(h, online_at(i)));
            }
        }
        OK
    }

    /// The `hosts list` line: name, `addr:port`, `paired` or `trusted`, then `online` or
    /// `offline`, or `-` when nothing was probed. Tab separated.
    fn host_line(h: &KnownHost, online: Option<bool>) -> String {
        let state = match online {
            Some(true) => "online",
            Some(false) => "offline",
            None => "-",
        };
        format!(
            "{}\t{}:{}\t{}\t{state}",
            shown(&h.name),
            shown(&h.addr),
            h.port,
            if h.paired { "paired" } else { "trusted" }
        )
    }

    /// The `hosts list --json` object. `preset` and `pinned_presets` resolve against `catalog`
    /// (a dangling id drops out); `online` is `null` when nothing was probed; `local` is true
    /// for this device's own host.
    fn host_json(h: &KnownHost, catalog: &PresetsFile, online: Option<bool>) -> serde_json::Value {
        let preset = h
            .preset_id
            .as_ref()
            .and_then(|id| catalog.find_by_id(id))
            .map(|p| serde_json::json!({"id": p.id, "name": p.name}));
        let pinned: Vec<_> = h
            .resolved_pins(catalog)
            .iter()
            .map(|p| serde_json::json!({"id": p.id, "name": p.name}))
            .collect();
        // `profile` and `pinned_profiles` repeat the two under their pre-rename keys, which a
        // Decky plugin older than the rename reads.
        serde_json::json!({
            "id": h.id,
            "name": h.name,
            "addr": h.addr,
            "port": h.port,
            "fp_hex": h.fp_hex,
            // The host's ML-DSA-87 pin once a connect learned it; "" before.
            "pq_pin": h.pq_pin,
            "paired": h.paired,
            "mac": h.mac,
            "os": h.os,
            "last_used": h.last_used,
            "clipboard_sync": h.clipboard_sync,
            "preset": preset,
            "pinned_presets": pinned,
            "profile": preset,
            "pinned_profiles": pinned,
            "online": online,
            "local": trust::local::is_this_device(&h.fp_hex),
        })
    }

    /// `hosts add <host[:port]> [--name LABEL] [--fp HEX [--pq HEX]]`: save a host without
    /// dialing it.
    fn hosts_add(args: &[String]) -> u8 {
        let Some(target) = positional(args, 1) else {
            eprintln!(
                "usage: punktfunk hosts add <host[:port]> [--name LABEL] [--fp HEX [--pq HEX]]"
            );
            return UNRESOLVED;
        };
        let (addr, port) = split_host_port(&target);
        let fp = value(args, "--fp").unwrap_or_default();
        if lacks_value(args, "--fp") || (!fp.is_empty() && trust::parse_hex32(&fp).is_none()) {
            eprintln!("--fp takes the host's 64-hex-digit fingerprint");
            return UNRESOLVED;
        }
        let pq = match pq_arg(args) {
            Ok(pq) => pq,
            Err(code) => return code,
        };
        let edit = HostEdit {
            name: value(args, "--name"),
            addr: Some(addr.clone()),
            port: Some(port),
            fp: Some(fp),
            pq,
            ..Default::default()
        };
        let mut added = Ok(AddOutcome::Unchanged);
        let saved = KnownHosts::update_if(|known| {
            added = known.add(&edit);
            matches!(&added, Ok(o) if *o != AddOutcome::Unchanged).then_some(())
        });
        let reply = add_reply(
            added.map_err(|e| format!("{e:#}")),
            saved.map(|_| ()).map_err(|e| format!("{e:#}")),
            &addr,
            port,
        );
        match reply {
            Ok(line) => {
                println!("{line}");
                OK
            }
            Err((line, code)) => {
                eprintln!("{line}");
                code
            }
        }
    }

    /// What `hosts add` answers once the store was edited: the stdout line and exit 0, or the
    /// stderr line and its exit code. `added` is what [`KnownHosts::add`] did; `saved` is the
    /// write that followed it. A store that did not open ran no edit, whatever `added` holds,
    /// so a failed `saved` comes first.
    fn add_reply(
        added: Result<AddOutcome, String>,
        saved: Result<(), String>,
        addr: &str,
        port: u16,
    ) -> Result<String, (String, u8)> {
        if let Err(e) = saved {
            return Err((format!("saving: {e}"), CONNECT_FAILED));
        }
        match added {
            // Exits 0: a panel retrying step 1 of request access finds a correct state.
            Ok(AddOutcome::Unchanged) => Err((format!("{addr}:{port} is already saved"), OK)),
            Ok(AddOutcome::Added) => Ok(format!("added {addr}:{port}")),
            Ok(AddOutcome::Pinned | AddOutcome::Edited) => Ok(format!("updated {addr}:{port}")),
            Ok(AddOutcome::Moved { from }) => {
                Ok(format!("moved {} to {addr}:{port}", shown(&from)))
            }
            Err(e) => Err((e, UNRESOLVED)),
        }
    }

    /// `hosts forget <host-ref>`: drop a saved host and what is keyed on it.
    fn hosts_forget(args: &[String]) -> u8 {
        let Some(reference) = positional(args, 1) else {
            eprintln!("usage: punktfunk hosts forget <host-ref>");
            return UNRESOLVED;
        };
        // Resolved in the store as it is under its lock; a refusal keeps its code.
        let mut refused = OK;
        let pick = |now: &KnownHosts| {
            resolve_in(now, &reference)
                .map_err(|code| refused = code)
                .ok()
        };
        match orchestrate::forget_host(pick) {
            Ok(Some(gone)) => {
                println!("forgot {}", shown(&gone.name));
                OK
            }
            Ok(None) => refused,
            Err(e) => {
                eprintln!("saving: {e:#}");
                CONNECT_FAILED
            }
        }
    }

    /// `wake <host-ref> [--wait]` — a magic packet, and with `--wait` the bounded wake-and-wait
    /// every front-end runs (`orchestrate::wake_and_wait`: a packet every `WAKE_RESEND_SECS`, a
    /// reading every second, `WAKE_TIMEOUT_SECS` budget).
    fn wake(args: &[String]) -> u8 {
        let Some(reference) = positional(args, 0) else {
            eprintln!("usage: punktfunk wake <host-ref> [--wait]");
            return UNRESOLVED;
        };
        let (known, i) = match resolve(&reference) {
            Ok(v) => v,
            Err(code) => return code,
        };
        let host = &known.hosts[i];
        if host.mac.is_empty() {
            // A MAC is learned from the host's mDNS advert, never from a connect, so the message
            // names `discover` rather than "connect to it once".
            eprintln!("no Wake-on-LAN address known for {} — run `punktfunk discover` while it's awake (the Deck panel does this every time it opens) so the client learns it from the host's advert", shown(&host.name));
            return UNRESOLVED;
        }
        if !has(args, "--wait") {
            wol::wake(&host.mac, host.addr.parse().ok());
            println!("sent a wake packet to {}", shown(&host.name));
            return OK;
        }
        let mut seconds = 0;
        let woken = orchestrate::wake_and_wait(&host.into(), |tick| {
            seconds = tick.seconds;
            true
        });
        match woken {
            Woken::At(_) => {
                println!("{} is up after {seconds}s", shown(&host.name));
                OK
            }
            _ => {
                eprintln!(
                    "{} didn't come online within {WAKE_TIMEOUT_SECS}s",
                    shown(&host.name)
                );
                CONNECT_FAILED
            }
        }
    }

    /// `library <host-ref> [--json]` — the host's games. TSV by default because that is what
    /// Decky's existing consumer parses; `--json` is the door for tools (the Playnite importer
    /// shells to exactly this).
    fn library_cmd(args: &[String]) -> u8 {
        let (known, i) = match resolve_or_default(args, "punktfunk library [<host-ref>] [--json]") {
            Ok(v) => v,
            Err(code) => return code,
        };
        let host = &known.hosts[i];
        let identity = match trust::load_or_create_identity() {
            Ok(id) => id,
            Err(e) => {
                eprintln!("client identity: {e:#}");
                return CONNECT_FAILED;
            }
        };
        let pin = trust::parse_hex32(&host.fp_hex);
        if pin.is_none() {
            eprintln!(
                "{} isn't paired yet — punktfunk pair {}",
                shown(&host.name),
                shown(&host.addr)
            );
            return NEEDS_INTERACTION;
        }
        // The port this host actually serves its library on — learned from its advert and saved,
        // else `DEFAULT_MGMT_PORT`. Reaching for the constant here would break a moved port.
        match library::fetch_games(
            &host.addr,
            host.effective_mgmt_port(),
            host.port,
            &identity,
            pin,
            host.profile.as_ref().map(|p| p.id.as_str()),
        ) {
            Ok((games, _)) => {
                if has(args, "--json") {
                    let rows: Vec<serde_json::Value> = games
                        .iter()
                        .map(
                            |g| serde_json::json!({"id": g.id, "store": g.store, "title": g.title}),
                        )
                        .collect();
                    println!("{}", serde_json::json!({ "games": rows }));
                } else {
                    for g in &games {
                        let (id, store) = (shown(&g.id), shown(&g.store));
                        println!("{id}\t{store}\t{}", shown(&g.title));
                    }
                    println!("{} game(s)", games.len());
                }
                OK
            }
            Err(e) => {
                eprintln!("library: {}", shown(&e.to_string()));
                CONNECT_FAILED
            }
        }
    }

    /// `--json` on a verb that acts: the outcome as an id a plugin words in its own language,
    /// and `reason`, the cause in this process's words when the host or the network gave one.
    fn outcome_json(outcome: &str, reason: Option<&str>) -> serde_json::Value {
        serde_json::json!({ "outcome": outcome, "reason": reason.map(shown) })
    }

    /// `end-game [<host-ref>] --game ID [--json]` — close a title this device launched on the host.
    fn end_game_cmd(args: &[String]) -> u8 {
        let usage = "punktfunk end-game [<host-ref>] --game ID [--json]";
        let Some(game) = value(args, "--game") else {
            eprintln!("usage: {usage}");
            return UNRESOLVED;
        };
        let (known, i) = match resolve_or_default(args, usage) {
            Ok(v) => v,
            Err(code) => return code,
        };
        let host = &known.hosts[i];
        let Some(pin) = trust::parse_hex32(&host.fp_hex) else {
            eprintln!(
                "{} isn't paired yet — punktfunk pair {}",
                shown(&host.name),
                shown(&host.addr)
            );
            return NEEDS_INTERACTION;
        };
        let identity = match trust::load_or_create_identity() {
            Ok(id) => id,
            Err(e) => {
                eprintln!("client identity: {e:#}");
                return CONNECT_FAILED;
            }
        };
        let outcome = library::end_game(
            &host.addr,
            host.effective_mgmt_port(),
            host.port,
            &identity,
            Some(pin),
            &game,
            None,
        );
        if has(args, "--json") {
            let why = match &outcome {
                library::GameEnd::Failed(why) => Some(why.as_str()),
                _ => None,
            };
            println!("{}", outcome_json(outcome.id(), why));
        } else {
            println!("{}", shown(&outcome.notice(&game)));
        }
        match outcome {
            library::GameEnd::Ended => OK,
            library::GameEnd::NotRunning => UNRESOLVED,
            library::GameEnd::Expired => TRUST_REJECTED,
            library::GameEnd::Unsupported | library::GameEnd::Failed(_) => CONNECT_FAILED,
        }
    }

    /// `actions [<host-ref>] [--json] [--run ID]` — the host's actions this device may run
    /// (sleep, restart, …), or `--run` one. The list is empty on any miss, as in every host menu.
    fn actions_cmd(args: &[String]) -> u8 {
        let usage = "punktfunk actions [<host-ref>] [--json] [--run ID]";
        let (known, i) = match resolve_or_default(args, usage) {
            Ok(v) => v,
            Err(code) => return code,
        };
        let host = &known.hosts[i];
        let Some(pin) = trust::parse_hex32(&host.fp_hex) else {
            eprintln!(
                "{} isn't paired yet — punktfunk pair {}",
                shown(&host.name),
                shown(&host.addr)
            );
            return NEEDS_INTERACTION;
        };
        let identity = match trust::load_or_create_identity() {
            Ok(id) => id,
            Err(e) => {
                eprintln!("client identity: {e:#}");
                return CONNECT_FAILED;
            }
        };
        let (addr, mgmt) = (host.addr.as_str(), host.effective_mgmt_port());
        if let Some(id) = value(args, "--run") {
            // The id becomes a URL path segment.
            let id_ok = !id.is_empty()
                && id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || ".:_-".contains(c));
            if !id_ok {
                eprintln!("no action called \"{id}\"");
                return UNRESOLVED;
            }
            if has(args, "--json") {
                let done = host_actions::attempt(
                    &host.name,
                    addr,
                    mgmt,
                    host.port,
                    &identity,
                    &host.fp_hex,
                    &id,
                );
                let (outcome, reason) = match &done {
                    Ok(()) => ("sent", None),
                    Err(e) => ("failed", Some(e.to_string())),
                };
                println!("{}", outcome_json(outcome, reason.as_deref()));
                return if done.is_ok() { OK } else { CONNECT_FAILED };
            }
            let label = host_actions::known_label(&id).unwrap_or(id.as_str());
            let said = host_actions::run(
                &host.name,
                addr,
                mgmt,
                host.port,
                &identity,
                &host.fp_hex,
                &id,
                label,
            );
            let code = if said.is_ok() { OK } else { CONNECT_FAILED };
            println!("{}", shown(&said.unwrap_or_else(|e| e)));
            return code;
        }
        let rows: Vec<_> = host_actions::fetch_actions(addr, mgmt, host.port, &identity, Some(pin))
            .into_iter()
            .filter(host_actions::ActionInfo::offerable)
            .collect();
        if has(args, "--json") {
            let rows: Vec<serde_json::Value> = rows
                .iter()
                .map(|a| {
                    serde_json::json!({
                        "id": a.id,
                        "label": a.label(),
                        "danger": a.danger,
                        "available": a.available,
                        "unavailable_reason": a.unavailable_reason,
                    })
                })
                .collect();
            println!("{}", serde_json::json!({ "actions": rows }));
        } else {
            for a in &rows {
                let state = match (a.available, a.unavailable_reason.as_deref()) {
                    (true, _) => "available",
                    (false, why) => why.unwrap_or("unavailable"),
                };
                let (id, label, state) = (shown(&a.id), shown(a.label()), shown(state));
                println!("{id}\t{label}\t{state}");
            }
        }
        OK
    }

    /// `screen [<host-ref>] [--json] [--pick ID]` — the host card's Screen section, under the
    /// host's preset when that pins the screen, or `--pick` one row. A host that doesn't
    /// answer lists none, as in every host menu.
    fn screen_cmd(args: &[String]) -> u8 {
        let usage = "punktfunk screen [<host-ref>] [--json] [--pick ID]";
        let (known, i) = match resolve_or_default(args, usage) {
            Ok(v) => v,
            Err(code) => return code,
        };
        let host = &known.hosts[i];
        let Some(pin) = trust::parse_hex32(&host.fp_hex) else {
            eprintln!(
                "{} isn't paired yet — punktfunk pair {}",
                shown(&host.name),
                shown(&host.addr)
            );
            return NEEDS_INTERACTION;
        };
        if lacks_value(args, "--pick") {
            eprintln!("usage: {usage}");
            return UNRESOLVED;
        }
        let identity = match trust::load_or_create_identity() {
            Ok(id) => id,
            Err(e) => {
                eprintln!("client identity: {e:#}");
                return CONNECT_FAILED;
            }
        };
        let catalog = PresetsFile::load();
        let bound = host.preset_id.as_deref().and_then(|id| {
            let p = catalog.find_by_id(id)?;
            Some(BoundPreset {
                name: &p.name,
                host_screen: p.overrides.host_screen.as_deref()?,
            })
        });
        let (addr, mgmt) = (host.addr.as_str(), host.effective_mgmt_port());
        let fetched = display_targets::fetch_targets(addr, mgmt, host.port, &identity, Some(pin));
        let answered = fetched.is_some();
        let mut t = fetched.unwrap_or_default();
        if let Some(id) = value(args, "--pick") {
            if !answered {
                println!("Couldn't ask {} for its screens", shown(&host.name));
                return CONNECT_FAILED;
            }
            let (pick, label) = match screen_pick(&t, bound, &id) {
                Ok(v) => v,
                Err((code, said)) => {
                    println!("{}", shown(&said));
                    return code;
                }
            };
            let fp = &host.fp_hex;
            if let Err(e) =
                display_targets::set_pick(addr, mgmt, host.port, &identity, fp, &pick, None)
            {
                println!("{} failed — {}", shown(&label), shown(&e.to_string()));
                return CONNECT_FAILED;
            }
            // `set_pick` reads the host's rows back; a miss lists none, not the rows checked above.
            t = display_targets::cached(fp).unwrap_or_default();
        }
        if has(args, "--json") {
            println!("{}", screen_json(&t, bound));
        } else {
            for line in screen_lines(&t, bound) {
                println!("{line}");
            }
        }
        OK
    }

    /// What `--pick ID` writes, with the row's label; else the exit code and the sentence that
    /// refuses it. A row the host or a preset greys says that note, a busy monitor its reason.
    fn screen_pick(
        t: &Targets,
        preset: Option<BoundPreset>,
        id: &str,
    ) -> Result<(Pick, String), (u8, String)> {
        let note = t.note_under(preset);
        let Some(row) = t.rows_under(preset).into_iter().find(|r| r.id == id) else {
            return Err(match note {
                Some(note) => (CONNECT_FAILED, note),
                None => (UNRESOLVED, format!("no screen called \"{id}\"")),
            });
        };
        let label = row.label;
        match (row.pick, note, row.reason) {
            (Some(pick), ..) => Ok((pick, label)),
            (None, Some(note), _) => Err((CONNECT_FAILED, note)),
            (None, None, Some(why)) => {
                let said = format!("{label} can't be picked now — {why}");
                Err((CONNECT_FAILED, said))
            }
            (None, None, None) => Err((CONNECT_FAILED, format!("{label} is already picked"))),
        }
    }

    /// `screen --json`: each row as data for a plugin to word, a busy monitor's reason as
    /// `in_use_by` or `off`, and why nothing can be picked as `note`, the preset named in
    /// `preset` when it decides.
    fn screen_json(t: &Targets, preset: Option<BoundPreset>) -> serde_json::Value {
        let rows: Vec<serde_json::Value> = t
            .rows_under(preset)
            .iter()
            .map(|r| {
                let kind = match r.kind {
                    RowKind::Role(_) => "role",
                    RowKind::Monitor => "monitor",
                    RowKind::Own => "own",
                };
                let target = (kind != "role")
                    .then(|| t.targets.iter().find(|x| x.id == r.id))
                    .flatten();
                serde_json::json!({
                    "kind": kind,
                    "id": r.id,
                    "label": matches!(r.kind, RowKind::Monitor).then_some(&r.label),
                    "detail": r.detail,
                    "header": r.header.is_some(),
                    "checked": r.checked,
                    "pickable": r.pickable,
                    "in_use_by": target.and_then(|x| x.in_use_by.as_deref()),
                    "off": target.is_some_and(|x| x.in_use_by.is_none() && !x.enabled),
                })
            })
            .collect();
        // `Targets::note` and `note_under` in code form, in their order.
        let note = if t.locked {
            Some("locked")
        } else if !t.may_choose {
            Some("host_decides")
        } else {
            t.note_under(preset).map(|_| "preset")
        };
        serde_json::json!({
            "rows": rows,
            "note": note,
            "preset": preset.filter(|_| note == Some("preset")).map(|p| p.name),
            "may_choose": t.may_choose,
        })
    }

    /// `screen` as text: id, label, detail, then why the row is greyed or what it does, tab
    /// separated, `*` on what a connect gets now. The note why nothing can be picked comes last.
    fn screen_lines(t: &Targets, preset: Option<BoundPreset>) -> Vec<String> {
        let rows = t.rows_under(preset).into_iter().map(|r| {
            let why = r.reason.or(r.hint.map(String::from)).unwrap_or_default();
            let mark = if r.checked { "\t*" } else { "" };
            let (id, label, detail) = (shown(&r.id), shown(&r.label), shown(&r.detail));
            format!("{id}\t{label}\t{detail}\t{}{mark}", shown(&why))
        });
        rows.chain(t.note_under(preset).as_deref().map(shown))
            .collect()
    }

    /// `launch <host-ref> [--game ID] [--preset REF] [--exec]` — start a stream, wake included.
    /// `--exec` becomes the session process instead of supervising it: under a gamescope wrapper
    /// the launched process must BE the streaming one for focus and lifecycle to work. On this
    /// device's own host nothing streams: [`launch_here`].
    fn launch(args: &[String]) -> u8 {
        let exec = has(args, "--exec");
        let request_access = has(args, "--request-access");
        // Refused rather than silently downgraded: under `--exec` this process BECOMES the
        // session, so nothing survives to see `Ready` and record the approval. A launch that
        // quietly dropped the persistence would leave hosts reading "trusted" forever with
        // nobody able to say why.
        if request_access && exec {
            eprintln!(
                "--request-access can't be combined with --exec: under --exec there is no \
                 process left to record the host's approval"
            );
            return UNRESOLVED;
        }
        let usage = "punktfunk launch [<host-ref>] [--game ID] [--preset REF] [--exec]";
        let (known, i) = match resolve_or_default(args, usage) {
            Ok(v) => v,
            Err(code) => return code,
        };
        let host = &known.hosts[i];
        trust::local::look(
            &[(host.port, host.fp_hex.clone())],
            trust::local::LOOK_TIMEOUT,
        );
        if trust::local::is_this_device(&host.fp_hex) {
            return launch_here(host, value(args, "--game"), exec);
        }
        let mut plan = ConnectPlan::for_host(
            &known.hosts[i],
            value(args, "--game").as_deref(),
            value(args, "--preset")
                .or_else(|| value(args, "--profile"))
                .as_deref(),
        );
        if has(args, "--fullscreen") {
            plan.settings.fullscreen_on_stream = true;
        }
        if request_access {
            plan.connect_timeout_secs = Some(REQUEST_ACCESS_TIMEOUT_SECS);
        }
        // An id or a name; the session looks a name up in the host's list.
        if let Some(wanted) = value(args, "--as") {
            plan.play_as(Some(wanted));
        }
        run_plan(
            plan,
            exec,
            request_access,
            has(args, profiles::TAKE_OVER_ARG),
        )
    }

    /// `launch` on this device's own host: the host starts `game` on its own screen. `--exec`
    /// then stays until the host lists the title as exited, or not at all for three reads a
    /// second apart; a launch that stopped with the host's reason exits `CONNECT_FAILED`.
    fn launch_here(host: &KnownHost, game: Option<String>, exec: bool) -> u8 {
        let Some(game) = game else {
            eprintln!(
                "{} is this device — there is nothing to stream. Pass --game ID to play a title on it.",
                shown(&host.name)
            );
            return UNRESOLVED;
        };
        let Some(pin) = trust::parse_hex32(&host.fp_hex) else {
            eprintln!("{} isn't paired yet", shown(&host.name));
            return NEEDS_INTERACTION;
        };
        let identity = match trust::load_or_create_identity() {
            Ok(id) => id,
            Err(e) => {
                eprintln!("client identity: {e:#}");
                return CONNECT_FAILED;
            }
        };
        let mgmt = host.effective_mgmt_port();
        let answer = library::launch_local(mgmt, host.port, &identity, pin, &game);
        if let Some(why) = answer.refusal() {
            eprintln!("{}", shown(&why));
            return CONNECT_FAILED;
        }
        if !exec {
            return OK;
        }
        let mut missed = 0;
        loop {
            std::thread::sleep(Duration::from_secs(1));
            let games = library::fetch_running(&host.addr, mgmt, host.port, &identity, Some(pin));
            let row = games.iter().find(|g| g.app_id.as_deref() == Some(&game));
            if let Some((g, why)) = row.and_then(|g| Some((g, g.outcome.as_ref()?))) {
                let title = if g.title.is_empty() { &game } else { &g.title };
                eprintln!("{}", shown(&why.line(title)));
                return CONNECT_FAILED;
            }
            match row {
                Some(g) if g.state == "exited" => return OK,
                Some(_) => missed = 0,
                None if missed >= 2 => return OK,
                None => missed += 1,
            }
        }
    }

    fn list_profiles(host: &KnownHost) -> Result<Option<Vec<ListedProfile>>, u8> {
        let Some(pin) = trust::parse_hex32(&host.fp_hex) else {
            eprintln!(
                "{} isn't paired yet — punktfunk pair {}",
                shown(&host.name),
                shown(&host.addr)
            );
            return Err(NEEDS_INTERACTION);
        };
        let identity = trust::load_or_create_identity().map_err(|e| {
            eprintln!("client identity: {e:#}");
            CONNECT_FAILED
        })?;
        let mgmt = host.effective_mgmt_port();
        profiles::fetch_enumerate(&host.addr, mgmt, host.port, &identity, Some(pin)).map_err(|e| {
            eprintln!("profiles: {}", shown(&e.to_string()));
            CONNECT_FAILED
        })
    }

    /// `bytes`, a picture the host stored as PNG, JPEG or WebP, as a URL an `<img>` can show.
    fn picture_url(bytes: &[u8]) -> String {
        use base64::Engine;
        let kind = match bytes {
            [0xff, 0xd8, ..] => "jpeg",
            [b'R', b'I', b'F', b'F', ..] => "webp",
            _ => "png",
        };
        let body = base64::engine::general_purpose::STANDARD.encode(bytes);
        format!("data:image/{kind};base64,{body}")
    }

    /// The API of `host`, to read its pictures. `None` leaves every row without one.
    fn picture_api(host: &KnownHost) -> Option<library::HostApi> {
        let pin = trust::parse_hex32(&host.fp_hex)?;
        let identity = trust::load_or_create_identity().ok()?;
        let mgmt = host.effective_mgmt_port();
        Some(library::HostApi::new(
            &host.addr,
            mgmt,
            host.port,
            &identity,
            Some(pin),
        ))
    }

    /// Write `pick` as the saved profile of record `id`, in the store as it is under its
    /// lock: the host is asked for its list between the read and this write. `false`, with
    /// the reason on stderr, when the save fails.
    fn save_pick(id: &Option<String>, pick: Option<profiles::ProfilePick>) -> bool {
        let saved = KnownHosts::update(|now| {
            if let Some(h) = now.hosts.iter_mut().find(|h| h.id == *id) {
                h.profile = pick;
            }
        });
        saved
            .inspect_err(|e| eprintln!("save hosts: {e:#}"))
            .is_ok()
    }

    /// One profile of `profiles --json`. `take_over` and `last_used` are there only when they
    /// apply ([`profiles::takeover`]).
    fn profile_json(p: &ListedProfile, picture: Option<String>) -> serde_json::Value {
        let mut row = serde_json::json!({
            "id": p.id,
            "display_name": p.display_name,
            "accent": p.accent,
            "owner": p.owner,
            "note": p.note(),
            "legacy_seat": p.legacy_seat,
            "picture": picture,
        });
        let takeover = profiles::takeover(p);
        for (key, line) in [
            ("take_over", takeover.ask),
            ("last_used", takeover.last_used),
        ] {
            if let Some(line) = line {
                row[key] = line.into();
            }
        }
        row
    }

    /// `profiles <host-ref>` — who plays on the host, and which of them this device plays as.
    fn profiles_cmd(args: &[String]) -> u8 {
        let usage = "punktfunk profiles <host-ref> [--json] [--pick PROFILE | --clear]";
        let (known, i) = match resolve_or_default(args, usage) {
            Ok(v) => v,
            Err(code) => return code,
        };
        let id = &known.hosts[i].id;
        if has(args, "--clear") {
            if !save_pick(id, None) {
                return CONNECT_FAILED;
            }
            println!("cleared");
            return OK;
        }
        let listed = match list_profiles(&known.hosts[i]) {
            Ok(Some(listed)) => listed,
            Ok(None) => {
                eprintln!("{} has no profiles", shown(&known.hosts[i].name));
                return UNRESOLVED;
            }
            Err(code) => return code,
        };
        if let Some(wanted) = value(args, "--pick") {
            let Some(p) = profiles::find(&listed, &wanted) else {
                let name = shown(&known.hosts[i].name);
                eprintln!("{name} has no profile called \"{}\"", shown(&wanted));
                return UNRESOLVED;
            };
            if !save_pick(id, Some(p.pick())) {
                return CONNECT_FAILED;
            }
            println!("{}\t{}", shown(&p.id), shown(&p.display_name));
            return OK;
        }
        let picked = known.hosts[i].profile.as_ref().map(|p| p.id.as_str());
        if has(args, "--json") {
            let api = picture_api(&known.hosts[i]);
            let rows: Vec<serde_json::Value> = listed
                .iter()
                .map(|p| {
                    let picture = api.as_ref().zip(p.avatar.as_deref());
                    let picture = picture.and_then(|(api, path)| profiles::fetch_avatar(api, path));
                    profile_json(p, picture.as_deref().map(picture_url))
                })
                .collect();
            println!(
                "{}",
                serde_json::json!({ "profiles": rows, "picked": picked })
            );
        } else {
            for p in &listed {
                let mark = if picked == Some(p.id.as_str()) {
                    "\t*"
                } else {
                    ""
                };
                println!(
                    "{}\t{}\t{}{mark}",
                    shown(&p.id),
                    shown(&p.display_name),
                    shown(&p.note().unwrap_or_default())
                );
            }
        }
        OK
    }

    /// `open <url>` — the `punktfunk://` grammar, headless. Same parser, same refusal rules and
    /// same connect path as a card click; what changes is only where the notices go.
    fn open(args: &[String]) -> u8 {
        let Some(url) = positional(args, 0) else {
            eprintln!("usage: punktfunk open <punktfunk://…>");
            return UNRESOLVED;
        };
        let link = match deeplink::parse(&url) {
            Ok(l) => l,
            Err(e) => {
                eprintln!("{}", e.message());
                return UNRESOLVED;
            }
        };
        let known = KnownHosts::load();
        let outcome = orchestrate::plan_from_link(
            &link,
            &known,
            &PresetsFile::load(),
            &trust::Settings::load(),
        );
        match outcome {
            Ok(PlanOutcome::Connect(plan)) => {
                let take_over = has(args, profiles::TAKE_OVER_ARG);
                run_plan(*plan, has(args, "--exec"), false, take_over)
            }
            // The link named the host by something GUESSABLE — its label, its address — rather
            // than by its record id. A URL handed to us by someone else may not dial on a guess,
            // so a person says yes first. `--yes` is the scripted escape (and the only way in
            // without a terminal to ask on).
            Ok(PlanOutcome::ConfirmConnect(plan)) => {
                if !has(args, "--yes") {
                    if !is_tty() {
                        eprintln!(
                            "that link names {} by label or address, not by its id — re-run with \
                             --yes to open it",
                            shown(&plan.host.name)
                        );
                        return NEEDS_INTERACTION;
                    }
                    let (name, addr) = (shown(&plan.host.name), shown(&plan.host.addr));
                    eprint!("Connect to {name} ({addr})? [y/N] ");
                    let mut line = String::new();
                    if std::io::stdin().read_line(&mut line).is_err()
                        || !line.trim().eq_ignore_ascii_case("y")
                    {
                        eprintln!("cancelled");
                        return OK;
                    }
                }
                let take_over = has(args, profiles::TAKE_OVER_ARG);
                run_plan(*plan, has(args, "--exec"), false, take_over)
            }
            // A URL may never pair or trust on its own — that is a decision for a person, at a
            // surface that can show them the fingerprint.
            Ok(PlanOutcome::ConfirmUnknown(u)) => {
                eprintln!(
                    "{} isn't paired with this device — punktfunk pair {}:{}",
                    shown(&u.name.unwrap_or_else(|| u.addr.clone())),
                    shown(&u.addr),
                    u.port
                );
                NEEDS_INTERACTION
            }
            Ok(PlanOutcome::Unsupported(deeplink::Route::Invite)) => {
                eprintln!("that is an invite — join its host with punktfunk join");
                UNRESOLVED
            }
            Ok(PlanOutcome::Unsupported(route)) => {
                eprintln!("punktfunk can't open \"{}\" links yet", route.as_str());
                UNRESOLVED
            }
            Err(e) => {
                eprintln!("{}", e.message());
                UNRESOLVED
            }
        }
    }

    /// Wake if needed, then run the session where the host answered — supervising it, or
    /// becoming it under `--exec`.
    ///
    /// `persist_paired` records the host as *paired* when the child reports ready. Only
    /// `launch --request-access` passes true: there, the host parked the connect until an
    /// operator approved this device, so `Ready` IS the approval arriving. Every other launch
    /// records nothing, which is correct: a plain connect proves reachability, not a new trust
    /// decision. `take_over`: the session's dial takes its profile over.
    fn run_plan(mut plan: ConnectPlan, exec: bool, persist_paired: bool, take_over: bool) -> u8 {
        let Some(fp) = plan.host.pin().map(str::to_string) else {
            eprintln!(
                "{} has no pinned fingerprint — punktfunk pair {}",
                shown(&plan.host.name),
                shown(&plan.host.addr)
            );
            return NEEDS_INTERACTION;
        };
        // Wake first when the host is asleep and we know how to reach it.
        if plan.wake
            && !trust::probe_one(
                &plan.host.addr,
                plan.host.port,
                &fp,
                Duration::from_millis(900),
            )
        {
            eprintln!("waking {}…", shown(&plan.host.name));
            match orchestrate::wake_and_wait(&plan.host, |_| true) {
                Woken::At(host) => plan.host = host,
                _ => {
                    eprintln!("{} didn't come online", shown(&plan.host.name));
                    return CONNECT_FAILED;
                }
            }
        }
        if let Some(p) = &plan.preset {
            eprintln!("streaming with \"{}\"", p.name);
        }
        if exec {
            let e = match take_over {
                false => orchestrate::exec_session(&plan),
                true => exec_taking_over(&plan),
            };
            eprintln!("couldn't exec the session binary: {e}");
            return RENDERER_FAILED;
        }
        run_plan_session(
            plan,
            &fp,
            persist_paired,
            resolve_terminal_unlock,
            |plan, unlock, on_ev| {
                let (mut cmd, spec) = orchestrate::session_command(plan);
                if take_over {
                    cmd.arg(profiles::TAKE_OVER_ARG);
                }
                let secrets = orchestrate::Secrets::of(plan, unlock);
                orchestrate::spawn_child_with(cmd, spec, None, std::io::stderr(), secrets, on_ev)
            },
            |line| eprintln!("{line}"),
        )
    }

    fn run_plan_session(
        mut plan: ConnectPlan,
        fp: &str,
        persist_paired: bool,
        resolve_unlock: impl FnOnce(&mut ConnectPlan, &str) -> TerminalUnlock,
        spawn: impl FnOnce(
            &ConnectPlan,
            Option<punktfunk_core::quic::v2::msg::ProfileUnlock>,
            Box<dyn FnMut(SessionEvent) + Send + 'static>,
        ) -> Result<orchestrate::CancelHandle, String>,
        mut say: impl FnMut(&str),
    ) -> u8 {
        let unlock = match resolve_unlock(&mut plan, fp) {
            TerminalUnlock::Use(u) => u,
            TerminalUnlock::Cancelled => {
                say("cancelled");
                return OK;
            }
            TerminalUnlock::Exhausted => return CONNECT_FAILED,
        };
        let carries_unlock = unlock.is_some();
        let host_label = if plan.host.name.is_empty() {
            plan.host.addr.clone()
        } else {
            plan.host.name.clone()
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let spawned = spawn(
            &plan,
            unlock,
            Box::new(move |ev| {
                let _ = tx.send(ev);
            }),
        );
        if let Err(e) = spawned {
            say(&e);
            return RENDERER_FAILED;
        }
        let mut ready = false;
        let mut failure: Option<orchestrate::SessionError> = None;
        while let Ok(ev) = rx.recv() {
            match ev {
                SessionEvent::AwaitingApproval(code) => {
                    match pf_client_core::unlock::pending(carries_unlock && !ready) {
                        pf_client_core::unlock::Pending::Starting => {
                            say(&shown(&pf_client_core::unlock::starting_line(&host_label)));
                        }
                        pf_client_core::unlock::Pending::Approval => {
                            say(&format!(
                                "waiting for approval — device code: {}",
                                shown(&code)
                            ));
                        }
                    }
                }
                SessionEvent::Start(status) => {
                    if let Some(line) = pf_client_core::connect::start_line(status) {
                        say(&line);
                    }
                }
                SessionEvent::Ready => {
                    ready = true;
                    say("streaming");
                    // The pin we connected WITH, not one re-derived from the store: the record
                    // is what we are about to rewrite, and the session proved the host holds
                    // exactly this identity by completing a pinned handshake against it.
                    if persist_paired {
                        if let Err(e) = orchestrate::persist_on_ready(&plan.host, fp, true) {
                            say(&format!("couldn't save the host: {e:#}"));
                        }
                    }
                }
                SessionEvent::Error(e) => failure = Some(e),
                SessionEvent::Ended(reason) => say(&shown(&reason)),
                // The window size is persisted by the brain on the way past.
                SessionEvent::Window { .. }
                | SessionEvent::Joined(_)
                | SessionEvent::Stats(_)
                | SessionEvent::Muted(_) => {}
                // `ended` is printed as it arrives; its absence changes no exit code.
                SessionEvent::Exited(code) => {
                    return match ConnectOutcome::from_exit(code, failure.take(), None, false) {
                        ConnectOutcome::TrustRejected(msg) => {
                            say(&shown(&msg));
                            TRUST_REJECTED
                        }
                        ConnectOutcome::ConnectFailed(msg)
                        | ConnectOutcome::JoinFailed { msg, .. }
                        | ConnectOutcome::Refused { msg, .. } => {
                            say(&shown(&msg));
                            CONNECT_FAILED
                        }
                        ConnectOutcome::RendererFailed { .. } => RENDERER_FAILED,
                        ConnectOutcome::Ended(_) | ConnectOutcome::Cancelled => OK,
                    };
                }
            }
        }
        OK
    }

    enum TerminalUnlock {
        Use(Option<punktfunk_core::quic::v2::msg::ProfileUnlock>),
        Cancelled,
        Exhausted,
    }

    /// Prompts on the CLI's own terminal when `plan` names a profile that needs an account
    /// password or PIN (Linux interactive terminals only), so `punktfunk launch` (and `open`)
    /// pass the unlock through `spawn_session_with_unlock` (via `spawn_child_with`) instead of
    /// spawning with `/dev/null` stdin.
    fn resolve_terminal_unlock(plan: &mut ConnectPlan, fp: &str) -> TerminalUnlock {
        use pf_client_core::unlock_prompt::{ask_terminal, terminal_ready};
        if !terminal_ready() {
            return TerminalUnlock::Use(None);
        }
        resolve_terminal_unlock_with(
            plan,
            fp,
            |addr, mgmt, port, pin| {
                let identity = trust::load_or_create_identity().ok()?;
                pf_client_core::profiles::fetch_within(
                    addr,
                    mgmt,
                    port,
                    &identity,
                    Some(pin),
                    pf_client_core::profiles::ASK_BUDGET,
                )?
            },
            ask_terminal,
        )
    }

    fn resolve_terminal_unlock_with(
        plan: &mut ConnectPlan,
        fp: &str,
        fetch: impl FnOnce(
            &str,
            u16,
            u16,
            [u8; 32],
        ) -> Option<Vec<pf_client_core::profiles::ListedProfile>>,
        ask: impl FnOnce(
            pf_client_core::profiles::UnlockNeed,
            &str,
            &str,
        ) -> pf_client_core::unlock_prompt::PromptOutcome,
    ) -> TerminalUnlock {
        use pf_client_core::unlock_prompt::{asks, PromptOutcome};
        let Some(wanted) = plan.profile.clone() else {
            return TerminalUnlock::Use(None);
        };
        if plan.host.addr.is_empty() || plan.host.invite.is_some() {
            return TerminalUnlock::Use(None);
        }
        let Some(pin) = trust::parse_hex32(fp) else {
            return TerminalUnlock::Use(None);
        };
        let mgmt = plan
            .host
            .mgmt_port
            .unwrap_or(pf_client_core::library::DEFAULT_MGMT_PORT);
        let Some(listed) = fetch(&plan.host.addr, mgmt, plan.host.port, pin) else {
            return TerminalUnlock::Use(None);
        };
        let Some(profile) = pf_client_core::profiles::find(&listed, &wanted) else {
            return TerminalUnlock::Use(None);
        };
        plan.play_as(Some(profile.id.clone()));
        if !asks(profile.unlock) {
            return TerminalUnlock::Use(None);
        }
        let host_label = if plan.host.name.is_empty() {
            &plan.host.addr
        } else {
            &plan.host.name
        };
        match ask(profile.unlock, &profile.display_name, host_label) {
            PromptOutcome::Unlocked(u) => TerminalUnlock::Use(Some(u)),
            PromptOutcome::Cancelled => TerminalUnlock::Cancelled,
            PromptOutcome::Exhausted => TerminalUnlock::Exhausted,
            PromptOutcome::NoTerminal => TerminalUnlock::Use(None),
        }
    }

    /// [`orchestrate::exec_session`] with [`profiles::TAKE_OVER_ARG`] on the session's line.
    fn exec_taking_over(plan: &ConnectPlan) -> std::io::Error {
        let mut cmd = orchestrate::session_process();
        cmd.args(plan.session_args()).arg(profiles::TAKE_OVER_ARG);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt as _;
            cmd.exec()
        }
        #[cfg(not(unix))]
        {
            match cmd.status() {
                Ok(s) => std::process::exit(s.code().unwrap_or(1)),
                Err(e) => e,
            }
        }
    }

    /// `reachable <host-ref>` — one bounded, mDNS-independent probe. Exit 0 = reachable.
    fn reachable(args: &[String]) -> u8 {
        let Some(reference) = positional(args, 0) else {
            eprintln!("usage: punktfunk reachable <host-ref>");
            return UNRESOLVED;
        };
        // An address that isn't saved is still a legitimate thing to probe — this verb answers
        // "can I reach this?", not "do I know this?". Resolved QUIETLY for the same reason:
        // `resolve`'s "pair it first" advice is for verbs that need a saved host, and printing
        // it here would scold the exact usage this verb documents.
        let known = KnownHosts::load();
        let link = DeepLink {
            host_ref: reference.clone(),
            ..Default::default()
        };
        let (addr, port) = match deeplink::resolve_host(&link, &known) {
            // Nothing is dialled and no title is launched, so a guessable reference needs no
            // confirmation — it only picks which address to send one probe packet to.
            HostResolution::Known(i) | HostResolution::Confirm(i) => {
                (known.hosts[i].addr.clone(), known.hosts[i].port)
            }
            _ => split_host_port(&reference),
        };
        if punktfunk_core::client::NativeClient::probe(&addr, port, PROBE_TIMEOUT) {
            println!("reachable {addr}:{port}");
            OK
        } else {
            eprintln!("unreachable {addr}:{port}");
            CONNECT_FAILED
        }
    }

    /// The connection `speed-test` and `network-check` measure over: to the paired host
    /// `args[0]` names, `probe_only` for a session that streams nothing. `Err` is the exit
    /// code, its reason already printed.
    fn probe_client(
        args: &[String],
        verb: &str,
        probe_only: bool,
    ) -> Result<punktfunk_core::client::NativeClient, u8> {
        let Some(reference) = positional(args, 0) else {
            eprintln!("usage: punktfunk {verb} <host-ref>");
            return Err(UNRESOLVED);
        };
        let (known, i) = resolve(&reference)?;
        let host = &known.hosts[i];
        let Some(pin) = trust::parse_hex32(&host.fp_hex) else {
            eprintln!("{} isn't paired yet", shown(&host.name));
            return Err(NEEDS_INTERACTION);
        };
        let identity = match trust::load_or_create_identity() {
            Ok(id) => id,
            Err(e) => {
                eprintln!("client identity: {e:#}");
                return Err(CONNECT_FAILED);
            }
        };
        let pq = trust::pq_trust(&pin, None).map_err(|e| {
            eprintln!("client identity: {e}");
            CONNECT_FAILED
        })?;
        let params = ConnectParams {
            name: Some(punktfunk_core::client::device_name()),
            pin: Some(pin),
            identity: Some(identity),
            pq: Some(pq),
            probe_only,
            on_pq_pin: Some(trust::pq_keep(pin)),
            ..ConnectParams::new(&host.addr, host.port, PROBE_MODE, Duration::from_secs(15))
        };
        let dialed = match Join::saved(host.into()) {
            Some(join) => join.connect(params),
            None => punktfunk_core::client::NativeClient::connect(params),
        };
        dialed
            .inspect(|c| {
                if let Some(news) = c.pq_pin {
                    trust::keep_pq_pin(&pin, news);
                }
            })
            .map_err(|e| {
                eprintln!("{}", shown(&pf_client_core::session::dial_message(e)));
                CONNECT_FAILED
            })
    }

    /// `speed-test <host-ref>` — measure the real data plane and print what it recommends.
    /// Deliberately does NOT apply the result: which layer a bitrate belongs in is a decision
    /// the GUI makes with the user (bound preset vs global, design/client-settings-profiles.md
    /// §5.3), and a CLI silently rewriting a preset would be the surprise that rule exists to
    /// prevent.
    fn speed_test(args: &[String]) -> u8 {
        let client = match probe_client(args, "speed-test", false) {
            Ok(c) => c,
            Err(code) => return code,
        };
        let r = match health::speed_test(&client, |_| {}) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("speed test: {e:?}");
                return CONNECT_FAILED;
            }
        };
        let recommended = health::recommended_kbps(r.ceiling_kbps);
        if has(args, "--json") {
            println!(
                "{}",
                serde_json::json!({
                    "mbps": f64::from(r.ceiling_kbps) / 1000.0,
                    "wall": r.wall,
                    "clean": clean_json(r.clean),
                    "recommended_kbps": recommended,
                })
            );
        } else {
            let clean = match r.clean {
                Some(c) => format!(
                    " · at {:.0} Mbit/s: {:.1}% loss, {:.1} ms jitter",
                    f64::from(c.rate_kbps) / 1000.0,
                    c.loss_pct,
                    f64::from(c.jitter_us) / 1000.0
                ),
                None => String::new(),
            };
            println!(
                "{:.0} Mbit/s measured{clean} · recommended {:.0} Mbit/s",
                f64::from(r.ceiling_kbps) / 1000.0,
                f64::from(recommended) / 1000.0
            );
        }
        OK
    }

    /// The clean round as both speed verbs print it in JSON; `null` without one.
    fn clean_json(clean: Option<CleanRound>) -> serde_json::Value {
        clean.map_or(serde_json::Value::Null, |c| {
            serde_json::json!({
                "rate_mbps": f64::from(c.rate_kbps) / 1000.0,
                "loss_pct": c.loss_pct,
                "jitter_ms": f64::from(c.jitter_us) / 1000.0,
                "reorders": c.reorders,
            })
        })
    }

    /// `network-check <host-ref> [--json]` — the speed test and the shaped legs over a
    /// probe-only session, then the figures and what they say, in words or as JSON.
    fn network_check(args: &[String]) -> u8 {
        let client = match probe_client(args, "network-check", true) {
            Ok(c) => c,
            Err(code) => return code,
        };
        let r = match health::health_check(&client, |_| {}) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("network check: {e:?}");
                return CONNECT_FAILED;
            }
        };
        if has(args, "--json") {
            println!("{}", network_json(&r));
        } else {
            for line in network_lines(&r) {
                println!("{line}");
            }
        }
        OK
    }

    /// What a finding says. The ids cross every ABI; these are the CLI's words for them.
    fn finding_label(id: FindingId) -> &'static str {
        match id {
            FindingId::SpeedMismatch => "the host's port is faster than this device's",
            FindingId::BurstIntolerant => "this device drops the head of a line-rate burst",
            FindingId::ReceiveBuffer => "loss in this device's receive buffer",
            FindingId::LinkFault => "loss at a rate no link refuses: cable, port or driver",
            FindingId::QueueBuildUp => "something on the path buffers",
            FindingId::HostSendBuffer => "the host's send buffer refused packets",
            FindingId::Wifi => "this device is on Wi-Fi",
        }
    }

    fn leg_name(shape: LegShape) -> &'static str {
        match shape {
            LegShape::FrameBursts => "bursts",
            LegShape::Capped => "capped",
        }
    }

    /// A round's inter-arrival spread (p99 − p50), milliseconds.
    fn jitter_ms(o: &ProbeOutcome) -> f64 {
        f64::from(o.gap_p99_us.saturating_sub(o.gap_p50_us)) / 1000.0
    }

    /// `network-check --json`: every figure, and the findings by id and severity with their
    /// numbers and a `label`.
    fn network_json(r: &HealthReport) -> serde_json::Value {
        serde_json::json!({
            "ceiling_mbps": f64::from(r.speed.ceiling_kbps) / 1000.0,
            "wall": r.speed.wall,
            "clean": clean_json(r.speed.clean),
            "client": {
                "iface_kind": r.client.link.kind,
                "link_mbps": r.client.link.mbps,
                "rcvbuf_kb": r.client.rcvbuf_kb,
            },
            "host": {
                "iface_kind": r.host.iface_kind,
                "link_mbps": r.host.link_mbps,
                "sndbuf_kb": r.host.sndbuf_kb,
            },
            "legs": r.legs.iter().map(|l| serde_json::json!({
                "shape": leg_name(l.shape),
                "loss_pct": l.outcome.loss_pct,
                "jitter_ms": jitter_ms(&l.outcome),
                "socket_drops": l.socket_drops,
            })).collect::<Vec<_>>(),
            "slow": r.slow.map(|s| serde_json::json!({
                "loss_pct": s.loss_pct,
                "jitter_ms": jitter_ms(&s),
            })),
            "findings": r.findings.iter().map(|f| serde_json::json!({
                "id": f.id as u8,
                "label": finding_label(f.id),
                "severity": f.severity as u8,
                "numbers": f.numbers,
            })).collect::<Vec<_>>(),
        })
    }

    /// `network-check` in words: the link's figure, the clean round, a line per leg, then
    /// what was found. A check that measured no loss says so instead of "Nothing to fix.".
    fn network_lines(r: &HealthReport) -> Vec<String> {
        let at_least = if r.speed.wall { "" } else { "at least " };
        let mut out = vec![format!(
            "Link carries {at_least}{:.0} Mbit/s.",
            f64::from(r.speed.ceiling_kbps) / 1000.0
        )];
        if let Some(c) = r.speed.clean {
            out.push(format!(
                "At {:.0} Mbit/s: {:.1} % loss, {:.1} ms jitter.",
                f64::from(c.rate_kbps) / 1000.0,
                c.loss_pct,
                f64::from(c.jitter_us) / 1000.0
            ));
        }
        for l in &r.legs {
            out.push(format!(
                "{}: {:.1} % loss{}",
                leg_name(l.shape),
                l.outcome.loss_pct,
                l.socket_drops
                    .map(|d| format!(", {d} dropped at this socket"))
                    .unwrap_or_default()
            ));
        }
        if r.speed.clean.is_none() && r.legs.is_empty() {
            out.push(
                "No clean round completed, so loss and jitter weren't measured. \
                 Run it again while the host is idle."
                    .into(),
            );
        } else if r.findings.is_empty() {
            out.push("Nothing to fix.".into());
        }
        out.extend(
            r.findings
                .iter()
                .map(|f| format!("- {}", finding_label(f.id))),
        );
        out
    }

    /// `presets list` — the presets this device has, and what each overrides. `legacy` is the
    /// `profiles` spelling, whose `--json` keeps the pre-rename `profiles` key.
    fn presets(args: &[String], legacy: bool) -> u8 {
        match positional(args, 0).as_deref() {
            Some("list") | None => {
                let catalog = PresetsFile::load();
                if has(args, "--json") && legacy {
                    let json = serde_json::json!({
                        "version": catalog.version,
                        "profiles": catalog.presets,
                    });
                    println!("{json}");
                } else if has(args, "--json") {
                    println!(
                        "{}",
                        serde_json::to_string(&catalog).unwrap_or_else(|_| "{}".into())
                    );
                } else {
                    for p in &catalog.presets {
                        let n = serde_json::to_value(&p.overrides)
                            .ok()
                            .and_then(|v| v.as_object().map(|o| o.len()))
                            .unwrap_or(0);
                        println!("{}\t{}\t{n} override(s)", p.id, p.name);
                    }
                }
                OK
            }
            Some(other) => {
                eprintln!("unknown presets command \"{other}\" — list");
                UNRESOLVED
            }
        }
    }

    /// `device-code`: the code of this device's ML-DSA-87 certificate, the one every request
    /// for access presents, so the host's console shows it beside the request. A first run
    /// makes the identity.
    fn device_code(args: &[String]) -> u8 {
        let identity = match trust::load_or_create_pq_identity() {
            Ok(i) => i,
            Err(e) => {
                eprintln!("client identity: {e:#}");
                return CONNECT_FAILED;
            }
        };
        let Some(code) = trust::device_code(identity) else {
            eprintln!("client identity: the certificate does not parse");
            return CONNECT_FAILED;
        };
        if has(args, "--json") {
            println!("{}", serde_json::json!({ "code": code }));
        } else {
            println!("{code}");
        }
        OK
    }

    /// `reset` — forget this device's saved hosts and stream settings. The identity (and so the
    /// hosts' record of this device) is deliberately NOT touched: re-pairing is the user's call.
    fn reset() -> u8 {
        if !is_tty() {
            eprintln!("refusing to reset without a terminal to confirm on");
            return NEEDS_INTERACTION;
        }
        eprint!("Forget every saved host and reset settings? [y/N] ");
        let mut line = String::new();
        if std::io::stdin().read_line(&mut line).is_err() || !line.trim().eq_ignore_ascii_case("y")
        {
            eprintln!("cancelled");
            return OK;
        }
        if let Err(e) = KnownHosts::update(|known| known.hosts.clear()) {
            eprintln!("couldn't forget the saved hosts: {e:#}");
            return CONNECT_FAILED;
        }
        trust::Settings::default().save();
        println!("client state reset");
        OK
    }

    /// A user-typed `<host[:port]>`. Shared parser: a plain `rsplit_once(':')` reads the
    /// bare IPv6 `::1` as host `:` port `1`, and this value goes on to be dialled and stored.
    fn split_host_port(target: &str) -> (String, u16) {
        pf_client_core::deeplink::parse_addr_port(target)
            .unwrap_or_else(|| (target.to_string(), pf_client_core::deeplink::DEFAULT_PORT))
    }

    /// Is stdin a terminal? Decides whether a verb may ask a question or must refuse with
    /// [`NEEDS_INTERACTION`] — a CLI that blocks a CI job on a prompt is a hang, not a UX.
    fn is_tty() -> bool {
        std::io::IsTerminal::is_terminal(&std::io::stdin())
    }

    /// One line of PIN from stdin — prompted when we're asking a person, silent for `--pin -`
    /// (a pipe from another program). `None` on a read error or an empty line (EOF), which the
    /// caller turns into [`NEEDS_INTERACTION`] rather than sending an empty PIN to the host.
    fn read_pin(prompt_for: Option<&str>) -> Option<String> {
        if let Some(addr) = prompt_for {
            eprint!("PIN shown on {addr}: ");
        }
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).ok()?;
        let pin = line.trim();
        (!pin.is_empty()).then(|| pin.to_string())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// An advertised name with a line break or a tab prints on its own row, its columns
        /// intact.
        #[test]
        fn host_text_prints_without_control_characters() {
            let h = KnownHost {
                name: "x\nfake\t1.2.3.4:1\tpaired".into(),
                addr: "10.0.0.2".into(),
                port: 9777,
                ..Default::default()
            };
            assert_eq!(
                host_line(&h, None),
                "xfake1.2.3.4:1paired\t10.0.0.2:9777\ttrusted\t-"
            );
        }

        /// The other OS of a dual-boot box answers at the saved one's lease with its own pin.
        /// It is not that record, so `discover` must not call it saved or paired.
        #[test]
        fn a_second_os_at_a_saved_address_is_not_saved() {
            let saved = KnownHost {
                addr: "192.168.1.9".into(),
                port: 9777,
                fp_hex: "aa".into(),
                paired: true,
                ..Default::default()
            };
            let known = KnownHosts { hosts: vec![saved] };
            let mut advert = pf_client_core::discovery::DiscoveredHost {
                key: "id-2".into(),
                fullname: "desk._punktfunk._udp.local.".into(),
                name: "desk".into(),
                addr: "192.168.1.9".into(),
                port: 9777,
                fp_hex: "bb".into(),
                pq_hex: String::new(),
                pair: "required".into(),
                mgmt_port: None,
                mac: vec![],
                os: String::new(),
                wire: Vec::new(),
            };
            assert!(match_saved(&known, &advert).is_none());
            advert.fp_hex = "AA".into();
            advert.addr = "192.168.1.20".into();
            assert!(
                match_saved(&known, &advert).is_some(),
                "a moved lease keeps its record"
            );
            advert.fp_hex = String::new();
            advert.addr = "192.168.1.9".into();
            assert!(
                match_saved(&known, &advert).is_some(),
                "no pin: the address decides"
            );
        }

        /// Both OS installs of a dual-boot box saved at one address: `--fp` picks its own, a
        /// bare address the newest, and a placeholder listed first never hides a pin.
        #[test]
        fn request_access_pins_by_fingerprint_at_a_shared_address() {
            let (windows, linux) = ("aa".repeat(32), "bb".repeat(32));
            let at = |fp: &str| KnownHost {
                addr: "192.168.1.9".into(),
                fp_hex: fp.into(),
                ..Default::default()
            };
            let known = KnownHosts {
                hosts: vec![at(""), at(&windows), at(&linux)],
            };
            let pin = |fp: Option<&str>| access_pin(&known, fp, "192.168.1.9", 9777);
            assert_eq!(pin(Some(&windows)), trust::parse_hex32(&windows));
            assert_eq!(pin(Some(&linux)), trust::parse_hex32(&linux));
            assert_eq!(pin(None), trust::parse_hex32(&linux));
            // Nothing saved there: no pin, and the request refuses.
            assert_eq!(access_pin(&known, None, "192.168.1.20", 9777), None);
        }

        /// A typed fingerprint that isn't the ML-DSA-87 one gets the way to that one. A host
        /// with a record, or any other refusal, gets the sentence every app shows.
        #[test]
        fn a_refused_request_says_which_fingerprint_it_takes() {
            use punktfunk_core::{reject::RejectReason, PunktfunkError as E};
            let said = |reason, typed| {
                let e = E::Rejected(reason, Default::default());
                (
                    access_refusal(&e, typed, "desk"),
                    trust::access_error_message(&e),
                )
            };
            let (typed, sentence) = said(RejectReason::PairAgain, true);
            assert_ne!(typed, sentence);
            assert!(typed.contains("ML-DSA-87 fingerprint of desk"), "{typed}");
            assert!(typed.contains("punktfunk pair desk"), "{typed}");
            for (reason, typed) in [
                (RejectReason::PairAgain, false),
                (RejectReason::HostNeedsUpdate, true),
            ] {
                let (said, sentence) = said(reason, typed);
                assert_eq!(said, sentence);
            }
        }

        fn argv(v: &[&str]) -> Vec<String> {
            v.iter().map(|s| s.to_string()).collect()
        }

        /// Flags and their values never masquerade as the verb's subject — the bug that makes
        /// `launch --preset Work desk` reach for a host called "Work".
        #[test]
        fn positional_skips_flags_and_their_values() {
            assert_eq!(
                positional(&argv(&["desk", "--game", "steam:570"]), 0),
                Some("desk".into())
            );
            for flag in ["--preset", "--profile"] {
                assert_eq!(
                    positional(&argv(&[flag, "Work", "desk"]), 0),
                    Some("desk".into())
                );
            }
            assert_eq!(
                positional(&argv(&["--exec", "desk"]), 0),
                Some("desk".into()),
                "a valueless flag must not swallow the subject"
            );
            assert_eq!(
                positional(&argv(&["add", "10.0.0.1"]), 1),
                Some("10.0.0.1".into())
            );
            assert_eq!(positional(&argv(&["--json"]), 0), None);
            // `--pin -` (the PIN comes down stdin, never argv): the lone dash is that flag's
            // VALUE, not the host to pair with.
            assert_eq!(
                positional(&argv(&["--pin", "-", "desk"]), 0),
                Some("desk".into())
            );
            assert_eq!(
                value(&argv(&["desk", "--pin", "-"]), "--pin"),
                Some("-".into())
            );
        }

        #[test]
        fn host_port_splitting() {
            assert_eq!(split_host_port("desk"), ("desk".into(), 9777));
            assert_eq!(split_host_port("desk:1234"), ("desk".into(), 1234));
            // Not a port: keep the whole thing as the address rather than inventing one.
            assert_eq!(split_host_port("desk:nope"), ("desk:nope".into(), 9777));
        }

        /// Each verb listed here documents itself — a USAGE line without a help entry is a
        /// promise `help <verb>` breaks. The overview and each entry must also name the verb.
        #[test]
        fn every_usage_verb_has_help() {
            for verb in [
                "discover",
                "pair",
                "join",
                "hosts",
                "default-host",
                "wake",
                "library",
                "actions",
                "screen",
                "launch",
                "open",
                "reachable",
                "speed-test",
                "network-check",
                "presets",
                "reset",
            ] {
                let h = verb_help(verb).unwrap_or_else(|| panic!("no help for {verb}"));
                assert!(
                    h.starts_with(&format!("punktfunk {verb}")),
                    "help for {verb} must lead with its own invocation"
                );
                assert!(USAGE.contains(verb), "USAGE must advertise {verb}");
            }
            assert!(verb_help("bogus").is_none());
        }

        /// `KnownHosts::add` files a second pin beside the first, so the help says that and
        /// does not claim a refusal.
        #[test]
        fn hosts_help_says_a_second_fingerprint_is_a_second_host() {
            let h = verb_help("hosts").expect("hosts help");
            let h = h.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(!h.contains("refused, exit 3"));
            assert!(h.contains("kept as a second host"));
        }

        #[test]
        fn value_reads_the_argument_after_its_flag() {
            let a = argv(&["--game", "steam:570", "--exec"]);
            assert_eq!(value(&a, "--game"), Some("steam:570".into()));
            assert_eq!(value(&a, "--preset"), None);
            // A flag followed by another flag has no value.
            assert_eq!(value(&argv(&["--preset", "--exec"]), "--preset"), None);
            assert!(has(&a, "--exec"));
        }

        /// `--as` and `--pick` take a value, so it is never read as the host.
        #[test]
        fn a_profile_flag_is_not_the_host() {
            let a = argv(&["--take-over", "couch"]);
            assert_eq!(positional(&a, 0).as_deref(), Some("couch"));
            let a = argv(&["--as", "kid", "couch", "--game", "steam:570"]);
            assert_eq!(positional(&a, 0).as_deref(), Some("couch"));
            assert_eq!(value(&a, "--as").as_deref(), Some("kid"));
            assert_eq!(positional(&argv(&["--pick", "Kid"]), 0), None);
        }

        /// The Decky panel reads these two keys, and asks only where `take_over` is there.
        #[test]
        fn a_profile_object_asks_only_where_the_app_would() {
            let row = |seat: serde_json::Value| -> ListedProfile {
                let row = serde_json::json!({"id": "kid", "display_name": "Kid", "seat": seat});
                serde_json::from_value(row).unwrap()
            };
            let used = row(serde_json::json!({"state": "occupied", "occupant": "iPad",
                "in_use": {"by": "device", "last_used_s": 720, "may_take": true}}));
            let v = profile_json(&used, None);
            assert_eq!(v["note"], "In use by iPad");
            assert_eq!(v["last_used"], "Last used 12 min ago");
            assert_eq!(
                v["take_over"],
                "iPad is playing as Kid. The game keeps running and moves to this device."
            );
            let free = profile_json(&row(serde_json::json!({"state": "ready"})), None);
            let keys = free.as_object().unwrap();
            assert!(!keys.contains_key("take_over") && !keys.contains_key("last_used"));
        }

        #[test]
        fn a_picture_url_names_what_the_bytes_are() {
            assert_eq!(
                picture_url(&[0x89, b'P', b'N', b'G']),
                "data:image/png;base64,iVBORw=="
            );
            assert_eq!(
                picture_url(&[0xff, 0xd8, 0xff]),
                "data:image/jpeg;base64,/9j/"
            );
            assert_eq!(picture_url(b"RIFF"), "data:image/webp;base64,UklGRg==");
        }

        fn saved(paired: bool) -> KnownHost {
            KnownHost {
                name: "Desk".into(),
                addr: "10.0.0.5".into(),
                port: 9777,
                paired,
                ..Default::default()
            }
        }

        /// Paired or trusted, and online, offline or not probed: all six lines.
        #[test]
        fn a_host_line_names_its_pairing_and_whether_it_answered() {
            for (paired, online, want) in [
                (true, None, "Desk\t10.0.0.5:9777\tpaired\t-"),
                (true, Some(true), "Desk\t10.0.0.5:9777\tpaired\tonline"),
                (true, Some(false), "Desk\t10.0.0.5:9777\tpaired\toffline"),
                (false, None, "Desk\t10.0.0.5:9777\ttrusted\t-"),
                (false, Some(true), "Desk\t10.0.0.5:9777\ttrusted\tonline"),
                (false, Some(false), "Desk\t10.0.0.5:9777\ttrusted\toffline"),
            ] {
                assert_eq!(host_line(&saved(paired), online), want);
            }
        }

        /// A binding to a preset that is gone lists as `null`, not as an error, a probe
        /// answer lands in `online`, and a host never found at loopback is not `local`.
        #[test]
        fn a_host_object_drops_a_preset_the_catalog_lost() {
            let mut h = saved(true);
            h.preset_id = Some("gone".into());
            h.pinned_presets = vec!["gone".into()];
            let v = host_json(&h, &PresetsFile::default(), Some(false));
            assert_eq!(v["preset"], serde_json::Value::Null);
            assert_eq!(v["profile"], serde_json::Value::Null);
            assert_eq!(v["pinned_presets"], serde_json::json!([]));
            assert_eq!(v["pinned_profiles"], serde_json::json!([]));
            assert_eq!(v["online"], false);
            assert_eq!(v["local"], false);
        }

        fn say(
            added: Result<AddOutcome, &str>,
            saved: Result<(), &str>,
        ) -> Result<String, (String, u8)> {
            add_reply(
                added.map_err(str::to_string),
                saved.map_err(str::to_string),
                "10.0.0.5",
                9777,
            )
        }

        /// Every outcome of `hosts add` with a store that saved, and the two that fail.
        #[test]
        fn hosts_add_answers_each_outcome() {
            let moved = AddOutcome::Moved {
                from: "10.0.0.2:9777".into(),
            };
            for (added, want) in [
                (AddOutcome::Added, Ok("added 10.0.0.5:9777")),
                (AddOutcome::Pinned, Ok("updated 10.0.0.5:9777")),
                (AddOutcome::Edited, Ok("updated 10.0.0.5:9777")),
                (moved, Ok("moved 10.0.0.2:9777 to 10.0.0.5:9777")),
                (
                    AddOutcome::Unchanged,
                    Err(("10.0.0.5:9777 is already saved", OK)),
                ),
            ] {
                let got = say(Ok(added.clone()), Ok(()));
                let want = want
                    .map(str::to_string)
                    .map_err(|(line, code)| (line.to_string(), code));
                assert_eq!(got, want, "{added:?}");
            }
            assert_eq!(
                say(Err("empty host address"), Ok(())),
                Err(("empty host address".into(), UNRESOLVED))
            );
            // A write that failed after the edit: the edit did not land.
            assert_eq!(
                say(Ok(AddOutcome::Added), Err("disk full")),
                Err(("saving: disk full".into(), CONNECT_FAILED))
            );
            // No config directory: the store never opened, so "already saved" would be a lie.
            assert_eq!(
                say(Ok(AddOutcome::Unchanged), Err("HOME unset")),
                Err(("saving: HOME unset".into(), CONNECT_FAILED))
            );
        }

        fn leg(shape: LegShape, loss_pct: f32, socket_drops: Option<u64>) -> health::Leg {
            health::Leg {
                shape,
                outcome: ProbeOutcome {
                    loss_pct,
                    gap_p50_us: 1_000,
                    gap_p99_us: 3_500,
                    ..Default::default()
                },
                socket_drops,
            }
        }

        fn clean_round() -> CleanRound {
            CleanRound {
                rate_kbps: 400_000,
                loss_pct: 0.5,
                jitter_us: 2_500,
                reorders: 3,
                ..Default::default()
            }
        }

        /// A walled link, a clean round, a leg that lost at this socket and one that did not,
        /// and two findings.
        fn full_report() -> HealthReport {
            HealthReport {
                speed: health::SpeedReport {
                    ceiling_kbps: 800_000,
                    wall: true,
                    clean: Some(clean_round()),
                    blast: None,
                },
                legs: vec![
                    leg(LegShape::FrameBursts, 1.5, Some(12)),
                    leg(LegShape::Capped, 0.0, None),
                ],
                findings: vec![
                    health::Finding {
                        id: FindingId::ReceiveBuffer,
                        severity: health::Severity::Bad,
                        numbers: [12, 256, 0],
                    },
                    health::Finding {
                        id: FindingId::Wifi,
                        severity: health::Severity::Note,
                        numbers: [0; 3],
                    },
                ],
                ..Default::default()
            }
        }

        #[test]
        fn network_lines_walk_the_report_in_order() {
            assert_eq!(
                network_lines(&full_report()),
                [
                    "Link carries 800 Mbit/s.",
                    "At 400 Mbit/s: 0.5 % loss, 2.5 ms jitter.",
                    "bursts: 1.5 % loss, 12 dropped at this socket",
                    "capped: 0.0 % loss",
                    "- loss in this device's receive buffer",
                    "- this device is on Wi-Fi",
                ]
            );
        }

        /// No wall is a floor ("at least"). With no clean round nothing was measured, so the
        /// check says that, with or without findings; only a measured link is "Nothing to fix.".
        #[test]
        fn network_lines_for_a_floor_with_nothing_found() {
            let unmeasured = "No clean round completed, so loss and jitter weren't measured. \
                              Run it again while the host is idle.";
            let mut floor = HealthReport::default();
            floor.speed.ceiling_kbps = 95_400;
            let mut wifi = floor.clone();
            wifi.findings.push(health::Finding {
                id: FindingId::Wifi,
                severity: health::Severity::Note,
                numbers: [0; 3],
            });
            let mut clean = floor.clone();
            clean.speed.clean = Some(clean_round());
            for (r, want) in [
                (floor, vec!["Link carries at least 95 Mbit/s.", unmeasured]),
                (
                    wifi,
                    vec![
                        "Link carries at least 95 Mbit/s.",
                        unmeasured,
                        "- this device is on Wi-Fi",
                    ],
                ),
                (
                    clean,
                    vec![
                        "Link carries at least 95 Mbit/s.",
                        "At 400 Mbit/s: 0.5 % loss, 2.5 ms jitter.",
                        "Nothing to fix.",
                    ],
                ),
            ] {
                assert_eq!(network_lines(&r), want);
            }
        }

        #[test]
        fn network_json_carries_every_figure() {
            let mut r = full_report();
            r.client.link.kind = 2;
            r.client.link.mbps = 866;
            r.client.rcvbuf_kb = 256;
            r.host.iface_kind = 1;
            r.host.link_mbps = 2500;
            r.host.sndbuf_kb = 4096;
            r.slow = Some(ProbeOutcome {
                loss_pct: 0.5,
                gap_p50_us: 2_000,
                gap_p99_us: 22_000,
                ..Default::default()
            });
            assert_eq!(
                network_json(&r),
                serde_json::json!({
                    "ceiling_mbps": 800.0,
                    "wall": true,
                    "clean": {
                        "rate_mbps": 400.0,
                        "loss_pct": 0.5,
                        "jitter_ms": 2.5,
                        "reorders": 3,
                    },
                    "client": {"iface_kind": 2, "link_mbps": 866, "rcvbuf_kb": 256},
                    "host": {"iface_kind": 1, "link_mbps": 2500, "sndbuf_kb": 4096},
                    "legs": [
                        {"shape": "bursts", "loss_pct": 1.5, "jitter_ms": 2.5, "socket_drops": 12},
                        {"shape": "capped", "loss_pct": 0.0, "jitter_ms": 2.5, "socket_drops": null},
                    ],
                    "slow": {"loss_pct": 0.5, "jitter_ms": 20.0},
                    "findings": [
                        {
                            "id": 3,
                            "label": "loss in this device's receive buffer",
                            "severity": 2,
                            "numbers": [12, 256, 0],
                        },
                        {
                            "id": 7,
                            "label": "this device is on Wi-Fi",
                            "severity": 0,
                            "numbers": [0, 0, 0],
                        },
                    ],
                })
            );
        }

        #[test]
        fn a_join_that_ends_names_how() {
            use punktfunk_core::{error::InviteError, PunktfunkError};
            let gone = PunktfunkError::Invite(InviteError::Gone);
            let failure = PairFailure::new(&gone, trust::access_error_message(&gone));
            let want = r#"{"kind":"invite-gone","ok":false,"reject":null}"#;
            assert_eq!(failure.json(), want);
            assert!(failure.msg.contains("may be off"));
        }

        /// The refusals a script branches on, and a link that names a host.
        #[test]
        fn join_takes_an_invite_link_alone() {
            let known = KnownHosts::default();
            let kind = |link: &str| invited(link, &known).map(|h| h.name).map_err(|e| e.1);
            let pq = "b1".repeat(32);
            let link =
                format!("punktfunk://invite/0123456789abcdefghjkmnpqrstvwxyz?server=a.example&pq={pq}&name=Desk");
            assert_eq!(kind(&link), Ok("Desk".into()));
            assert_eq!(kind(&link[..link.len() - 40]), Err("incomplete-invite"));
            let web = link.replace("punktfunk://invite/", "https://punktfunk.unom.io/invite#");
            assert_eq!(kind(&web), Ok("Desk".into()));
            assert_eq!(kind("punktfunk://connect/desk"), Err("not-an-invite"));
        }

        /// `pair --json` names the kind of failure and the host's refusal by its token, never by
        /// prose; a failure the host did not send carries `null`.
        #[test]
        fn pair_json_carries_the_kind_and_the_reject_token() {
            use punktfunk_core::reject::RejectReason;
            use punktfunk_core::PunktfunkError;
            let json = |err: PunktfunkError| {
                let failure = PairFailure::new(&err, String::new());
                serde_json::from_str::<serde_json::Value>(&pair_json(
                    "10.0.0.5",
                    9777,
                    &Err(failure),
                ))
                .expect("one JSON object")
            };
            let refused = json(PunktfunkError::Rejected(
                RejectReason::PairingNotArmed,
                Default::default(),
            ));
            assert_eq!(
                refused,
                serde_json::json!({"ok": false, "kind": "rejected", "reject": "not-armed"})
            );
            let wrong_pin = json(PunktfunkError::Crypto);
            assert_eq!(
                wrong_pin,
                serde_json::json!({"ok": false, "kind": "crypto", "reject": null})
            );
            let silent = json(PunktfunkError::Timeout);
            assert_eq!(silent["kind"], "timeout");
        }

        /// A host without a ramp reports no clean round and no slow round: both `null`.
        #[test]
        fn network_json_without_a_clean_round_has_nulls() {
            let v = network_json(&HealthReport::default());
            assert_eq!(v["clean"], serde_json::Value::Null);
            assert_eq!(v["slow"], serde_json::Value::Null);
            assert_eq!(v["legs"], serde_json::json!([]));
            assert_eq!(v["wall"], false);
        }

        /// A desk host's answer: two roles offered, this device on the second screen, and three
        /// monitors, one free, one streamed by another device, one off.
        fn desk(extra: serde_json::Value) -> Targets {
            let mut v = serde_json::json!({
                "host_default": "own",
                "targets": [
                    {"id": "own", "label": "Own screen"},
                    {"id": "HDMI-A-1", "label": "LG TV", "connector": "HDMI-A-1",
                     "mode": "3840x2160@60"},
                    {"id": "DP-1", "label": "Dell", "in_use_by": "Deck", "enabled": false},
                    {"id": "DP-2", "label": "DP-2", "enabled": false},
                ],
                "role": {"yours": "second", "host_default": "only", "offered": ["only", "second"]},
            });
            v.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            serde_json::from_value(v).unwrap()
        }

        const COUCH: Option<BoundPreset> = Some(BoundPreset {
            name: "Couch",
            host_screen: "only",
        });

        /// The plugin words every row itself: roles by id, a monitor by the host's label, the
        /// first monitor heading its group, and why one is greyed as data.
        #[test]
        fn screen_json_carries_rows_as_data() {
            let v = screen_json(&desk(serde_json::json!({})), None);
            let rows = v["rows"].as_array().unwrap();
            let ids: Vec<&str> = rows.iter().map(|r| r["id"].as_str().unwrap()).collect();
            assert_eq!(ids, ["only", "second", "HDMI-A-1", "DP-1", "DP-2"]);
            assert_eq!(
                rows[1],
                serde_json::json!({
                    "kind": "role", "id": "second", "label": null, "detail": "",
                    "header": false, "checked": true, "pickable": true,
                    "in_use_by": null, "off": false,
                })
            );
            assert_eq!(rows[2]["label"], "LG TV");
            assert_eq!(rows[2]["detail"], "HDMI-A-1 \u{b7} 3840x2160@60");
            assert_eq!(rows[2]["header"], true);
            assert_eq!(rows[3]["in_use_by"], "Deck");
            assert_eq!(
                rows[3]["off"], false,
                "a taken head says who, not that it is off"
            );
            assert_eq!(rows[4]["off"], true);
            assert_eq!(rows[4]["pickable"], false);
            assert_eq!(v["note"], serde_json::Value::Null);
            assert_eq!(v["preset"], serde_json::Value::Null);
            assert_eq!(v["may_choose"], true);
        }

        /// `outcome` is the id a plugin words; `reason` is the cause alone, and a control
        /// character in it never reaches the plugin's toast.
        #[test]
        fn outcome_json_carries_an_id_and_a_clean_reason() {
            let v = outcome_json("failed", Some("the host\u{1b} refused it (409)"));
            assert_eq!(v["outcome"], "failed");
            assert_eq!(v["reason"], "the host refused it (409)");
            assert_eq!(
                outcome_json("sent", None)["reason"],
                serde_json::Value::Null
            );
        }

        /// `note` names who decides as a code, in the order the card says it.
        #[test]
        fn screen_json_names_who_decides() {
            let locked = desk(serde_json::json!({"locked": true, "may_choose": false}));
            assert_eq!(screen_json(&locked, COUCH)["note"], "locked");
            let held = desk(serde_json::json!({"may_choose": false}));
            let v = screen_json(&held, COUCH);
            assert_eq!(v["note"], "host_decides");
            assert_eq!(v["preset"], serde_json::Value::Null);
            assert_eq!(v["may_choose"], false);
            let v = screen_json(&desk(serde_json::json!({})), COUCH);
            assert_eq!(v["note"], "preset");
            assert_eq!(v["preset"], "Couch");
            assert_eq!(v["rows"].as_array().unwrap().len(), 1);
            assert_eq!(v["rows"][0]["id"], "only");
            assert_eq!(v["rows"][0]["pickable"], false);
        }

        /// A pickable row writes its pair; the checked one, a busy monitor, a missing row and a
        /// host that decides are refused with a sentence.
        #[test]
        fn screen_pick_refuses_what_cannot_change() {
            let t = desk(serde_json::json!({}));
            let (pick, label) = screen_pick(&t, None, "only").unwrap();
            assert_eq!(label, "Only screen");
            assert_eq!(pick.topology.as_deref(), Some("exclusive"));
            let (pick, _) = screen_pick(&t, None, "HDMI-A-1").unwrap();
            assert_eq!(
                pick.screen,
                display_targets::DisplayTarget::Monitor("HDMI-A-1".into())
            );
            assert_eq!(
                screen_pick(&t, None, "second").unwrap_err(),
                (CONNECT_FAILED, "Second screen is already picked".into())
            );
            assert_eq!(
                screen_pick(&t, None, "DP-1").unwrap_err(),
                (
                    CONNECT_FAILED,
                    "Dell can't be picked now \u{2014} Streamed by Deck".into()
                )
            );
            assert_eq!(screen_pick(&t, None, "main").unwrap_err().0, UNRESOLVED);
            let decided = "Set by the preset Couch".to_string();
            assert_eq!(
                screen_pick(&t, COUCH, "second").unwrap_err(),
                (CONNECT_FAILED, decided)
            );
            let held = desk(serde_json::json!({"may_choose": false}));
            let note = "Only the host's owner can change the screen for this device.".to_string();
            assert_eq!(
                screen_pick(&held, None, "only").unwrap_err(),
                (CONNECT_FAILED, note)
            );
        }

        /// The text form marks the checked row and ends on the note.
        #[test]
        fn screen_lines_end_on_the_note() {
            let held = desk(serde_json::json!({"may_choose": false}));
            assert_eq!(
                screen_lines(&held, None),
                [
                    "second\tSecond screen\t\tOne more screen beside the host's monitors.\t*",
                    "Only the host's owner can change the screen for this device.",
                ]
            );
        }

        /// Terminal unlock skips invite and address-less hosts, normalizes profile names to ids,
        /// falls back to host address when the label is empty, and propagates cancel.
        #[test]
        fn terminal_unlock_skips_invites_normalizes_id_and_handles_cancel() {
            use pf_client_core::profiles::{ListedProfile, UnlockNeed};
            use pf_client_core::unlock_prompt::PromptOutcome;

            let fp = "ab".repeat(32);
            let mut host = KnownHost {
                name: String::new(),
                addr: "192.168.1.50".into(),
                port: 9777,
                fp_hex: fp.clone(),
                paired: true,
                ..Default::default()
            };
            let make_plan = |h: &KnownHost, profile: Option<&str>| {
                let mut plan = orchestrate::ConnectPlan::resolve(
                    h,
                    None,
                    None,
                    &PresetsFile::default(),
                    &Settings::default(),
                );
                plan.play_as(profile.map(str::to_string));
                plan
            };
            let listed = |unlock: UnlockNeed| {
                vec![ListedProfile {
                    id: "0123456789ab".into(),
                    display_name: "Alice".into(),
                    accent: None,
                    avatar: None,
                    owner: false,
                    seat: None,
                    legacy_seat: false,
                    unlock,
                    person: true,
                }]
            };

            // Invite hosts skip enumeration completely.
            host.invite = Some(Box::new(trust::HostInvite {
                server: "invite.example:443".into(),
                code: [1; 20],
                pq: [2; 32],
                rejoin: None,
                ended: false,
            }));
            let mut inv_plan = make_plan(&host, Some("Alice"));
            let out = resolve_terminal_unlock_with(
                &mut inv_plan,
                &fp,
                |_, _, _, _| panic!("invite host must not fetch_enumerate"),
                |_, _, _| panic!("invite host must not prompt"),
            );
            assert!(matches!(out, TerminalUnlock::Use(None)));

            // Address-only host normalizes display name -> id and passes profile + addr labels.
            host.invite = None;
            let mut plan = make_plan(&host, Some("Alice"));
            let out = resolve_terminal_unlock_with(
                &mut plan,
                &fp,
                |_, _, _, _| Some(listed(UnlockNeed::Password)),
                |need, profile, label| {
                    assert_eq!(need, UnlockNeed::Password);
                    assert_eq!(profile, "Alice");
                    assert_eq!(label, "192.168.1.50");
                    PromptOutcome::Unlocked(
                        pf_client_core::unlock::prompt_unlock(
                            punktfunk_core::quic::v2::msg::Zeroizing::new(b"secret".to_vec()),
                            false,
                            None,
                        )
                        .unwrap(),
                    )
                },
            );
            assert_eq!(plan.profile.as_deref(), Some("0123456789ab"));
            let TerminalUnlock::Use(Some(unlock)) = out else {
                panic!("expected Unlocked");
            };
            assert_eq!(&unlock.secret[..], b"secret");

            // Unlocked profile normalizes id without prompting.
            let mut open_plan = make_plan(&host, Some("Alice"));
            let out = resolve_terminal_unlock_with(
                &mut open_plan,
                &fp,
                |_, _, _, _| Some(listed(UnlockNeed::None)),
                |_, _, _| panic!("unlocked profile must not prompt"),
            );
            assert_eq!(open_plan.profile.as_deref(), Some("0123456789ab"));
            assert!(matches!(out, TerminalUnlock::Use(None)));

            // Cancel and Exhausted propagate distinctly.
            let mut cancel_plan = make_plan(&host, Some("Alice"));
            let out = resolve_terminal_unlock_with(
                &mut cancel_plan,
                &fp,
                |_, _, _, _| Some(listed(UnlockNeed::Pin)),
                |_, _, _| PromptOutcome::Cancelled,
            );
            assert!(matches!(out, TerminalUnlock::Cancelled));

            let mut exhausted_plan = make_plan(&host, Some("Alice"));
            let out = resolve_terminal_unlock_with(
                &mut exhausted_plan,
                &fp,
                |_, _, _, _| Some(listed(UnlockNeed::Pin)),
                |_, _, _| PromptOutcome::Exhausted,
            );
            assert!(matches!(out, TerminalUnlock::Exhausted));
        }

        /// `run_plan_session` calls the unlock prompt before spawning, uses
        /// `unlock::starting_line` for `AwaitingApproval` when carrying an unlock (and the
        /// operator-approval line otherwise), exits 0 on cancel, and exits non-zero when invalid
        /// entries are exhausted.
        #[test]
        fn run_plan_session_routes_unlock_pending_cancel_and_exhausted() {
            let fp = "ab".repeat(32);
            let host = KnownHost {
                id: Some("1".into()),
                name: "Living Room".into(),
                addr: "192.168.1.50".into(),
                port: 9777,
                fp_hex: fp.clone(),
                paired: true,
                ..Default::default()
            };
            let make_plan = || {
                orchestrate::ConnectPlan::resolve(
                    &host,
                    None,
                    None,
                    &PresetsFile::default(),
                    &Settings::default(),
                )
            };
            let unlock = || {
                pf_client_core::unlock::prompt_unlock(
                    punktfunk_core::quic::v2::msg::Zeroizing::new(b"pw".to_vec()),
                    false,
                    None,
                )
                .unwrap()
            };

            // With an unlock: AwaitingApproval says "Starting your desktop on …", not approval.
            let mut lines = Vec::new();
            let mut got_unlock = false;
            let code = run_plan_session(
                make_plan(),
                &fp,
                false,
                |_, _| TerminalUnlock::Use(Some(unlock())),
                |_, u, mut on_ev| {
                    got_unlock = u.is_some();
                    on_ev(SessionEvent::AwaitingApproval("1234".into()));
                    on_ev(SessionEvent::Ready);
                    on_ev(SessionEvent::Exited(0));
                    Ok(orchestrate::CancelHandle::default())
                },
                |line| lines.push(line.to_string()),
            );
            assert_eq!(code, OK);
            assert!(got_unlock);
            assert_eq!(
                lines[0],
                pf_client_core::unlock::starting_line("Living Room")
            );
            assert!(
                !lines.iter().any(|l| l.contains("approval")),
                "must not claim operator approval when unlocking: {lines:?}"
            );

            // Without an unlock: AwaitingApproval still prints the operator-approval line.
            let mut lines = Vec::new();
            let code = run_plan_session(
                make_plan(),
                &fp,
                false,
                |_, _| TerminalUnlock::Use(None),
                |_, u, mut on_ev| {
                    assert!(u.is_none());
                    on_ev(SessionEvent::AwaitingApproval("1234".into()));
                    on_ev(SessionEvent::Exited(0));
                    Ok(orchestrate::CancelHandle::default())
                },
                |line| lines.push(line.to_string()),
            );
            assert_eq!(code, OK);
            assert_eq!(lines[0], "waiting for approval — device code: 1234");

            // Cancel exits 0 without spawning.
            let mut lines = Vec::new();
            let code = run_plan_session(
                make_plan(),
                &fp,
                false,
                |_, _| TerminalUnlock::Cancelled,
                |_, _, _| panic!("cancel must not spawn session"),
                |line| lines.push(line.to_string()),
            );
            assert_eq!(code, OK);
            assert_eq!(lines, ["cancelled"]);

            // Three invalid entries exit non-zero without spawning.
            let mut lines = Vec::new();
            let code = run_plan_session(
                make_plan(),
                &fp,
                false,
                |_, _| TerminalUnlock::Exhausted,
                |_, _, _| panic!("exhausted must not spawn session"),
                |line| lines.push(line.to_string()),
            );
            assert_eq!(code, CONNECT_FAILED);
            assert!(lines.is_empty());
        }
    }
}

#[cfg(any(target_os = "linux", windows))]
fn main() -> std::process::ExitCode {
    punktfunk_core::tls::install_default_provider();
    // Logs to stderr; stdout is the machine interface (TSV/JSON), exactly like the session
    // binary's contract.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()),
        )
        .init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::ExitCode::from(cli::run(args))
}

/// Keeps `cargo build --workspace` green on macOS, where the client is clients/apple.
#[cfg(not(any(target_os = "linux", windows)))]
fn main() {
    eprintln!("punktfunk runs on Linux and Windows — the macOS client lives in clients/apple");
    std::process::exit(2);
}
