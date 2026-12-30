//! Plays the sound fonts: the reader of a font's file, the mixer, and a thread that writes the
//! mix to a host's output.

use super::{Font, Sink, Sound, RATE};
use crate::haptics::{self, Feel};
use anyhow::{ensure, Context, Result};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

/// Frames in one packet of a font's file: 20 ms.
const PACKET: usize = RATE as usize / 50;
/// The samples an Opus decoder puts out before the first one the encoder took in.
const PRE_SKIP: usize = 312;
/// Packets a decoder reads ahead of a clip, for its state to settle. The file is silent there.
const LEAD: usize = 4;
/// The most clips that ring at once.
const VOICES: usize = 10;
/// How fast a level follows its target: 63 % of the way in this many seconds.
const DUCK_S: f32 = 0.07;
const HUSH_S: f32 = 0.08;
/// The fade once the console is gone. A stream may wait for this output, so it is over in 70 ms.
const GONE_S: f32 = 0.01;
/// A tick's share of its level on a controller's speaker. That speaker is small and in the
/// hands, and a television is neither.
const TICK_GAIN: f32 = 0.5;
/// Under this a fading voice is silent: -60 dB.
const SILENT: f32 = 0.001;
/// How long the output stays open after the last sound. An open output keeps a PC awake.
const IDLE: Duration = Duration::from_secs(8);

/// The font's file as this build carries it.
pub fn embedded(font: Font) -> Option<Vec<u8>> {
    Some(
        match font {
            Font::Original | Font::Click => return None,
            Font::Tape => include_bytes!("../../assets/menu-sounds/tape.opus").as_slice(),
            Font::Chimes => include_bytes!("../../assets/menu-sounds/chimes.opus"),
            Font::Bells => include_bytes!("../../assets/menu-sounds/bells.opus"),
            Font::Bowls => include_bytes!("../../assets/menu-sounds/bowls.opus"),
            Font::Nebula => include_bytes!("../../assets/menu-sounds/nebula.opus"),
            Font::Eternal => include_bytes!("../../assets/menu-sounds/eternal.opus"),
            Font::Signal => include_bytes!("../../assets/menu-sounds/signal.opus"),
        }
        .to_vec(),
    )
}

/// Reads a font's file: [`embedded`], or the host's own way to it.
pub type Load = Box<dyn Fn(Font) -> Option<Vec<u8>> + Send>;

/// The audio packets of an Ogg Opus file.
struct Packets {
    data: Vec<u8>,
    /// Where each packet ends in `data`.
    ends: Vec<usize>,
}

impl Packets {
    /// Every page holds a count of segments, their lengths, then the segments. A segment
    /// shorter than 255 bytes ends its packet.
    fn read(file: &[u8]) -> Result<Packets> {
        let (mut data, mut ends, mut at) = (Vec::with_capacity(file.len()), Vec::new(), 0);
        while at < file.len() {
            let page = &file[at..];
            ensure!(
                page.starts_with(b"OggS") && page.len() > 27,
                "read an Ogg page at {at}"
            );
            let body = 27 + usize::from(page[26]);
            let lacing = page.get(27..body).context("read an Ogg segment table")?;
            let mut from = body;
            for &len in lacing {
                let to = from + usize::from(len);
                data.extend_from_slice(page.get(from..to).context("read an Ogg segment")?);
                if len < 255 {
                    ends.push(data.len());
                }
                from = to;
            }
            at += from;
        }
        // The file's own two packets: the stream's head and its tags.
        ensure!(ends.len() > 2, "find audio in the font's file");
        let head = ends[1];
        data.drain(..head);
        let ends = ends[2..].iter().map(|end| end - head).collect();
        Ok(Packets { data, ends })
    }

    fn get(&self, i: usize) -> Option<&[u8]> {
        let from = match i {
            0 => 0,
            _ => *self.ends.get(i - 1)?,
        };
        self.data.get(from..*self.ends.get(i)?)
    }
}

/// One sound that plays: a clip, decoded a packet at a time, or a tick.
struct Voice {
    /// The font's file and the decoder of this clip. `None` for a tick: `pcm` is all of it.
    clip: Option<(Arc<Packets>, opus::Decoder)>,
    /// The packet to decode next.
    next: usize,
    pcm: Vec<f32>,
    /// The frame of `pcm` to play next.
    at: usize,
    /// Frames of the sound still to play.
    left: usize,
    level: f32,
    target: f32,
    /// The share of the way to `target` that `level` goes per frame.
    follow: f32,
}

impl Voice {
    /// `pcm` at `gain`, all of it.
    fn tick(pcm: Vec<f32>, gain: f32) -> Voice {
        Voice {
            clip: None,
            next: 0,
            at: 0,
            left: pcm.len() / 2,
            pcm,
            level: gain,
            target: gain,
            follow: follow(DUCK_S),
        }
    }

    /// The clip at `span` of a font's file, at `gain`.
    fn new(packets: Arc<Packets>, (start, frames): (u32, u32), gain: f32) -> Result<Voice> {
        let decoder = opus::Decoder::new(RATE, opus::Channels::Stereo).context("Opus decoder")?;
        let mut voice = Voice {
            clip: Some((packets, decoder)),
            next: start as usize - LEAD,
            left: frames as usize,
            ..Voice::tick(vec![0.0; PACKET * 2], gain)
        };
        for _ in 0..=LEAD {
            voice.decode()?;
        }
        voice.at = PRE_SKIP;
        Ok(voice)
    }

    fn decode(&mut self) -> Result<()> {
        let (packets, decoder) = self.clip.as_mut().context("decode a tick")?;
        let packet = packets.get(self.next).context("find a clip's packet")?;
        let frames = decoder.decode_float(packet, &mut self.pcm, false)?;
        ensure!(frames == PACKET, "read a 20 ms packet, not {frames} frames");
        (self.next, self.at) = (self.next + 1, 0);
        Ok(())
    }

    /// Adds the voice to `out`. `false` once it is over.
    fn mix(&mut self, out: &mut [f32]) -> bool {
        for frame in out.chunks_exact_mut(2) {
            if self.left == 0 || (self.target == 0.0 && self.level < SILENT) {
                return false;
            }
            if self.at * 2 == self.pcm.len() && self.decode().is_err() {
                return false;
            }
            self.level += (self.target - self.level) * self.follow;
            frame[0] += self.pcm[self.at * 2] * self.level;
            frame[1] += self.pcm[self.at * 2 + 1] * self.level;
            self.at += 1;
            self.left -= 1;
        }
        true
    }
}

fn follow(seconds: f32) -> f32 {
    1.0 - (-1.0 / (RATE as f32 * seconds)).exp()
}

/// Mixes the console's sounds to stereo. The host calls [`Mixer::take`] with each [`Sound`] and
/// [`Mixer::fill`] for each buffer.
pub struct Mixer {
    load: Load,
    /// The font read last: a picker's preview reads others, one at a time.
    font: Option<(Font, Arc<Packets>)>,
    voices: Vec<Voice>,
}

impl Mixer {
    pub fn new(load: Load) -> Mixer {
        Mixer {
            load,
            font: None,
            voices: Vec::new(),
        }
    }

    pub fn take(&mut self, sound: Sound) {
        let (font, voice, leaves) = match sound {
            Sound::Hush => return self.hush(HUSH_S),
            // A tick is over before the next one, and ducks nothing.
            Sound::Tick { cue, gain } => {
                let feel = Feel {
                    gain,
                    ..Feel::pad(cue)
                };
                let tick = Voice::tick(haptics::speaker(&feel, RATE), TICK_GAIN);
                (Font::Click, Ok(tick), 1.0)
            }
            Sound::Play { font, clip, gain } => {
                let Some(span) = clip.span(font) else { return };
                let packets = self.packets(font);
                let voice = packets.and_then(|p| Voice::new(p, span, gain));
                (font, voice, clip.leaves())
            }
        };
        match voice {
            Ok(voice) => {
                for v in &mut self.voices {
                    v.target *= leaves;
                }
                if self.voices.len() == VOICES {
                    self.voices.remove(0);
                }
                self.voices.push(voice);
            }
            Err(e) => {
                let error = format!("{e:#}");
                tracing::warn!(font = font.id(), error, "menu sound did not play");
            }
        }
    }

    fn hush(&mut self, seconds: f32) {
        for v in &mut self.voices {
            (v.target, v.follow) = (0.0, follow(seconds));
        }
    }

    fn packets(&mut self, font: Font) -> Result<Arc<Packets>> {
        if let Some((_, packets)) = self.font.as_ref().filter(|(f, _)| *f == font) {
            return Ok(packets.clone());
        }
        let file = (self.load)(font).context("find the font's file")?;
        let packets = Arc::new(Packets::read(&file)?);
        self.font = Some((font, packets.clone()));
        Ok(packets)
    }

    /// The next stretch of the mix into `out`, interleaved stereo at [`RATE`]. `false` when
    /// nothing plays, and `out` is silence.
    pub fn fill(&mut self, out: &mut [f32]) -> bool {
        out.fill(0.0);
        if self.voices.is_empty() {
            return false;
        }
        self.voices.retain_mut(|v| v.mix(out));
        for s in out {
            *s = limit(*s);
        }
        true
    }
}

/// Rounds off what goes over 0.8, so clips that peak together never clip.
fn limit(s: f32) -> f32 {
    const KNEE: f32 = 0.8;
    match s.abs() {
        a if a <= KNEE => s,
        a => (KNEE + (1.0 - KNEE) * ((a - KNEE) / (1.0 - KNEE)).tanh()).copysign(s),
    }
}

/// A host's main output, stereo f32 at [`RATE`].
pub trait Output {
    /// Frames in one [`Self::write`].
    fn frames(&self) -> usize;

    /// Plays one buffer. Blocks until the device has room for the next.
    fn write(&mut self, pcm: &[f32]) -> Result<()>;
}

/// Starts the thread that plays the console's sounds on what `open` opens. The output opens
/// with the first sound and closes after [`IDLE`], or at once when a stream takes over. The
/// thread ends when the console drops the sink, for a host whose stream needs the same output.
pub fn spawn(
    load: Load,
    open: impl Fn() -> Result<Box<dyn Output>> + Send + 'static,
) -> (Sink, Option<JoinHandle<()>>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("pf-menu-sound".into())
        .spawn(move || {
            let mut mixer = Mixer::new(load);
            while let Ok(sound) = rx.recv() {
                if sound == Sound::Hush {
                    continue;
                }
                mixer.take(sound);
                if let Err(e) = play(&mut mixer, &rx, &open) {
                    mixer.voices.clear();
                    tracing::warn!(error = %format!("{e:#}"), "menu sounds stopped");
                }
            }
        });
    let thread = spawned
        .inspect_err(|e| tracing::warn!(error = %e, "menu sound thread did not start"))
        .ok();
    let tx = std::sync::Mutex::new(tx);
    let sink: Sink = Arc::new(move |sound| {
        if let Ok(tx) = tx.lock() {
            // A thread that did not start takes nothing: the menu is silent.
            let _ = tx.send(sound);
        }
    });
    (sink, thread)
}

/// Frames in one write to a desktop's player: 5 ms, as a stream's packets are.
#[cfg(desktop)]
const CHUNK: usize = RATE as usize / 200;
/// A writer this far behind starts its clock again instead of catching up.
#[cfg(desktop)]
const CATCH_UP: Duration = Duration::from_millis(100);

/// The device a stream plays on. Its player never blocks, so each write waits for its time.
#[cfg(desktop)]
struct Desktop {
    player: crate::audio::AudioPlayer,
    due: std::time::Instant,
}

#[cfg(desktop)]
impl Output for Desktop {
    fn frames(&self) -> usize {
        CHUNK
    }

    fn write(&mut self, pcm: &[f32]) -> Result<()> {
        let mut chunk = self.player.take_buffer();
        chunk.clear();
        chunk.extend_from_slice(pcm);
        self.player.push(chunk);
        self.due += Duration::from_secs(CHUNK as u64) / RATE;
        if self.due.elapsed() > CATCH_UP {
            self.due = std::time::Instant::now();
        }
        std::thread::sleep(
            self.due
                .saturating_duration_since(std::time::Instant::now()),
        );
        Ok(())
    }
}

/// Plays the console's sounds on the audio device the player chose for streams.
#[cfg(desktop)]
pub fn on_desktop() -> Sink {
    use punktfunk_core::audio::{plane::PlaneFormat, AudioPlayout};
    let open = || -> Result<Box<dyn Output>> {
        let codec = punktfunk_core::quic::AUDIO_CODEC_OPUS;
        let playout = AudioPlayout {
            tuning: crate::audio::TUNING,
            format: PlaneFormat::from_welcome(codec, RATE, 16, 2, 0, 0),
        };
        let format = crate::audio::PlaybackFormat {
            channels: 2,
            rate_hz: RATE,
            frame_us: (CHUNK * 1_000_000 / RATE as usize) as u32,
        };
        let title = pf_l10n::client::player_menu_sounds();
        Ok(Box::new(Desktop {
            player: crate::audio::AudioPlayer::spawn(format, playout.jitter(), Some(title))?,
            due: std::time::Instant::now(),
        }))
    };
    spawn(Box::new(embedded), open).0
}

/// Plays until the output has been silent for [`IDLE`], or a hush has faded out.
fn play(
    mixer: &mut Mixer,
    rx: &Receiver<Sound>,
    open: &impl Fn() -> Result<Box<dyn Output>>,
) -> Result<()> {
    let mut out = open().context("open the main output")?;
    let mut pcm = vec![0.0; out.frames() * 2];
    let grain = Duration::from_secs(out.frames() as u64) / RATE;
    let (mut quiet, mut hushed, mut gone) = (Duration::ZERO, false, false);
    while quiet < IDLE {
        loop {
            match rx.try_recv() {
                Ok(sound) => {
                    hushed = sound == Sound::Hush;
                    mixer.take(sound);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    if !std::mem::replace(&mut gone, true) {
                        mixer.hush(GONE_S);
                    }
                    break;
                }
            }
        }
        quiet = match mixer.fill(&mut pcm) {
            true => Duration::ZERO,
            false if hushed || gone => return Ok(()),
            false => quiet + grain,
        };
        out.write(&pcm).context("write to the main output")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::{Takes, CONFIRM};
    use super::*;
    use crate::menu_nav::MenuPulse;
    use std::sync::mpsc::RecvTimeoutError;

    fn peak(pcm: &[f32]) -> f32 {
        pcm.iter().fold(0.0, |p, s| s.abs().max(p))
    }

    /// Every clip of every font decodes, is heard from its first 60 ms on, ends when its span
    /// does, and never clips. A step is at its loudest in those 60 ms.
    #[test]
    fn every_clip_plays() {
        let mut mixer = Mixer::new(Box::new(embedded));
        for font in &Font::ALL[2..] {
            for i in 0..=super::super::FAIL {
                let clip = super::super::Clip(i);
                let (_, frames) = clip.span(*font).unwrap();
                mixer.take(Sound::Play {
                    font: *font,
                    clip,
                    gain: 1.0,
                });
                let mut head = vec![0.0; RATE as usize / 1000 * 60 * 2];
                assert!(mixer.fill(&mut head));
                assert!(peak(&head) > 0.003, "{font:?} {i}: {}", peak(&head));
                let mut rest = vec![0.0; frames as usize * 2];
                mixer.fill(&mut rest);
                assert!(peak(&head).max(peak(&rest)) < 1.0, "{font:?} {i}");
                assert!(
                    i >= CONFIRM || peak(&head) > peak(&rest),
                    "{font:?} {i} is late"
                );
                assert!(!mixer.fill(&mut head), "{font:?} {i} still plays");
            }
        }
    }

    /// The oldest voice makes room, a launch ducks what rings, and a hush ends it all.
    #[test]
    fn sounds_overlap_until_hushed() {
        let mut mixer = Mixer::new(Box::new(embedded));
        let mut takes = Takes::default();
        let mut play = |mixer: &mut Mixer, cue| {
            let clip = takes.clip(cue, 0);
            mixer.take(Sound::Play {
                font: Font::Bowls,
                clip,
                gain: 1.0,
            });
        };
        for _ in 0..VOICES + 3 {
            play(&mut mixer, MenuPulse::Move);
        }
        assert_eq!(mixer.voices.len(), VOICES);
        assert!(mixer.voices[0].target < 0.1 && mixer.voices[VOICES - 1].target == 1.0);
        play(&mut mixer, MenuPulse::Launch);
        assert_eq!(mixer.voices[VOICES - 2].target, 0.12);
        let mut pcm = vec![0.0; RATE as usize / 10 * 2];
        assert!(mixer.fill(&mut pcm) && peak(&pcm) <= 1.0);
        mixer.take(Sound::Hush);
        for _ in 0..30 {
            mixer.fill(&mut pcm);
        }
        assert!(mixer.voices.is_empty());
    }

    /// Click needs no file: a cue is the tick of a controller's speaker, quieter, and over
    /// when the tick is.
    #[test]
    fn a_tick_plays_without_a_file() {
        let mut mixer = Mixer::new(Box::new(|_| None));
        for cue in MenuPulse::ALL {
            mixer.take(Sound::Tick { cue, gain: 1.0 });
            let tick = haptics::speaker(&Feel::pad(cue), RATE);
            let mut pcm = vec![0.0; tick.len() + 2];
            assert!(mixer.fill(&mut pcm), "{cue:?}");
            let most = peak(&tick) * TICK_GAIN;
            assert!((peak(&pcm) - most).abs() < most * 0.05, "{cue:?}");
            assert!(!mixer.fill(&mut pcm), "{cue:?} still plays");
        }
    }

    /// The output opens with a sound and not before, and closes once a hush has faded out.
    #[test]
    fn the_output_opens_for_a_sound_and_closes_for_a_stream() {
        struct Tap(std::sync::mpsc::Sender<&'static str>);
        impl Output for Tap {
            fn frames(&self) -> usize {
                480
            }
            fn write(&mut self, pcm: &[f32]) -> Result<()> {
                if peak(pcm) > 0.0 {
                    let _ = self.0.send("heard");
                }
                Ok(())
            }
        }
        impl Drop for Tap {
            fn drop(&mut self) {
                let _ = self.0.send("closed");
            }
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let (sink, thread) = spawn(Box::new(embedded), move || {
            tx.send("open")?;
            Ok(Box::new(Tap(tx.clone())))
        });
        let next = || rx.recv_timeout(Duration::from_secs(10)).expect("a step");
        sink(Sound::Hush);
        let clip = super::super::Clip(0);
        sink(Sound::Play {
            font: Font::Tape,
            clip,
            gain: 1.0,
        });
        assert_eq!((next(), next()), ("open", "heard"));
        sink(Sound::Hush);
        while next() != "closed" {}
        let silent = rx.recv_timeout(Duration::from_millis(50));
        assert_eq!(silent, Err(RecvTimeoutError::Timeout));
        // A console that goes away mid-sound takes the thread along.
        sink(Sound::Play {
            font: Font::Tape,
            clip,
            gain: 1.0,
        });
        assert_eq!((next(), next()), ("open", "heard"));
        drop(sink);
        thread.expect("a thread").join().expect("no panic");
    }

    /// A direction held for ten seconds, a repeat every 160 ms: the last six steps are no
    /// louder than the first six, the limiter stays idle, and no more than two steps sound at
    /// one moment. A step sounds while it is within 20 dB of a step's loudest 10 ms.
    #[test]
    fn a_held_direction_stays_level() {
        const EVERY: usize = RATE as usize * 160 / 1000 * 2;
        const GRAIN: usize = RATE as usize / 100 * 2;
        // What the console plays a repeat at.
        const REPEAT: f32 = 0.6;
        // `from` steps into a hold, `count` steps: each at `gain(i)`, the mix a step long.
        let held = |font, screen, from: usize, count: usize, gain: &dyn Fn(usize) -> f32| {
            let mut mixer = Mixer::new(Box::new(embedded));
            let mut takes = Takes::default();
            for _ in 0..from {
                takes.clip(MenuPulse::Move, screen);
            }
            let mut mix = vec![0.0; count * EVERY];
            for (i, step) in mix.chunks_exact_mut(EVERY).enumerate() {
                let clip = takes.clip(MenuPulse::Move, screen);
                let gain = gain(i);
                mixer.take(Sound::Play { font, clip, gain });
                mixer.fill(step);
            }
            mix
        };
        let power = |pcm: &[f32]| pcm.iter().map(|s| s * s).sum::<f32>() / pcm.len() as f32;
        for font in Font::ALL.into_iter().skip(2) {
            for screen in 0..3 {
                let mix = held(font, screen, 0, 62, &|_| REPEAT);
                let grew = 10.0 * (power(&mix[56 * EVERY..]) / power(&mix[..6 * EVERY])).log10();
                assert!(grew < 0.1, "{font:?} {screen}: {grew} dB louder");
                assert!(peak(&mix) < 0.8, "{font:?} {screen}: {}", peak(&mix));
                // Each take by itself, under the nine steps after it: a tenth voice is dropped.
                let alone: Vec<Vec<f32>> = (0..4)
                    .map(|take| {
                        let only = |i: usize| if i == 0 { REPEAT } else { 0.0 };
                        let mix = held(font, screen, take, 10, &only);
                        mix.chunks_exact(GRAIN).map(power).collect()
                    })
                    .collect();
                let top = alone.iter().flatten().cloned().fold(0.0, f32::max);
                let grains = EVERY / GRAIN;
                for (now, at) in (0..4).flat_map(|now| (0..grains).map(move |at| (now, at))) {
                    let sounds = |ago: &usize| alone[(now + 4 - ago % 4) % 4][ago * grains + at];
                    let together = (0..10).filter(|ago| sounds(ago) > top / 100.0).count();
                    assert!(together <= 2, "{font:?} {screen}: {together} steps at once");
                }
            }
        }
    }

    /// The fonts together stay under the room the apps give them: 6 MB.
    #[test]
    fn the_fonts_stay_small() {
        let fonts = Font::ALL.into_iter().filter_map(embedded);
        let bytes: usize = fonts.map(|file| file.len()).sum();
        assert!(bytes < 6 << 20, "{bytes} bytes");
    }

    #[test]
    fn a_broken_file_is_an_error() {
        let whole = embedded(Font::Tape).unwrap();
        assert!(Packets::read(&whole).is_ok());
        for cut in [0, 20, 40, whole.len() - 10] {
            assert!(Packets::read(&whole[..cut]).is_err(), "{cut}");
        }
    }
}
