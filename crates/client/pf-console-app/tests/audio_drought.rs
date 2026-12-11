//! What the audio stage does while the wire is quiet, driven the way the audio pump drives it:
//! a packet, then quiet ticks a protocol frame apart in real time.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{bail, Result};
use pf_console_app::core::media::{AudioFormat, AudioSink, Samples};
use pf_console_app::session::audio::{AudioStage, SAMPLE_RATE};
use pf_console_app::session::pump::AudioFeed;
use punktfunk_core::audio::AudioLayout;

/// Keeps the stamp of every buffer fed as a packet, counts concealed buffers and late-packet
/// reports, and reports an empty ring.
#[derive(Default)]
struct Sink {
    fed: Mutex<Vec<u64>>,
    concealed: AtomicU32,
    late: AtomicU32,
}

impl AudioSink for Sink {
    fn name(&self) -> &'static str {
        "sink"
    }

    fn format(&self) -> AudioFormat {
        AudioFormat::PcmF32 {
            channels: 2,
            sample_rate: SAMPLE_RATE,
        }
    }

    fn feed(&self, samples: Samples<'_>, host_pts_ns: u64) -> Result<()> {
        let Samples::F32(_) = samples else {
            bail!("the sink takes PCM");
        };
        self.fed.lock().unwrap().push(host_pts_ns);
        Ok(())
    }

    fn conceal(&self, _samples: Samples<'_>) -> Result<()> {
        self.concealed.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn late_packets(&self) {
        self.late.fetch_add(1, Ordering::Relaxed);
    }

    fn depth_ms(&self) -> Option<i64> {
        Some(0)
    }
}

fn packet(encoder: &mut opus::Encoder) -> Vec<u8> {
    let frame = vec![0.25f32; 240 * 2];
    let mut out = [0u8; 1500];
    let n = encoder.encode_float(&frame, &mut out).unwrap();
    out[..n].to_vec()
}

/// A stage over `sink` that has played packet 0 and then heard nothing for three frames, with
/// two quiet ticks after that.
fn after_a_quiet_wire(sink: &Arc<Sink>, encoder: &mut opus::Encoder) -> AudioStage {
    let mut stage = AudioStage::new(sink.clone(), 2, AudioLayout::Standard.wire()).unwrap();
    AudioFeed::play(&mut stage, 0, 100_000_000, &packet(encoder)).unwrap();
    std::thread::sleep(Duration::from_millis(15));
    AudioFeed::quiet(&mut stage).unwrap();
    AudioFeed::quiet(&mut stage).unwrap();
    stage
}

fn encoder() -> opus::Encoder {
    opus::Encoder::new(
        SAMPLE_RATE,
        opus::Channels::Stereo,
        opus::Application::LowDelay,
    )
    .unwrap()
}

#[test]
fn a_quiet_wire_is_concealed_through_the_sink_not_fed_as_a_packet() {
    let sink = Arc::new(Sink::default());
    let _stage = after_a_quiet_wire(&sink, &mut encoder());
    assert_eq!(sink.concealed.load(Ordering::Relaxed), 2);
    assert_eq!(
        *sink.fed.lock().unwrap(),
        [100_000_000],
        "only the packet was fed"
    );
}

#[test]
fn packets_for_concealed_frames_are_reported_to_the_sink_as_late() {
    let sink = Arc::new(Sink::default());
    let mut encoder = encoder();
    let mut stage = after_a_quiet_wire(&sink, &mut encoder);
    // Seq 1 was only held back: the frames concealed for it were not needed.
    AudioFeed::play(&mut stage, 1, 105_000_000, &packet(&mut encoder)).unwrap();
    assert_eq!(sink.late.load(Ordering::Relaxed), 1);
    assert!(
        sink.fed.lock().unwrap().iter().all(|&pts| pts != 0),
        "nothing is fed stamped 0"
    );
}
