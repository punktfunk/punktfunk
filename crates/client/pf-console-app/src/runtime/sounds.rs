//! The menu's sound fonts on the console's main output, the port a session plays its stream on.

use std::sync::Arc;
use std::thread::JoinHandle;

use anyhow::Result;
use pf_client_core::menu_sound::{player, Sink, RATE};

use crate::platform::{AudioOut, AudioPort};

struct Main(Box<dyn AudioPort>);

impl player::Output for Main {
    fn frames(&self) -> usize {
        self.0.grain_frames()
    }

    fn write(&mut self, pcm: &[f32]) -> Result<()> {
        self.0.write(pcm)
    }
}

/// Where the console sends its sounds, and the thread that holds the port. The thread ends once
/// the console is dropped.
pub(super) fn on_main(audio: Arc<dyn AudioOut>) -> (Sink, Option<JoinHandle<()>>) {
    player::spawn(Box::new(player::embedded), move || {
        Ok(Box::new(Main(audio.open(2, RATE)?)))
    })
}
