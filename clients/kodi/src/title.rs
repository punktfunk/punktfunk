//! What the shared run loop reads of this client: its names, the box it runs on, its folders.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use pf_console_app::platform::fake::{FakeDisplay, FakePads};
use pf_console_app::platform::{
    DeviceInfo, Display, Lifecycle, Pads, Platform, Storage, SystemEvent, Title, VideoDecoders,
};
use punktfunk_core::input::gamepad::{BTN_A, BTN_B, BTN_X, BTN_Y};

use crate::display::{FbDisplay, Output};
use crate::pads::SdlPads;
use crate::video::{AmlVideo, Plane};

/// The command line the add-on's unit writes.
#[derive(Debug, Default, PartialEq)]
pub struct Options {
    data_dir: PathBuf,
    /// The ALSA device Kodi plays on.
    audio_device: Option<String>,
    /// Kodi's language as a BCP-47 tag.
    language: Option<String>,
    /// Draws into memory and reads no input, to measure drawing while Kodi has the box.
    no_display: bool,
}

impl Options {
    pub fn parse(mut args: impl Iterator<Item = String>) -> Result<Self> {
        let mut options = Self::default();
        while let Some(arg) = args.next() {
            let mut value = || args.next().with_context(|| format!("{arg} takes a value"));
            match arg.as_str() {
                "--data-dir" => options.data_dir = value()?.into(),
                "--audio-device" => options.audio_device = Some(value()?),
                "--language" => options.language = Some(value()?),
                "--no-display" => options.no_display = true,
                _ => bail!("unknown argument {arg}"),
            }
        }
        if options.data_dir.as_os_str().is_empty() {
            bail!("--data-dir is required");
        }
        Ok(options)
    }
}

pub fn platform(options: Options) -> Result<Platform> {
    std::fs::create_dir_all(&options.data_dir)
        .with_context(|| format!("create {}", options.data_dir.display()))?;
    let output = if options.no_display {
        Output::HD60
    } else {
        Output::pick()
    };
    let plane = Arc::new(Plane::new(output.size));
    let video = AmlVideo::new(plane.clone());
    let (display, pads): (Box<dyn Display>, Box<dyn Pads>) = if options.no_display {
        let display = FakeDisplay::new(1920, 1080);
        (Box::new(display), Box::new(FakePads::default()))
    } else {
        let pads = SdlPads::start(options.audio_device)?;
        (Box::new(FbDisplay::open(output, plane)?), Box::new(pads))
    };
    let ui = format!("CPU raster {}x{}", display.size().0, display.size().1);
    Ok(Platform {
        display,
        audio: Arc::new(crate::audio::SdlAudio),
        pads,
        storage: Arc::new(Dir(options.data_dir)),
        lifecycle: Box::new(Unit),
        log: Some(Box::new(std::io::stderr())),
        device: DeviceInfo {
            platform: "coreelec",
            model: model(),
            firmware: os_version(),
            gpu: video.lane_name(punktfunk_core::quic::Codec::H265).into(),
            ui,
            languages: options.language.into_iter().collect(),
            ..DeviceInfo::default()
        },
        video: Arc::new(video),
        title: title(),
    })
}

fn title() -> Title {
    Title {
        app: "punktfunk-kodi",
        version: env!("PUNKTFUNK_VERSION"),
        build: env!("PUNKTFUNK_VERSION").into(),
        shell: pf_console_ui::Platform::Kodi,
        shortcuts: pf_client_core::shortcuts::Client::Kodi,
        name: "Kodi",
        label: "CoreELEC",
        install_dir: None,
        notices: include_bytes!(concat!(env!("OUT_DIR"), "/notices.deflate")),
        face: [BTN_A, BTN_B, BTN_X, BTN_Y],
        own_pads: &[],
        abr_max_mbps: None,
        abr_probe_kbps: None,
    }
}

/// The box's name from its device tree: `UGOOS AM6B`.
fn model() -> String {
    std::fs::read_to_string("/proc/device-tree/model")
        .unwrap_or_default()
        .trim_matches(['\0', '\n', ' '])
        .to_string()
}

fn os_version() -> String {
    std::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|text| {
            let line = text.lines().find_map(|l| l.strip_prefix("VERSION="))?;
            Some(line.trim_matches('"').to_string())
        })
        .unwrap_or_default()
}

struct Dir(PathBuf);

impl Storage for Dir {
    fn data_dir(&self) -> &Path {
        &self.0
    }
}

/// The add-on's systemd unit starts Kodi again once this process ends, however it ends.
struct Unit;

impl Lifecycle for Unit {
    fn hide_splash(&self) {}

    fn poll_events(&mut self, _out: &mut Vec<SystemEvent>) {}

    fn exit(&self) -> ! {
        std::process::exit(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_line_needs_a_data_folder() {
        let parse = |line: &str| Options::parse(line.split_whitespace().map(String::from));
        let options =
            parse("--data-dir /d --audio-device surround71:CARD=A,DEV=0 --language de-DE");
        assert_eq!(
            options.unwrap(),
            Options {
                data_dir: "/d".into(),
                audio_device: Some("surround71:CARD=A,DEV=0".into()),
                language: Some("de-DE".into()),
                no_display: false,
            }
        );
        assert!(parse("").is_err());
        assert!(parse("--data-dir").is_err());
        assert!(parse("--data-dir /d --what").is_err());
    }
}
