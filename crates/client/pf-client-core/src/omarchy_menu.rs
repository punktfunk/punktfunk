//! Punktfunk rows in the Omarchy menu (Super+Space).
//!
//! One managed block in `~/.config/omarchy/extensions/omarchy-menu.jsonc`: a
//! `punktfunk` submenu, Open, couch console, and a connect (and wake) row per
//! saved host. The client owns the `"punktfunk"` root id; the host tool's rows sit
//! under `"punktfunk-host"`.
//!
//! The menu cannot generate rows (`provider` is a map baked into the shell),
//! so rows are static. [`sync_if_enabled`] rewrites the block from the
//! known-hosts store; every write of that store calls it.
//!
//! Opt-in: nothing is written until the preferences switch or
//! `punktfunk-client --omarchy-menu on`. `off` removes only our block.
//! The file is one document — a parse error drops every row the user owns —
//! so edits validate on a copy and an unparsable file is left alone. Same
//! traps as `packaging/linux/omarchy/punktfunk-omarchy`'s `setup_menu`.

use crate::trust::KnownHosts;
use std::path::{Path, PathBuf};

const BEGIN: &str =
    "// >>> punktfunk-client (managed by punktfunk-client --omarchy-menu — do not edit between these markers)";
const END: &str = "// <<< punktfunk-client";

fn menu_path() -> Option<PathBuf> {
    Some(
        crate::paths::xdg_home("XDG_CONFIG_HOME", ".config")?
            .join("omarchy/extensions/omarchy-menu.jsonc"),
    )
}

/// Consent bit `sync_if_enabled` keys off: our block is already in the file.
pub fn enabled() -> bool {
    menu_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .is_some_and(|t| t.lines().any(|l| is_marker(l, BEGIN)))
}

/// A marker is a whole line. A row's line can hold a marker's text inside a host's name, and
/// never matches.
fn is_marker(line: &str, marker: &str) -> bool {
    line.trim() == marker
}

pub fn enable() -> Result<(), String> {
    let p = menu_path().ok_or("no home directory")?;
    write_rows(&p, Some(&rows_for(&KnownHosts::load())))
}

/// Remove our block only; the rest of the file is untouched.
pub fn disable() -> Result<(), String> {
    let Some(p) = menu_path() else { return Ok(()) };
    if !p.exists() {
        return Ok(());
    }
    write_rows(&p, None)
}

/// Quiet form every known-hosts write calls, if the operator opted in.
pub fn sync_if_enabled() {
    if !enabled() {
        return;
    }
    if let Err(e) = enable() {
        tracing::warn!("omarchy menu sync: {e}");
    }
}

/// Replace our block with `rows` (`None` removes it). Validate the copy before
/// and after: an unparsable file, or a bad edit, is not written.
fn write_rows(path: &Path, rows: Option<&str>) -> Result<(), String> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => "{\n}\n".to_string(),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    if !jsonc_valid(&text) {
        return Err(format!(
            "{} does not parse as JSONC — fix it, then re-run",
            path.display()
        ));
    }
    let stripped = strip_block(&text);
    let next = match rows {
        Some(r) => insert_block(&stripped, r)
            .ok_or_else(|| format!("no closing brace in {}", path.display()))?,
        None => stripped,
    };
    if !jsonc_valid(&next) {
        return Err("the edit would not have parsed — your file is untouched".to_string());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    crate::trust::write_atomic(path, next.as_bytes()).map_err(|e| e.to_string())?;
    refresh();
    Ok(())
}

/// Best-effort repaint. A failed spawn is not an error: the file is truth. A thread
/// reaps the child: every known-hosts save lands here, and a dropped `Child` is a zombie.
fn refresh() {
    let mut cmd = std::process::Command::new("omarchy-menu");
    // A process started outside an Omarchy shell or the uwsm session (`ssh host cmd`)
    // may lack OMARCHY_PATH, and `omarchy-shell` exits without it. Seed the packaged default.
    if std::env::var_os("OMARCHY_PATH").is_none() {
        cmd.env("OMARCHY_PATH", "/usr/share/omarchy");
    }
    if let Ok(mut child) = cmd
        .arg("refresh")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        std::thread::spawn(move || child.wait());
    }
}

/// `text` without our block: the lines from a [`BEGIN`] line through the next [`END`] line.
fn strip_block(text: &str) -> String {
    let mut out = Vec::new();
    let mut skip = false;
    for l in text.lines() {
        if is_marker(l, BEGIN) {
            skip = true;
        }
        if skip {
            if is_marker(l, END) {
                skip = false;
            }
            continue;
        }
        out.push(l);
    }
    let mut s = out.join("\n");
    if text.ends_with('\n') {
        s.push('\n');
    }
    s
}

/// Insert before the document's last `}`. Same rule as the host tool.
fn insert_block(text: &str, rows: &str) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    let close = lines.iter().rposition(|l| l.trim() == "}")?;
    let mut out: Vec<&str> = lines[..close].to_vec();
    out.push(BEGIN);
    let rows = rows.trim_end();
    out.extend(rows.lines());
    out.push(END);
    out.extend(&lines[close..]);
    let mut s = out.join("\n");
    s.push('\n');
    Some(s)
}

fn jsonc_valid(text: &str) -> bool {
    jsonc_parse(text).is_some()
}

/// Strip `//` comments and trailing commas, then `serde_json`. String-aware:
/// `//` inside a string is data (actions carry URLs). Byte scan: delimiters
/// are ASCII, so multi-byte glyphs pass through.
fn jsonc_parse(text: &str) -> Option<serde_json::Value> {
    let b = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    let mut in_str = false;
    // Hold a comma until the next significant byte: drop it if that byte closes
    // a scope, else emit. Comments and whitespace between fall out for free.
    let mut held_comma = false;
    while i < b.len() {
        let c = b[i];
        if in_str {
            out.push(c);
            if c == b'\\' {
                if let Some(&n) = b.get(i + 1) {
                    out.push(n);
                    i += 2;
                    continue;
                }
            } else if c == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match c {
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b',' => {
                if held_comma {
                    out.push(b',');
                }
                held_comma = true;
                i += 1;
            }
            b'}' | b']' => {
                held_comma = false;
                out.push(c);
                i += 1;
            }
            _ => {
                if !c.is_ascii_whitespace() && held_comma {
                    out.push(b',');
                    held_comma = false;
                }
                if c == b'"' {
                    in_str = true;
                }
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
}

fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let s = out.trim_matches('-').to_string();
    if s.is_empty() {
        "host".to_string()
    } else {
        s
    }
}

/// One argument for the shell the menu runs an action in: inside single quotes only `'` is
/// special, so each one closes the quote, writes `\'` and opens it again.
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Store values go through JSON escaping, and an address in an action through [`sh_quote`]:
/// a host may be named `"};evil` or addressed `x';evil`.
fn rows_for(known: &KnownHosts) -> String {
    let j = |s: &str| serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into());
    let mut out = String::new();
    // Client root. Host rows live under `punktfunk-host` — do not merge connect
    // and administer into one submenu.
    out.push_str(
        "  \"punktfunk\": {\"icon\":\"\u{f0379}\",\"label\":\"Punktfunk\",\"aliases\":[\"stream\",\"connect\"]},\n",
    );
    out.push_str(
        "  \"punktfunk.app\": {\"icon\":\"\u{f003b}\",\"label\":\"Open Punktfunk\",\"description\":\"Hosts, pairing, settings\",\"action\":\"uwsm-app -- punktfunk-client\"},\n",
    );
    out.push_str(
        "  \"punktfunk.couch\": {\"icon\":\"\u{f0eb5}\",\"label\":\"Game console\",\"description\":\"The couch UI — library, hosts, pairing\",\"action\":\"uwsm-app -- punktfunk-client --browse\"},\n",
    );
    // A row dials an address, which a host only ever joined through an invite has none of.
    let dialed = |h: &&crate::trust::KnownHost| !h.addr.is_empty();
    let mut hosts: Vec<_> = known.hosts.iter().filter(dialed).collect();
    hosts.sort_by_key(|h| std::cmp::Reverse(h.last_used.unwrap_or(0)));
    let mut taken = std::collections::HashSet::new();
    for h in hosts {
        let mut id = slug(if h.name.is_empty() { &h.addr } else { &h.name });
        while !taken.insert(id.clone()) {
            id.push('-');
        }
        let label = if h.name.is_empty() { &h.addr } else { &h.name };
        let target = punktfunk_core::client::join_host_port(&h.addr, h.port);
        out.push_str(&format!(
            "  \"punktfunk.connect-{id}\": {{\"icon\":\"\u{f0318}\",\"label\":{},\"description\":{},\"aliases\":[\"connect\"],\"action\":{}}},\n",
            j(label),
            j(&format!("Connect and stream — {target}")),
            j(&format!(
                "uwsm-app -- punktfunk-client --connect {}",
                sh_quote(&target)
            )),
        ));
        // Wake row only when a MAC is known: a row that cannot work is worse than none.
        if !h.mac.is_empty() {
            out.push_str(&format!(
                "  \"punktfunk.wake-{id}\": {{\"icon\":\"\u{f0425}\",\"label\":{},\"description\":\"Send Wake-on-LAN\",\"action\":{}}},\n",
                j(&format!("Wake {label}")),
                j(&format!("punktfunk-client --wake {}", sh_quote(&target))),
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trust::KnownHost;

    fn host(name: &str, addr: &str, mac: bool) -> KnownHost {
        KnownHost {
            name: name.into(),
            addr: addr.into(),
            port: 9777,
            fp_hex: "ab".repeat(32),
            pq_pin: String::new(),
            pq_confirmed: false,
            paired: true,
            last_used: None,
            mac: if mac {
                vec!["aa:bb:cc:dd:ee:ff".into()]
            } else {
                vec![]
            },
            os: String::new(),
            mgmt_port: None,
            clipboard_sync: false,
            keep_addr: false,
            preset_id: None,
            pinned_presets: vec![],
            game_presets: Default::default(),
            id: None,
            prev_addrs: vec![],
            added_addrs: vec![],
            profile: None,
            advert_name: String::new(),
            invite: None,
        }
    }

    fn known(hosts: Vec<KnownHost>) -> KnownHosts {
        KnownHosts { hosts }
    }

    #[test]
    fn the_block_round_trips_and_leaves_the_users_rows_alone() {
        let theirs = "{\n  // a comment\n  \"personal.notes\": {\"label\":\"Notes\"},\n}\n";
        let with_ours = insert_block(
            &strip_block(theirs),
            &rows_for(&known(vec![host("Desk", "10.0.0.9", true)])),
        )
        .unwrap();
        assert!(jsonc_valid(&with_ours), "{with_ours}");
        assert!(with_ours.contains("personal.notes"), "their row survives");
        assert!(with_ours.contains("punktfunk.connect-desk"));
        assert!(with_ours.contains("punktfunk.wake-desk"));
        let v6 = rows_for(&known(vec![host("Lab", "fd00::5", false)]));
        assert!(v6.contains("--connect '[fd00::5]:"), "{v6}");
        // Idempotent: a second pass replaces, never stacks.
        let again = insert_block(&strip_block(&with_ours), &rows_for(&known(vec![]))).unwrap();
        assert_eq!(again.matches(BEGIN).count(), 1);
        assert!(
            !again.contains("punktfunk.connect-desk"),
            "the stale host is gone"
        );
        assert_eq!(strip_block(&again), theirs);
    }

    #[test]
    fn a_hostile_host_name_cannot_escape_the_row() {
        let spiky = "a\"b}c";
        let doc = insert_block(
            "{\n}\n",
            &rows_for(&known(vec![host(spiky, "10.0.0.9", false)])),
        )
        .unwrap();
        let v = jsonc_parse(&doc).expect("parses");
        assert_eq!(v["punktfunk.connect-a-b-c"]["label"].as_str(), Some(spiky));

        // `//` and a comma inside a string are data; the strip must not eat them.
        let commenty = "x // y, }";
        let doc = insert_block(
            "{\n}\n",
            &rows_for(&known(vec![host(commenty, "10.0.0.9", false)])),
        )
        .unwrap();
        let v = jsonc_parse(&doc).expect("a URL-ish name still parses");
        assert_eq!(v["punktfunk.connect-x-y"]["label"].as_str(), Some(commenty));
    }

    /// A name holding a marker's text stays inside its row: a rewrite replaces the block, and
    /// the file is the same after one write as after three.
    #[test]
    fn a_name_with_a_marker_cannot_split_the_block() {
        let theirs = "{\n  \"personal.notes\": {\"label\":\"Notes\"},\n}\n";
        let hosts = known(vec![
            host(&format!("x {END}"), "10.0.0.9", false),
            host(&format!("y {BEGIN}"), "10.0.0.8", false),
            host("Desk", "10.0.0.7", false),
        ]);
        let write = |text: &str| insert_block(&strip_block(text), &rows_for(&hosts)).unwrap();
        let once = write(theirs);
        assert!(jsonc_valid(&once), "{once}");
        assert_eq!(write(&write(&once)), once);
        assert_eq!(once.lines().filter(|l| is_marker(l, END)).count(), 1);
        assert_eq!(strip_block(&once), theirs);
    }

    /// The shell reads a hostile address back as the one argument it is.
    #[test]
    fn a_hostile_address_stays_one_shell_argument() {
        let addr = "x';echo pwned;'";
        let doc =
            insert_block("{\n}\n", &rows_for(&known(vec![host("Desk", addr, true)]))).unwrap();
        let v = jsonc_parse(&doc).expect("parses");
        for (row, flag) in [("connect-desk", "--connect "), ("wake-desk", "--wake ")] {
            let action = v[format!("punktfunk.{row}")]["action"].as_str().unwrap();
            let arg = action.split_once(flag).unwrap().1;
            let out = std::process::Command::new("sh")
                .args(["-c", &format!("printf %s {arg}")])
                .output()
                .unwrap();
            assert_eq!(String::from_utf8_lossy(&out.stdout), format!("{addr}:9777"));
        }
    }

    #[test]
    fn the_boxes_real_file_shapes_parse() {
        // URL inside an action, and a trailing comma separated from its brace by a comment.
        let real = concat!(
            "{\n",
            "  // header comment with an example: \"a\": {\"b\":1},\n",
            "  \"punktfunk.console\": {\"label\":\"Open console\",\"action\":\"sh -c 'omarchy-launch-webapp \\\"$(punktfunk-host ctl console-url || echo https://localhost:47992)\\\"'\"},\n",
            "  \"last\": {\"label\":\"x\"}, // trailing, then a comment\n",
            "}\n"
        );
        let v = jsonc_parse(real).expect("the deployed shapes are valid");
        assert!(
            v["punktfunk.console"]["action"]
                .as_str()
                .unwrap()
                .contains("https://localhost:47992"),
            "the URL survives as data"
        );
    }

    #[test]
    fn duplicate_names_and_empty_names_get_distinct_ids() {
        let rows = rows_for(&known(vec![
            host("Desk", "10.0.0.1", false),
            host("Desk", "10.0.0.2", false),
            host("", "10.0.0.3", false),
        ]));
        assert!(rows.contains("punktfunk.connect-desk\""));
        assert!(rows.contains("punktfunk.connect-desk-\""));
        assert!(rows.contains("punktfunk.connect-10-0-0-3\""));
    }

    #[test]
    fn an_unparsable_file_is_refused_not_repaired() {
        let dir = std::env::temp_dir().join(format!("pf-menu-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("omarchy-menu.jsonc");
        std::fs::write(&p, "{ this is not jsonc").unwrap();
        let before = std::fs::read_to_string(&p).unwrap();
        assert!(write_rows(&p, Some("  \"punktfunk\": {},\n")).is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), before, "untouched");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
