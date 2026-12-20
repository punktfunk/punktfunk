//! The Mac's voice: a rendered clip for a sentence that has one, else macOS `say`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use anyhow::{Context, Result};

pub struct Voice {
    /// A sentence's text, and its clip.
    clips: HashMap<String, PathBuf>,
    /// Plays a clip given after these.
    play: Vec<String>,
    /// Says a text given after these.
    say: Vec<String>,
    child: Option<Child>,
}

impl Voice {
    /// The Mac's own voice alone. An English voice: the sentences are English, whatever the Mac
    /// speaks.
    pub fn plain() -> Voice {
        Voice {
            clips: HashMap::new(),
            play: vec!["afplay".into()],
            say: ["say", "-v", "Samantha"].map(String::from).to_vec(),
            child: None,
        }
    }

    /// Reads `dir/index.tsv`, as `pf-say --render-list` writes it: hash, file, text, a tab
    /// between them.
    pub fn from_dir(dir: &Path) -> Result<Voice> {
        let index = dir.join("index.tsv");
        let text =
            std::fs::read_to_string(&index).with_context(|| format!("read {}", index.display()))?;
        let mut voice = Voice::plain();
        for line in text.lines() {
            if let [_, file, said] = line.splitn(3, '\t').collect::<Vec<_>>()[..] {
                voice.clips.insert(said.into(), dir.join(file));
            }
        }
        Ok(voice)
    }

    pub fn clip(&self, text: &str) -> Option<&Path> {
        self.clips.get(text).map(PathBuf::as_path)
    }

    /// Starts saying `text`, and stops what it said before. A note when no clip could say it.
    pub fn say(&mut self, text: &str) -> Option<String> {
        self.stop();
        let clip = self.clip(text).filter(|clip| clip.is_file());
        if let Some(clip) = clip {
            self.child = start(&self.play, clip.as_os_str());
            if self.child.is_some() {
                return None;
            }
        }
        self.child = start(&self.say, text.as_ref());
        Some(format!("no voice clip for {text:?}"))
    }

    pub fn speaking(&mut self) -> bool {
        self.child
            .as_mut()
            .is_some_and(|c| matches!(c.try_wait(), Ok(None)))
    }

    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn start(command: &[String], last: &std::ffi::OsStr) -> Option<Child> {
    let (program, args) = command.split_first()?;
    Command::new(program)
        .args(args)
        .arg(last)
        .stdin(Stdio::null())
        .spawn()
        .ok()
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
        let mut v = Voice::from_dir(&dir).unwrap();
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
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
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
    fn a_missing_folder_is_an_error() {
        assert!(Voice::from_dir(Path::new("/nonexistent/voice")).is_err());
    }
}
