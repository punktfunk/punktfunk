//! The Mac's voice: a rendered clip for a sentence that has one, else macOS `say`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

/// A sentence still playing after this is stopped, so that a hung player can't hold a step. The
/// longest clip is under 8 s.
const MOST: Duration = Duration::from_secs(15);

pub struct Voice {
    /// A sentence's text, and its clip. `None` without `--voice`: no clip is missed then.
    clips: Option<HashMap<String, PathBuf>>,
    /// Plays a clip given after these.
    play: Vec<String>,
    /// Says a text given after these.
    say: Vec<String>,
    most: Duration,
    child: Option<(Child, Instant)>,
}

/// The clips that `dir/index.tsv` names, as `pf-say --render-list` writes it: hash, file, text, a
/// tab between them.
pub fn index(dir: &Path) -> Result<HashMap<String, PathBuf>> {
    let index = dir.join("index.tsv");
    let text =
        std::fs::read_to_string(&index).with_context(|| format!("read {}", index.display()))?;
    let lines = text
        .lines()
        .map(|line| line.splitn(3, '\t').collect::<Vec<_>>());
    let clips = lines.filter_map(|cells| match cells[..] {
        [_, file, said] => Some((said.into(), dir.join(file))),
        _ => None,
    });
    Ok(clips.collect())
}

impl Voice {
    /// The Mac's own voice alone. An English voice: the sentences are English, whatever the Mac
    /// speaks.
    pub fn plain() -> Voice {
        Voice {
            clips: None,
            play: vec!["afplay".into()],
            say: ["say", "-v", "Samantha"].map(String::from).to_vec(),
            most: MOST,
            child: None,
        }
    }

    /// Clips where there are, and a note for each sentence said without one.
    pub fn with_clips(clips: HashMap<String, PathBuf>) -> Voice {
        let mut voice = Voice::plain();
        voice.clips = Some(clips);
        voice
    }

    /// The clip of `text`, if its file is there.
    pub fn clip(&self, text: &str) -> Option<&Path> {
        let clip = self.clips.as_ref()?.get(text)?;
        clip.is_file().then_some(clip.as_path())
    }

    /// The sentences that `say` would speak.
    pub fn lacks<'a>(&self, sentences: &[&'a str]) -> Vec<&'a str> {
        let lacking = sentences.iter().filter(|s| self.clip(s).is_none());
        lacking.copied().collect()
    }

    /// Starts saying `text`, and stops what it said before. A note when no clip could say it.
    pub fn say(&mut self, text: &str) -> Option<String> {
        self.stop();
        if let Some(clip) = self.clip(text) {
            self.child = start(&self.play, clip.as_os_str());
            if self.child.is_some() {
                return None;
            }
        }
        self.child = start(&self.say, text.as_ref());
        self.clips
            .as_ref()
            .map(|_| format!("no voice clip for {text:?}"))
    }

    pub fn speaking(&mut self) -> bool {
        let Some((child, since)) = &mut self.child else {
            return false;
        };
        if since.elapsed() > self.most {
            self.stop();
            return false;
        }
        matches!(child.try_wait(), Ok(None))
    }

    pub fn stop(&mut self) {
        if let Some((mut child, _)) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for Voice {
    fn drop(&mut self) {
        self.stop();
    }
}

fn start(command: &[String], last: &std::ffi::OsStr) -> Option<(Child, Instant)> {
    let (program, args) = command.split_first()?;
    let child = Command::new(program)
        .args(args)
        .arg(last)
        .stdin(Stdio::null())
        .spawn()
        .ok()?;
    Some((child, Instant::now()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder with one clip, and a voice whose commands make no sound.
    fn voice(play: &str, test: &str) -> (Voice, PathBuf) {
        let dir = std::env::temp_dir().join(format!("psvr2-voice-{test}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a1.wav"), b"RIFF").unwrap();
        let index = "a1\ta1.wav\tPut the headset on.\nb2\tb2.wav\tUp.\n";
        std::fs::write(dir.join("index.tsv"), index).unwrap();
        let mut v = Voice::with_clips(super::index(&dir).unwrap());
        (v.play, v.say) = (vec![play.into()], vec!["true".into()]);
        (v, dir)
    }

    #[test]
    fn a_clip_is_picked_by_its_text_and_a_missing_one_falls_back() {
        let (mut v, dir) = voice("true", "picked");
        assert_eq!(v.clip("Put the headset on."), Some(&*dir.join("a1.wav")));
        assert_eq!(v.say("Put the headset on."), None);
        assert!(v.child.is_some());
        // Listed, but its file is not there.
        assert_eq!(v.say("Up."), Some("no voice clip for \"Up.\"".into()));
        assert_eq!(v.say("Down."), Some("no voice clip for \"Down.\"".into()));
        assert!(v.child.is_some(), "say speaks it");
        while v.speaking() {
            std::thread::sleep(Duration::from_millis(10));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The check at start finds what `say` would find: a listed clip whose file is gone lacks.
    #[test]
    fn the_check_at_start_looks_for_the_file() {
        let (v, dir) = voice("true", "check");
        let lacking = v.lacks(&["Put the headset on.", "Up.", "Down."]);
        assert_eq!(lacking, ["Up.", "Down."]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_clip_that_does_not_start_falls_back() {
        let (mut v, dir) = voice("/nonexistent/afplay", "unstarted");
        let note = v.say("Put the headset on.");
        assert_eq!(
            note,
            Some("no voice clip for \"Put the headset on.\"".into())
        );
        assert!(v.child.is_some());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn without_clips_nothing_is_missed() {
        let mut v = Voice::plain();
        v.say = vec!["true".into()];
        assert_eq!(v.say("Up."), None);
    }

    /// A sentence that plays too long is stopped. `sleep 5` stands in for a hung player.
    #[test]
    fn a_sentence_that_plays_too_long_is_stopped() {
        let mut v = Voice::plain();
        (v.say, v.most) = (vec!["sleep".into()], Duration::from_millis(200));
        v.say("5");
        assert!(v.speaking());
        std::thread::sleep(Duration::from_millis(300));
        assert!(!v.speaking());
        assert!(v.child.is_none());
    }

    /// Ctrl-C during the last words leaves nothing playing.
    #[test]
    fn a_dropped_voice_stops_its_sentence() {
        let mut v = Voice::plain();
        v.say = vec!["sleep".into()];
        v.say("5");
        let pid = v.child.as_ref().unwrap().0.id().to_string();
        drop(v);
        let mut alive = Command::new("kill");
        alive.args(["-0", &pid]).stderr(Stdio::null());
        assert!(!alive.status().unwrap().success());
    }

    #[test]
    fn a_missing_folder_is_an_error() {
        assert!(index(Path::new("/nonexistent/voice")).is_err());
    }
}
