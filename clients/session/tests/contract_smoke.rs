//! Runs the REAL `punktfunk-session` binary and asserts it speaks the stdout contract.
//!
//! A build gate cannot tell which program sits behind the binary's name: any program can
//! compile cleanly under it. Only running it shows what it does, and whatever it does, it
//! must SAY so on stdout.
#![cfg(any(target_os = "linux", windows))]

use std::io::{Read as _, Write as _};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// A refused loopback connect writes `hello` first and one `error` line on stdout.
/// Presenter initialization may fail first on a headless runner, but either path satisfies
/// the same contract before the deadline.
#[test]
fn a_failing_connect_still_speaks_the_contract() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_punktfunk-session"))
        .args([
            "--connect",
            "127.0.0.1:1",
            "--fp",
            &"0".repeat(64),
            "--connect-timeout",
            "5",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn punktfunk-session");

    let mut stdout = child.stdout.take().expect("piped stdout");
    let reader = std::thread::spawn(move || {
        let mut buf = String::new();
        let _ = stdout.read_to_string(&mut buf);
        buf
    });

    // Generous bound: presenter init on a cold CI runner can be slow, but a healthy
    // binary answers in seconds. Only a hang (or a stub that inherited our stdout and
    // blocked) gets anywhere near it.
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        match child.try_wait().expect("wait on punktfunk-session") {
            Some(_) => break,
            None if Instant::now() > deadline => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("punktfunk-session neither exited nor spoke within 120 s");
            }
            None => std::thread::sleep(Duration::from_millis(200)),
        }
    }

    let out = reader.join().expect("stdout reader");
    let spoke = out.lines().map(str::trim).any(|l| {
        l.starts_with('{')
            && (l.contains("\"error\"") || l.contains("\"ready\"") || l.contains("\"ended\""))
    });
    assert!(
        spoke,
        "no stdout-contract line — the wrong program may be wearing this binary's name. \
         stdout was:\n{out}"
    );
    let first = out.lines().next().unwrap_or_default();
    assert!(
        first.starts_with(r#"{"hello":{"version":"#),
        "the first line is not hello: {first}"
    );
}

/// A torn secret in front of the control lines ends the session with `error`. No `rejected`
/// line sends its bytes back, as the listener would for a line it can't read.
#[test]
fn a_torn_secret_is_never_read_as_a_control_line() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_punktfunk-session"))
        .args(["--controller", "--connect", "127.0.0.1:1"])
        .args(["--unlock-stdin", "--ctl-stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn punktfunk-session");
    // A length over the bound, then what a leaked secret would look like.
    let torn = b"\xff\xff\xff\xffhunter2\n\"quit\"\n";
    let mut stdin = child.stdin.take().expect("piped stdin");
    stdin.write_all(torn).expect("write stdin");
    let out = child.wait_with_output().expect("wait on punktfunk-session");
    drop(stdin);
    let said = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(2), "{said}");
    let lines: Vec<&str> = said.lines().collect();
    assert_eq!(lines.len(), 2, "{said}");
    assert!(lines[0].starts_with(r#"{"hello":"#), "{said}");
    assert!(lines[1].starts_with(r#"{"error":"#), "{said}");
}
