//! `--as` from an interactive Linux terminal: asks for a profile's account password or PIN with
//! echo off, using the same localized wording and validation as the GUI sign-in sheet. Shared by
//! `punktfunk launch --as` (`clients/cli`) and `punktfunk-session --as` (`clients/session`).

use crate::profiles::UnlockNeed;
use punktfunk_core::quic::v2::msg::{ProfileUnlock, Zeroizing, UNLOCK_PASSWORD_MAX};
use std::io::{ErrorKind, Read, Write};

/// Tries before aborting the prompt without dialing.
const TRIES: usize = 3;

/// One byte past [`UNLOCK_PASSWORD_MAX`] so an oversized entry reaches the localized length check
/// without reallocating the wiping buffer.
const MAX_LINE: usize = UNLOCK_PASSWORD_MAX + 1;

/// Outcome of an interactive terminal unlock prompt.
#[derive(Debug)]
pub enum PromptOutcome {
    /// A validated unlock ready to send on the handshake (or over `--unlock-stdin`).
    Unlocked(ProfileUnlock),
    /// The user cancelled (Ctrl-C, Ctrl-D or EOF); the caller exits cleanly without dialing.
    Cancelled,
    /// Exhausted [`TRIES`] invalid entries; the caller exits non-zero without dialing.
    Exhausted,
    /// Prompting is unavailable here (see [`terminal_ready`]); the caller proceeds without an
    /// unlock.
    NoTerminal,
}

/// Whether a profile with `need` needs something typed here when no device key is held. Reuses
/// [`crate::unlock::before_dial`] so terminal and GUI stay on one policy.
pub fn asks(need: UnlockNeed) -> bool {
    matches!(
        crate::unlock::before_dial(need, false),
        crate::unlock::Gate::Prompt { .. }
    )
}

/// Whether `wanted` is already a minted 12-hex profile id.
pub fn is_minted_id(wanted: &str) -> bool {
    wanted.len() == 12 && wanted.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Whether resolving `--as` needs `/api/v1/profiles/enumerate`: always for a display name (to
/// resolve its id), and for a minted 12-hex id only when this process may prompt on a terminal
/// (keeping the zero-I/O fast path for GUI shells, Decky, `--unlock-stdin`, and non-Linux).
pub fn needs_lookup(wanted: &str, will_prompt: bool) -> bool {
    will_prompt || !is_minted_id(wanted)
}

/// Whether this process can prompt on its terminal: Linux, with both stdin and stderr attached
/// to a terminal (so `2>log` never blocks silently with echo disabled), and a person who can see
/// it. Under gamescope the terminal is behind the fullscreen picture, and a background job, such
/// as a tile of a Steam started with `steam &`, would be stopped for touching it.
pub fn terminal_ready() -> bool {
    #[cfg(target_os = "linux")]
    {
        use std::io::IsTerminal as _;
        let stdin = std::io::stdin();
        let background = rustix::termios::tcgetpgrp(&stdin)
            .is_ok_and(|foreground| foreground != rustix::process::getpgrp());
        stdin.is_terminal()
            && std::io::stderr().is_terminal()
            && !background
            && !crate::gamescope::under_gamescope()
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

enum ReadLine {
    Line(Zeroizing<Vec<u8>>),
    Eof,
}

/// Pops one UTF-8 character from the end of `buf` (handling multi-byte sequences on Backspace),
/// wiping the removed bytes immediately rather than leaving them in spare capacity.
fn pop_utf8_char(buf: &mut Vec<u8>) {
    let mut popped = 0;
    while let Some(last) = buf.last_mut() {
        let b = *last;
        *last = 0;
        buf.pop();
        popped += 1;
        if (b & 0b1100_0000) != 0b1000_0000 || popped >= 4 {
            break;
        }
    }
}

/// Reads one secret line byte-by-byte from an unbuffered TTY in cbreak mode (`ECHO`, `ICANON`,
/// and `ISIG` cleared) into a pre-allocated wiping buffer that never reallocates. Handles `vintr`
/// (typically Ctrl-C `0x03`), Ctrl-D (`0x04`), Backspace (`0x7f`/`0x08`), Ctrl-U (`0x15`), and
/// Enter (`\r`/`\n`), ignores other C0 control bytes, and treats EOF or a failed `wait` (a caught
/// signal) as cancel even after partial input.
fn read_secret_line(input: &mut impl Read, vintr: u8, mut wait: impl FnMut() -> bool) -> ReadLine {
    let mut line = Zeroizing::new(Vec::with_capacity(MAX_LINE));
    let mut overflow = false;
    let mut byte = Zeroizing::new([0u8; 1]);
    loop {
        if !wait() {
            return ReadLine::Eof;
        }
        match input.read(&mut byte[..]) {
            Ok(0) => return ReadLine::Eof,
            Ok(_) => match byte[0] {
                b if b == vintr => return ReadLine::Eof,
                0x04 => {
                    if line.is_empty() {
                        return ReadLine::Eof;
                    }
                }
                b'\n' | b'\r' => return ReadLine::Line(line),
                0x7f | 0x08 => {
                    if !overflow {
                        pop_utf8_char(&mut line);
                    }
                }
                0x15 => {
                    line.fill(0);
                    line.clear();
                    overflow = false;
                }
                0x00..=0x1f => {}
                b => {
                    if line.len() < MAX_LINE {
                        line.push(b);
                    } else {
                        overflow = true;
                    }
                }
            },
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(_) => return ReadLine::Eof,
        }
    }
}

fn ask_with(
    need: UnlockNeed,
    profile: &str,
    host: &str,
    input: &mut impl Read,
    out: &mut impl Write,
    vintr: u8,
    mut wait: impl FnMut() -> bool,
) -> PromptOutcome {
    use pf_l10n::client;
    let profile = crate::host_text::shown(profile);
    let host = crate::host_text::shown(host);
    let title = client::unlock_title(&profile);
    let (intro, label) = match need.pin() {
        true => (client::unlock_pin_intro(&host), client::unlock_pin()),
        false => (client::unlock_intro(&host), client::unlock_password()),
    };
    let _ = writeln!(out, "{title}");
    let _ = writeln!(out, "{intro}");
    for _ in 0..TRIES {
        let _ = write!(out, "{label}: ");
        let _ = out.flush();
        let line = match read_secret_line(input, vintr, &mut wait) {
            ReadLine::Line(line) => line,
            ReadLine::Eof => {
                let _ = writeln!(out);
                return PromptOutcome::Cancelled;
            }
        };
        let _ = writeln!(out);
        let made = match need.pin() {
            true => crate::unlock::pin_unlock(&line, false, None),
            false => crate::unlock::prompt_unlock(line, false, None),
        };
        match made {
            Ok(unlock) => return PromptOutcome::Unlocked(unlock),
            Err(problem) => {
                let _ = writeln!(out, "{problem}");
            }
        }
    }
    PromptOutcome::Exhausted
}

#[cfg(target_os = "linux")]
struct TermiosGuard<'a> {
    fd: std::os::fd::BorrowedFd<'a>,
    was: rustix::termios::Termios,
}

#[cfg(target_os = "linux")]
impl Drop for TermiosGuard<'_> {
    fn drop(&mut self) {
        let _ =
            rustix::termios::tcsetattr(self.fd, rustix::termios::OptionalActions::Now, &self.was);
    }
}

/// Catches the signals that end the process while the prompt holds the terminal quiet, so echo is
/// back before it exits. A signal the process already ignored stays ignored.
#[cfg(target_os = "linux")]
mod signals {
    use rustix::event::{poll, PollFd, PollFlags, Timespec};
    use rustix::io::Errno;
    use std::os::fd::BorrowedFd;
    use std::sync::atomic::{AtomicI32, Ordering};

    const CAUGHT: [libc::c_int; 3] = [libc::SIGTERM, libc::SIGINT, libc::SIGHUP];

    /// The signal that arrived, `0` before one does.
    static HIT: AtomicI32 = AtomicI32::new(0);

    extern "C" fn handle(signal: libc::c_int) {
        HIT.store(signal, Ordering::SeqCst);
    }

    /// The handlers [`CAUGHT`] had before.
    pub(super) struct Guard([libc::sighandler_t; CAUGHT.len()]);

    impl Guard {
        pub(super) fn install() -> Self {
            HIT.store(0, Ordering::SeqCst);
            let handler = handle as extern "C" fn(libc::c_int) as libc::sighandler_t;
            Guard(CAUGHT.map(|signal| {
                // SAFETY: `handle` only stores an atomic, which is async-signal-safe.
                let was = unsafe { libc::signal(signal, handler) };
                if was == libc::SIG_IGN {
                    // SAFETY: puts back the disposition read above.
                    unsafe { libc::signal(signal, was) };
                }
                was
            }))
        }

        /// Restores the handlers. Returns the signal that arrived when its default action, which
        /// ends the process, is still due.
        pub(super) fn finish(self) -> Option<libc::c_int> {
            let was = self.0;
            drop(self);
            let hit = HIT.load(Ordering::SeqCst);
            let at = CAUGHT.iter().position(|signal| *signal == hit)?;
            (was[at] == libc::SIG_DFL).then_some(hit)
        }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            for (signal, was) in CAUGHT.into_iter().zip(self.0) {
                if was != libc::SIG_ERR {
                    // SAFETY: `was` is the handler `libc::signal` returned for this signal.
                    unsafe { libc::signal(signal, was) };
                }
            }
        }
    }

    /// Blocks until `tty` is readable. `false` once a caught signal arrived: the 100 ms timeout
    /// finds one that another thread took, which interrupts no `poll` here.
    pub(super) fn wait_readable(tty: BorrowedFd<'_>) -> bool {
        let tick = Timespec {
            tv_sec: 0,
            tv_nsec: 100_000_000,
        };
        while HIT.load(Ordering::SeqCst) == 0 {
            match poll(&mut [PollFd::new(&tty, PollFlags::IN)], Some(&tick)) {
                Ok(0) | Err(Errno::INTR) => {}
                Ok(_) => return true,
                Err(_) => return false,
            }
        }
        false
    }
}

/// Prompts against a specific Linux terminal file descriptor: flushes pre-typed input and disables
/// echo, canonical mode, and terminal signals (`ISIG`) under a [`TermiosGuard`] so keyboard
/// Ctrl-C, Ctrl-D, a caught signal, errors, and panics always restore the terminal.
#[cfg(target_os = "linux")]
fn ask_on_tty(
    need: UnlockNeed,
    profile: &str,
    host: &str,
    tty: &std::fs::File,
    out: &mut impl Write,
) -> PromptOutcome {
    use rustix::termios::{tcgetattr, tcsetattr, LocalModes, OptionalActions, SpecialCodeIndex};
    use std::io::IsTerminal as _;
    use std::os::fd::AsFd as _;

    if !tty.is_terminal() {
        return PromptOutcome::NoTerminal;
    }
    let Ok(was) = tcgetattr(tty) else {
        return PromptOutcome::NoTerminal;
    };
    let vintr = match was.special_codes[SpecialCodeIndex::VINTR] {
        0 => 0x03,
        b => b,
    };
    let mut quiet = was.clone();
    quiet
        .local_modes
        .remove(LocalModes::ECHO | LocalModes::ICANON | LocalModes::ISIG);
    quiet.special_codes[SpecialCodeIndex::VMIN] = 1;
    quiet.special_codes[SpecialCodeIndex::VTIME] = 0;
    // Before echo goes off, so a signal between the two still restores it.
    let guard = signals::Guard::install();
    let outcome = match tcsetattr(tty, OptionalActions::Flush, &quiet) {
        Err(_) => PromptOutcome::NoTerminal,
        Ok(()) => {
            let _restore = TermiosGuard {
                fd: tty.as_fd(),
                was,
            };
            let mut input = tty;
            ask_with(need, profile, host, &mut input, out, vintr, || {
                signals::wait_readable(tty.as_fd())
            })
        }
    };
    if let Some(signal) = guard.finish() {
        // SAFETY: the terminal and the default action are restored; the raise ends the process.
        unsafe { libc::raise(signal) };
    }
    outcome
}

/// Prompts on this process's terminal: unbuffered stdin (cloned fd 0, bypassing `std`'s unwiped
/// global buffer) with echo off, stderr for the words. Returns [`PromptOutcome::NoTerminal`]
/// where [`terminal_ready`] says no.
pub fn ask_terminal(need: UnlockNeed, profile: &str, host: &str) -> PromptOutcome {
    #[cfg(target_os = "linux")]
    {
        if !terminal_ready() {
            return PromptOutcome::NoTerminal;
        }
        let Ok(raw) = std::os::fd::AsFd::as_fd(&std::io::stdin()).try_clone_to_owned() else {
            return PromptOutcome::NoTerminal;
        };
        let tty = std::fs::File::from(raw);
        ask_on_tty(need, profile, host, &tty, &mut std::io::stderr())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (need, profile, host);
        PromptOutcome::NoTerminal
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use punktfunk_core::quic::v2::msg::UNLOCK_PASSWORD;

    fn typed(need: UnlockNeed, profile: &str, host: &str, lines: &str) -> (PromptOutcome, String) {
        let mut out = Vec::new();
        let outcome = ask_with(
            need,
            profile,
            host,
            &mut lines.as_bytes(),
            &mut out,
            0x03,
            || true,
        );
        (outcome, String::from_utf8(out).unwrap())
    }

    /// A password goes as typed with spaces kept; the prompt names both profile and host; nothing
    /// stays signed in.
    #[test]
    fn a_typed_password_becomes_the_unlock() {
        let (outcome, said) = typed(UnlockNeed::Password, "Alice", "box", " two words \r");
        let PromptOutcome::Unlocked(unlock) = outcome else {
            panic!("expected Unlocked, got {outcome:?}");
        };
        assert_eq!(unlock.kind, UNLOCK_PASSWORD);
        assert_eq!(&unlock.secret[..], b" two words ");
        assert!(!unlock.stay_signed_in && unlock.enroll_key.is_empty());
        assert!(
            said.contains(&pf_l10n::client::unlock_title("Alice")),
            "{said}"
        );
        assert!(said.contains("box"), "{said}");
    }

    /// A profile that takes a device key takes the password from the terminal; policy matches
    /// `unlock::before_dial(need, false)`.
    #[test]
    fn a_key_profile_asks_for_the_password() {
        assert!(asks(UnlockNeed::Key) && asks(UnlockNeed::Password));
        assert!(asks(UnlockNeed::Pin) && asks(UnlockNeed::PinKey));
        assert!(!asks(UnlockNeed::None));
        let (outcome, _) = typed(UnlockNeed::Key, "Alice", "box", "secret\n");
        let PromptOutcome::Unlocked(unlock) = outcome else {
            panic!("expected Unlocked, got {outcome:?}");
        };
        assert_eq!(&unlock.secret[..], b"secret");
    }

    /// A PIN must be 4 to 8 digits: a wrong one is said and asked again.
    #[test]
    fn a_pin_is_asked_again_until_it_fits() {
        let (outcome, said) = typed(UnlockNeed::Pin, "Kid", "box", "12\n1234\n");
        let PromptOutcome::Unlocked(unlock) = outcome else {
            panic!("expected Unlocked, got {outcome:?}");
        };
        assert_eq!(&unlock.secret[..], b"1234");
        assert!(
            said.contains(&pf_l10n::client::unlock_title("Kid")),
            "{said}"
        );
        assert!(
            said.contains(pf_l10n::host::apierr_profile_pin_invalid()),
            "{said}"
        );
    }

    /// EOF cancels cleanly; three invalid entries return `Exhausted` rather than `Cancelled`.
    #[test]
    fn eof_cancels_and_three_misses_exhaust() {
        let (outcome, said) = typed(UnlockNeed::Password, "Alice", "box", "");
        assert!(matches!(outcome, PromptOutcome::Cancelled));
        assert!(said.ends_with('\n'), "EOF ends the prompt line: {said:?}");

        assert!(matches!(
            typed(UnlockNeed::Password, "Alice", "box", "\n\n\n").0,
            PromptOutcome::Exhausted
        ));
        let (outcome, said) = typed(UnlockNeed::Password, "Alice", "box", "\nok\n");
        assert!(matches!(outcome, PromptOutcome::Unlocked(_)));
        assert!(
            said.contains(pf_l10n::client::unlock_error_empty()),
            "{said}"
        );
    }

    /// Control characters and ANSI escapes in both profile and host labels are stripped.
    #[test]
    fn labels_are_sanitized_before_printing() {
        let (_, said) = typed(
            UnlockNeed::Password,
            "alice\x1b[32m\r\nbad",
            "good\x1b[31m\r\nfake",
            "secret\n",
        );
        assert!(!said.contains('\x1b'), "escape sequence leaked: {said:?}");
        assert!(!said.contains('\r'), "carriage return leaked: {said:?}");
        assert!(said.contains("alice[32mbad"), "{said:?}");
        assert!(said.contains("good[31mfake"), "{said:?}");
    }

    /// An oversized line is bounded without growing past MAX_LINE and rejects as too long,
    /// then accepts a valid password on the next try.
    #[test]
    fn an_oversized_line_is_bounded_and_retried() {
        let mut input = "a".repeat(UNLOCK_PASSWORD_MAX + 500);
        input.push_str("\nok\n");
        let (outcome, said) = typed(UnlockNeed::Password, "Alice", "box", &input);
        let PromptOutcome::Unlocked(unlock) = outcome else {
            panic!("expected Unlocked, got {outcome:?}");
        };
        assert_eq!(&unlock.secret[..], b"ok");
        assert!(
            said.contains(pf_l10n::client::unlock_error_too_long()),
            "{said}"
        );
    }

    /// Minted 12-hex ids skip `/api/v1/profiles/enumerate` when terminal prompting cannot run,
    /// while display names and prompting terminals still look up.
    #[test]
    fn lookup_keeps_the_twelve_hex_fast_path_off_tty() {
        assert!(!needs_lookup("5b7d9e1f3a20", false));
        assert!(needs_lookup("5b7d9e1f3a20", true));
        assert!(needs_lookup("Living Room", false));
        assert!(needs_lookup("Living Room", true));
        assert!(needs_lookup("5b7d9e1f3a2g", false));
    }

    /// EOF mid-password cancels instead of submitting a truncated prefix, C0 controls other than
    /// edit keys are ignored, and a remapped VINTR cancels.
    #[test]
    fn hangup_cancels_and_controls_are_ignored() {
        assert!(matches!(
            typed(UnlockNeed::Password, "Alice", "box", "partial").0,
            PromptOutcome::Cancelled
        ));

        let (outcome, _) = typed(UnlockNeed::Password, "Alice", "box", "ab\x1a\x1c\x00c\n");
        let PromptOutcome::Unlocked(unlock) = outcome else {
            panic!("expected Unlocked, got {outcome:?}");
        };
        assert_eq!(&unlock.secret[..], b"abc");

        let mut out = Vec::new();
        let outcome = ask_with(
            UnlockNeed::Password,
            "Alice",
            "box",
            &mut b"ab\x07".as_slice(),
            &mut out,
            0x07,
            || true,
        );
        assert!(matches!(outcome, PromptOutcome::Cancelled));
    }

    #[cfg(target_os = "linux")]
    fn open_pty() -> (std::fs::File, std::fs::File) {
        use rustix::pty::{grantpt, openpt, ptsname, unlockpt, OpenptFlags};
        use std::os::unix::ffi::OsStrExt as _;
        let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).expect("openpt");
        grantpt(&master).expect("grantpt");
        unlockpt(&master).expect("unlockpt");
        let slave_name = ptsname(&master, Vec::new()).expect("ptsname");
        let slave_path = std::ffi::OsStr::from_bytes(slave_name.as_bytes());
        let slave = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(slave_path)
            .expect("open slave pty");
        (std::fs::File::from(master), slave)
    }

    #[cfg(target_os = "linux")]
    struct ReadyWriter {
        buf: Vec<u8>,
        ready: Option<std::sync::mpsc::SyncSender<()>>,
    }

    #[cfg(target_os = "linux")]
    impl Write for ReadyWriter {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.buf.extend_from_slice(data);
            Ok(data.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            if let Some(tx) = self.ready.take() {
                let _ = tx.send(());
            }
            Ok(())
        }
    }

    /// Real Linux PTY: verifies echo is off while reading, Backspace/Ctrl-U/UTF-8 work,
    /// no secret bytes echo to the PTY master, and termios is restored on return.
    #[cfg(target_os = "linux")]
    #[test]
    fn pty_hides_echo_handles_editing_and_restores_termios() {
        use rustix::termios::{tcgetattr, LocalModes};

        let (mut master, slave) = open_pty();
        let before = tcgetattr(&slave).expect("tcgetattr before");
        assert!(before.local_modes.contains(LocalModes::ECHO));

        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let writer = std::thread::spawn(move || {
            rx.recv().expect("prompt ready");
            master
                .write_all(b"bad\x15h\xc3\xa9x\x7f!\n")
                .expect("write pty");
            master
        });

        let mut out = ReadyWriter {
            buf: Vec::new(),
            ready: Some(tx),
        };
        let outcome = ask_on_tty(UnlockNeed::Password, "Alice", "box", &slave, &mut out);
        let PromptOutcome::Unlocked(unlock) = outcome else {
            panic!("expected Unlocked, got {outcome:?}");
        };
        assert_eq!(&unlock.secret[..], "hé!".as_bytes());
        let printed = String::from_utf8(out.buf).unwrap();
        assert!(
            printed.contains(&pf_l10n::client::unlock_title("Alice")),
            "{printed}"
        );

        let mut master = writer.join().unwrap();
        let after = tcgetattr(&slave).expect("tcgetattr after");
        assert_eq!(after.local_modes, before.local_modes);

        rustix::fs::fcntl_setfl(&master, rustix::fs::OFlags::NONBLOCK).expect("nonblock");
        let mut echoed = Vec::new();
        let _ = master.read_to_end(&mut echoed);
        assert!(
            echoed.is_empty(),
            "password bytes echoed on PTY: {echoed:?}"
        );
    }

    /// Real Linux PTY: keys typed before the prompt opens are flushed (`TCSAFLUSH`) and never
    /// become part of the password.
    #[cfg(target_os = "linux")]
    #[test]
    fn pty_flushes_pretyped_keys_before_prompt() {
        let (mut master, slave) = open_pty();
        // Type stale input BEFORE ask_on_tty configures the terminal.
        master.write_all(b"stale").expect("write stale");
        std::thread::sleep(std::time::Duration::from_millis(20));

        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let writer = std::thread::spawn(move || {
            rx.recv().expect("prompt ready");
            master.write_all(b"fresh\n").expect("write fresh");
            master
        });

        let mut out = ReadyWriter {
            buf: Vec::new(),
            ready: Some(tx),
        };
        let outcome = ask_on_tty(UnlockNeed::Password, "Alice", "box", &slave, &mut out);
        let PromptOutcome::Unlocked(unlock) = outcome else {
            panic!("expected Unlocked, got {outcome:?}");
        };
        assert_eq!(&unlock.secret[..], b"fresh");
        let _master = writer.join().unwrap();
    }

    /// Real Linux PTY: Ctrl-C cancels cleanly and restores ECHO, ICANON, and ISIG.
    #[cfg(target_os = "linux")]
    #[test]
    fn pty_ctrl_c_cancels_and_restores_termios() {
        use rustix::termios::{tcgetattr, LocalModes};

        let (mut master, slave) = open_pty();
        let before = tcgetattr(&slave).expect("tcgetattr before");
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let writer = std::thread::spawn(move || {
            rx.recv().expect("prompt ready");
            master.write_all(b"partial\x03").expect("write ctrl-c");
            master
        });

        let mut out = ReadyWriter {
            buf: Vec::new(),
            ready: Some(tx),
        };
        let outcome = ask_on_tty(UnlockNeed::Password, "Alice", "box", &slave, &mut out);
        assert!(matches!(outcome, PromptOutcome::Cancelled));
        let _master = writer.join().unwrap();

        let after = tcgetattr(&slave).expect("tcgetattr after");
        assert_eq!(after.local_modes, before.local_modes);
        assert!(after
            .local_modes
            .contains(LocalModes::ECHO | LocalModes::ISIG));
        assert!(out.buf.ends_with(b"\n"));
    }

    /// Real Linux PTY subprocess: each caught signal during the prompt restores
    /// ECHO/ICANON/ISIG before the process ends with that signal.
    #[cfg(target_os = "linux")]
    #[test]
    fn pty_kill_restores_termios_before_exiting() {
        use rustix::termios::{tcgetattr, LocalModes};
        use std::os::unix::process::ExitStatusExt as _;
        use std::process::{Command, Stdio};

        const CHILD_ENV: &str = "PF_TEST_UNLOCK_KILL_CHILD";
        if std::env::var_os(CHILD_ENV).is_some() {
            let _ = ask_terminal(UnlockNeed::Password, "Alice", "box");
            return;
        }

        for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            let (master, slave) = open_pty();
            let before = tcgetattr(&slave).expect("tcgetattr before");
            assert!(before.local_modes.contains(LocalModes::ECHO));

            let slave_in = slave.try_clone().expect("clone slave stdin");
            let slave_err = slave.try_clone().expect("clone slave stderr");
            let mut child = Command::new(std::env::current_exe().expect("current_exe"))
                .args([
                    "--exact",
                    "unlock_prompt::tests::pty_kill_restores_termios_before_exiting",
                    "--nocapture",
                ])
                .env(CHILD_ENV, "1")
                .stdin(Stdio::from(slave_in))
                .stdout(Stdio::null())
                .stderr(Stdio::from(slave_err))
                .spawn()
                .expect("spawn child");

            // Wait until the child has printed the prompt (which means echo is now off).
            let mut reader = master;
            let mut seen = Vec::new();
            let mut buf = [0u8; 256];
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                let n = reader.read(&mut buf).expect("read pty master");
                seen.extend_from_slice(&buf[..n]);
                if seen.windows(2).any(|w| w == b": ") {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "prompt never appeared: {}",
                    String::from_utf8_lossy(&seen)
                );
            }
            assert!(
                !tcgetattr(&slave)
                    .expect("tcgetattr mid-prompt")
                    .local_modes
                    .contains(LocalModes::ECHO),
                "echo should be disabled while prompting"
            );

            // SAFETY: the child was spawned above and is not reaped yet, so its pid is its own.
            let killed = unsafe { libc::kill(child.id() as libc::pid_t, signal) };
            assert_eq!(killed, 0);
            let status = child.wait().expect("wait child");
            assert_eq!(status.signal(), Some(signal), "status: {status:?}");

            let after = tcgetattr(&slave).expect("tcgetattr after the signal");
            assert_eq!(after.local_modes, before.local_modes);
            assert!(after
                .local_modes
                .contains(LocalModes::ECHO | LocalModes::ICANON | LocalModes::ISIG));
        }
    }

    /// A non-terminal file descriptor returns NoTerminal without reading.
    #[cfg(target_os = "linux")]
    #[test]
    fn non_tty_fd_returns_no_terminal() {
        let file = tempfile::tempfile().expect("tempfile");
        let mut out = Vec::new();
        let outcome = ask_on_tty(UnlockNeed::Password, "Alice", "box", &file, &mut out);
        assert!(matches!(outcome, PromptOutcome::NoTerminal));
        assert!(out.is_empty());
    }
}
