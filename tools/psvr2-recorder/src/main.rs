//! Records what a PS VR2 and its two Sense controllers send, so that trackers can be compared
//! without a person in the headset.
//!
//! ```text
//! psvr2-recorder FILE [--silent] [options]   the spoken sitting, about eight minutes
//! psvr2-recorder --probe FILE [options]      thirty seconds: what flows?
//! psvr2-recorder --rehearsal FILE [options]  every device action of the sitting once
//! psvr2-recorder --replay FILE               what a recording holds, on any system
//! ```
//!
//! `--sentences` prints every sentence. `--voice DIR` plays the clip whose text in
//! `DIR/index.tsv` is the sentence, else macOS `say`. A step that waits in vain exits with 3.
//!
//! `--light-delay LEFT,RIGHT` are the `delay_ms` an earlier recording ended with: the controllers
//! are then lit within a second and a half instead of up to twelve. `--camera-mode 16` is the
//! second choice if mode 4 gives no lights.
//!
//! The file's format is `pf_psvr2::recording`: each packet as it came, with the time it arrived
//! in front. Nothing is worked out while recording but the light timing. Only macOS can record.
//!
//! The headset is sent one kind of request, the camera mode (`0x0B`), and no GET at all. The
//! controllers are sent the light command and their calibration is read. Every exit but a kill
//! that cannot be caught turns cameras and lights off again.

#[cfg(target_os = "macos")]
mod rig;
#[cfg(any(target_os = "macos", test))]
mod script;
#[cfg(any(target_os = "macos", test))]
mod session;
#[cfg(any(target_os = "macos", test))]
mod voice;

use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use pf_psvr2::light_timing::DELAYS_MS;
use pf_psvr2::recording::{Reader, RecordingError};
use pf_psvr2::summary::Summary;

const USAGE: &str =
    "usage: psvr2-recorder [--silent] [--voice DIR] [--light-delay MS,MS] [--camera-mode 4|16] FILE
       psvr2-recorder --probe [--light-delay MS,MS] [--camera-mode 4|16] FILE
       psvr2-recorder --rehearsal [--silent] [--voice DIR] [--light-delay MS,MS] [--camera-mode 4|16] FILE
       psvr2-recorder --replay FILE
       psvr2-recorder --sentences [--voice DIR]
exit code 3: a step waited in vain, and the recording ended early";

#[derive(Debug, PartialEq)]
struct Asked {
    file: PathBuf,
    replay: bool,
    probe: bool,
    /// About ninety seconds: every device action of the sitting once.
    rehearsal: bool,
    silent: bool,
    /// Print the sentences, record nothing.
    sentences: bool,
    voice: Option<PathBuf>,
    camera_mode: u32,
    light_delays_ms: [Option<f64>; 2],
}

fn asked(args: impl IntoIterator<Item = String>) -> Result<Asked> {
    let mut args = args.into_iter();
    let (mut file, mut camera_mode, mut light_delays_ms) = (None, 4, [None; 2]);
    let [mut replay, mut probe, mut rehearsal, mut silent, mut sentences] = [false; 5];
    let mut voice = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--replay" => replay = true,
            "--probe" => probe = true,
            "--rehearsal" => rehearsal = true,
            "--silent" => silent = true,
            "--sentences" => sentences = true,
            "--voice" => match args.next() {
                Some(dir) => voice = Some(PathBuf::from(dir)),
                None => bail!("{USAGE}"),
            },
            "--camera-mode" => {
                camera_mode = match args.next().as_deref() {
                    // Controller tracking: all four cameras, short exposures.
                    Some("4") => 4,
                    // The two bottom cameras, the mode Monado starts with.
                    Some("16") => 16,
                    _ => bail!("{USAGE}"),
                }
            }
            "--light-delay" => {
                let text = args.next().unwrap_or_default();
                let ms = |ms: &str| ms.parse().ok().filter(|ms| DELAYS_MS.contains(ms));
                light_delays_ms = match text.split_once(',') {
                    Some((left, right)) => [ms(left), ms(right)],
                    None => bail!("{USAGE}"),
                };
                if light_delays_ms.contains(&None) {
                    bail!("{USAGE}");
                }
            }
            flag if flag.starts_with('-') => bail!("{USAGE}"),
            _ if file.is_some() => bail!("{USAGE}"),
            _ => file = Some(PathBuf::from(arg)),
        }
    }
    let modes = [replay, probe, rehearsal].iter().filter(|m| **m).count();
    let file = match (file, sentences) {
        (None, true) if modes == 0 => PathBuf::new(),
        (Some(file), false) if modes <= 1 => file,
        _ => bail!("{USAGE}"),
    };
    Ok(Asked {
        file,
        replay,
        probe,
        rehearsal,
        silent,
        sentences,
        voice,
        camera_mode,
        light_delays_ms,
    })
}

fn main() -> Result<()> {
    let asked = asked(std::env::args().skip(1))?;
    if asked.replay {
        return print_summary(&asked.file);
    }
    let code = record(&asked)?;
    if asked.sentences {
        return Ok(());
    }
    print_summary(&asked.file)?;
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

/// What the file holds. Its line `vr camera fit` is what the learner of the cameras' places makes of
/// the lights; a Windows build has no learner and no such line.
fn print_summary(file: &Path) -> Result<()> {
    let open = File::open(file).with_context(|| format!("open {}", file.display()))?;
    let mut summary = Summary::default();
    let mut cut = false;
    for record in Reader::new(BufReader::with_capacity(1 << 20, open))? {
        match record {
            Ok(record) => summary.take(&record),
            Err(RecordingError::Truncated) => cut = true,
            Err(e) => return Err(e).with_context(|| format!("read {}", file.display())),
        }
    }
    print!("{summary}");
    if cut {
        println!("the recording ends in the middle of a packet");
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn record(_: &Asked) -> Result<i32> {
    bail!("only macOS can record; this system can --replay");
}

/// Reads the voice's clips, and prints a line for each sentence that has none.
#[cfg(target_os = "macos")]
fn voice(dir: &Path) -> voice::Voice {
    let clips = voice::index(dir).unwrap_or_else(|_| {
        let dir = dir.display();
        eprintln!("Couldn't read the voice clips in {dir}. The Mac's own voice says everything.");
        Default::default()
    });
    let voice = voice::Voice::with_clips(clips);
    for sentence in voice.lacks(&script::sentences()) {
        eprintln!("No voice clip, so the Mac's own voice says: {sentence}");
    }
    voice
}

/// Prints the sentences, or records. The exit code.
#[cfg(target_os = "macos")]
fn record(asked: &Asked) -> Result<i32> {
    use pf_psvr2::recording::Writer;
    use std::io::BufWriter;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static STOP: AtomicBool = AtomicBool::new(false);
    extern "C" fn stop(_: libc::c_int) {
        STOP.store(true, Ordering::Relaxed);
    }

    let voice = asked.voice.as_deref().map(voice);
    if asked.sentences {
        script::sentences().iter().for_each(|s| println!("{s}"));
        return Ok(0);
    }
    if let Some(holder) = rig::holder() {
        bail!("another program holds the headset ({holder}): quit it first");
    }
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT] {
        // SAFETY: the handler stores to an atomic, which a signal handler may do.
        unsafe { libc::signal(signal, stop as *const () as libc::sighandler_t) };
    }
    let out = File::create_new(&asked.file)
        .with_context(|| format!("create {}", asked.file.display()))?;
    let unix = SystemTime::now().duration_since(UNIX_EPOCH)?;
    let out = Writer::new(
        BufWriter::with_capacity(1 << 20, out),
        unix.as_nanos() as u64,
    )?;
    let plan = match (asked.probe, asked.rehearsal) {
        (true, _) => session::Plan::Probe,
        (_, true) => session::Plan::Rehearsal(script::rehearsal()),
        _ => session::Plan::Sitting(script::sitting()),
    };
    let voice = voice.unwrap_or_else(voice::Voice::plain);
    let mut headset = rig::Headset::open((!asked.silent).then_some(voice))?;
    let end = session::record(
        &mut headset,
        out,
        plan,
        asked.camera_mode,
        asked.light_delays_ms,
        &STOP,
    )?;
    Ok(end.code())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_arguments_are_read_and_wrong_ones_refused() {
        let ask = |line: &str| asked(line.split_whitespace().map(String::from));
        let a = ask("--probe a.rec").unwrap();
        assert!(a.probe && !a.replay && !a.silent && a.camera_mode == 4);
        assert_eq!(a.light_delays_ms, [None; 2]);
        let a = ask("a.rec --silent --camera-mode 16 --light-delay 5.23,16.5").unwrap();
        assert!(!a.probe && a.silent && a.camera_mode == 16);
        assert_eq!(a.light_delays_ms, [Some(5.23), Some(16.5)]);
        let a = ask("--rehearsal --voice v a.rec").unwrap();
        assert!(a.rehearsal && !a.probe && a.voice == Some("v".into()));
        let a = ask("--sentences --voice v").unwrap();
        assert!(a.sentences && a.voice == Some("v".into()));
        assert_eq!(ask("a.rec").unwrap().voice, None);
        for wrong in [
            "",
            "--probe",
            "a b",
            "--camera-mode 1 a",
            "--light-delay 1,2",
            "--light-delay 5 a",
            "--light-delay 5,NaN a",
            "--light-delay 17,5 a",
            "--other a",
            "--probe --replay a",
            "--sentences a",
            "--sentences --probe",
            "--rehearsal --probe a",
            "--rehearsal",
            "a --voice",
        ] {
            assert!(ask(wrong).is_err(), "{wrong}");
        }
    }
}
