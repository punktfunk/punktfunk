//! The framebuffer the UI draws in, above the kernel's video plane.
//!
//! Skia rasters on the CPU into memory of its own, and a finished frame is copied to the page
//! that is not on screen: a blend reads what it draws over, and reading a framebuffer is slow.

use std::fs::File;
use std::os::fd::AsRawFd as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{ensure, Context, Result};
use pf_console_app::platform::{Display, Fit, FrameReport, Refresh, Rgba};
use skia_safe::{AlphaType, Canvas, Color, ColorType, ImageInfo, Surface};

use crate::video::{realtime_ns, Plane};

const FBIOGET_VSCREENINFO: u32 = 0x4600;
const FBIOPAN_DISPLAY: u32 = 0x4606;
const FBIO_WAITFORVSYNC: u32 = 0x4004_4620;

/// `struct fb_var_screeninfo` is 40 words. These are the ones read or written here.
type VarInfo = [u32; 40];
const XRES: usize = 0;
const YRES: usize = 1;
const YRES_VIRTUAL: usize = 3;
const YOFFSET: usize = 5;
const BITS_PER_PIXEL: usize = 6;

/// What the box puts out. The video plane is placed in these pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Output {
    pub size: (u32, u32),
    refresh: Refresh,
}

impl Output {
    pub const HD60: Self = Self {
        size: (1920, 1080),
        refresh: Refresh(60_000),
    };

    /// The mode the box is in, or 1080p60 where Kodi left it in a film's: a stream at 24 Hz or
    /// interlaced is no use to play on.
    pub fn pick() -> Self {
        let read = || std::fs::read_to_string("/sys/class/display/vinfo").unwrap_or_default();
        let film = Self::parse(&read()).is_some_and(|(output, name)| {
            output.refresh.hz() < 50 || !name.contains('p') // `1080i60hz`
        });
        if film {
            if let Err(e) = std::fs::write("/sys/class/display/mode", "1080p60hz") {
                tracing::warn!(error = %e, "display mode not changed");
            }
        }
        Self::parse(&read()).map_or(Self::HD60, |(output, _)| output)
    }

    /// The mode in the driver's `key: value` listing, and its name.
    fn parse(vinfo: &str) -> Option<(Self, &str)> {
        let value = |key: &str| {
            vinfo.lines().find_map(|line| {
                let (k, v) = line.split_once(':')?;
                (k.trim() == key).then(|| v.trim())
            })
        };
        let number = |key: &str| value(key)?.parse::<u32>().ok().filter(|n| *n > 0);
        let output = Self {
            size: (number("width")?, number("height")?),
            refresh: Refresh(number("sync_duration_num")? * 1000 / number("sync_duration_den")?),
        };
        Some((output, value("name")?))
    }
}

pub struct FbDisplay {
    fb: File,
    /// Every page. Mapped until the process ends.
    pixels: &'static mut [u8],
    stride: usize,
    var: VarInfo,
    /// The page on screen.
    page: u32,
    /// A pan returns at the refresh that shows the page. Where it returns at once, the display
    /// waits for the refresh itself.
    pan_waits: bool,
    surface: Surface,
    output: Output,
    plane: Arc<Plane>,
    stream: bool,
    ui: bool,
    /// The page on screen is transparent from corner to corner.
    clear: bool,
    last: Instant,
}

impl FbDisplay {
    pub fn open(output: Output, plane: Arc<Plane>) -> Result<Self> {
        let fb = File::options()
            .read(true)
            .write(true)
            .open("/dev/fb0")
            .context("open /dev/fb0")?;
        let mut var: VarInfo = [0; 40];
        ioctl(&fb, FBIOGET_VSCREENINFO, &mut var).context("read the framebuffer's mode")?;
        let stride: usize = std::fs::read_to_string("/sys/class/graphics/fb0/stride")
            .context("read the framebuffer's stride")?
            .trim()
            .parse()
            .context("read the framebuffer's stride")?;
        ensure!(
            var[BITS_PER_PIXEL] == 32 && stride >= var[XRES] as usize * 4,
            "framebuffer of {} bits a pixel, {stride} bytes a line",
            var[BITS_PER_PIXEL]
        );
        let len = stride * var[YRES_VIRTUAL] as usize;
        // SAFETY: a shared mapping of the whole framebuffer, which `fb` stays open for.
        let map = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fb.as_raw_fd(),
                0,
            )
        };
        ensure!(
            map != libc::MAP_FAILED,
            "map the framebuffer: {}",
            std::io::Error::last_os_error()
        );
        // SAFETY: `map` is `len` bytes, never unmapped, and this is the only reference to them.
        let pixels = unsafe { std::slice::from_raw_parts_mut(map.cast::<u8>(), len) };
        let info = ImageInfo::new(
            (var[XRES] as i32, var[YRES] as i32),
            ColorType::BGRA8888,
            AlphaType::Premul,
            None,
        );
        let surface = skia_safe::surfaces::raster(&info, None, None).context("raster surface")?;
        let mut display = Self {
            fb,
            pixels,
            stride,
            page: 0,
            var,
            pan_waits: true,
            surface,
            output,
            plane,
            stream: false,
            ui: true,
            clear: false,
            last: Instant::now(),
        };
        display.surface.canvas().clear(Color::BLACK);
        // The kernel may skip the first pan, and the second ends at a refresh if pans wait. Two
        // more that wait take two refreshes then.
        display.flip()?;
        display.flip()?;
        let started = Instant::now();
        display.flip()?;
        display.flip()?;
        display.pan_waits = started.elapsed() > display.period() * 3 / 2;
        Ok(display)
    }

    fn period(&self) -> Duration {
        Duration::from_nanos(self.output.refresh.period_ns())
    }

    /// Shows the surface at the next refresh, and returns then.
    fn flip(&mut self) -> Result<()> {
        let pages = (self.var[YRES_VIRTUAL] / self.var[YRES].max(1)).max(1);
        let next = (self.page + 1) % pages;
        let first = next as usize * self.var[YRES] as usize * self.stride;
        let drawn = self.surface.peek_pixels().context("read the surface")?;
        let from = drawn.bytes().context("read the surface")?;
        let row = self.var[XRES] as usize * 4;
        for (to, from) in
            (self.pixels[first..].chunks_exact_mut(self.stride)).zip(from.chunks(drawn.row_bytes()))
        {
            to[..row].copy_from_slice(&from[..row]);
        }
        drop(drawn);
        self.var[YOFFSET] = next * self.var[YRES];
        self.page = next;
        self.show_page()
    }

    /// Shows the current page, again if it is up already, and returns at the refresh. A kernel
    /// whose pans wait may return from `FBIO_WAITFORVSYNC` at once, so only the others use it.
    fn show_page(&mut self) -> Result<()> {
        ioctl(&self.fb, FBIOPAN_DISPLAY, &mut self.var).context("show the framebuffer page")?;
        if !self.pan_waits {
            ioctl(&self.fb, FBIO_WAITFORVSYNC, &mut 0u32).context("wait for the display")?;
        }
        Ok(())
    }
}

impl Display for FbDisplay {
    fn size(&self) -> (u32, u32) {
        (self.var[XRES], self.var[YRES])
    }

    fn refresh(&self) -> Refresh {
        self.output.refresh
    }

    fn frame(&mut self, ui: &mut dyn FnMut(&Canvas)) -> Result<FrameReport> {
        let draws = self.ui || !self.stream;
        if draws || !self.clear {
            let canvas = self.surface.canvas();
            // The console covers every pixel of a surface that no stream lies under.
            if self.stream {
                canvas.clear(Color::TRANSPARENT);
            }
            if draws {
                ui(canvas);
            }
        }
        // The plane shows its newest picture at the refresh this waits for, UI or not.
        let mut given = self.plane.take();
        if draws || !self.clear {
            self.flip()?;
            self.clear = !draws;
        } else {
            self.show_page()?;
        }
        let period = self.period();
        let missed = self.last.elapsed() > period * 3 / 2;
        self.last = Instant::now();
        let Some(shown) = given.pop().filter(|_| self.stream) else {
            return Ok(FrameReport {
                missed,
                ..FrameReport::default()
            });
        };
        let now_ns = realtime_ns();
        self.plane.shown(shown, now_ns);
        Ok(FrameReport {
            missed,
            new_picture: true,
            decode_to_present_us: Some((now_ns.saturating_sub(shown.decoded_ns) / 1000) as u32),
            replaced: given.len() as u32,
            ..FrameReport::default()
        })
    }

    fn wait_picture(&self, timeout: Duration) -> bool {
        self.plane.wait(timeout)
    }

    fn set_stream(&mut self, on: bool, fit: Fit) {
        self.stream = on;
        self.clear = false;
        self.plane.set_fit(fit);
    }

    fn set_ui_layer(&mut self, on: bool) {
        self.ui = on;
    }

    /// The UI alone: the kernel keeps the video plane's pictures to itself.
    fn read_back(&mut self) -> Result<Option<Rgba>> {
        let (width, height) = self.size();
        let info = ImageInfo::new(
            (width as i32, height as i32),
            ColorType::RGBA8888,
            AlphaType::Unpremul,
            None,
        );
        let mut pixels = vec![0u8; width as usize * height as usize * 4];
        let read = (self.surface).read_pixels(&info, &mut pixels, width as usize * 4, (0, 0));
        Ok(read.then_some(Rgba {
            width,
            height,
            pixels,
        }))
    }
}

/// `T` must be what the kernel reads and writes for `request`.
fn ioctl<T>(fb: &File, request: u32, arg: &mut T) -> std::io::Result<()> {
    // SAFETY: `fb` is an open framebuffer and `arg` a live, exclusively borrowed `T` as long as
    // the kernel's struct for `request`.
    match unsafe { libc::ioctl(fb.as_raw_fd(), request as _, std::ptr::from_mut(arg)) } {
        r if r < 0 => Err(std::io::Error::last_os_error()),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The listing of a kernel 5.15 box, cut to its first lines.
    const VINFO: &str = "current vinfo:
    name:                  1080p60hz
    mode:                  0
    frac:                  0
    width:                 1920
    height:                1080
    field_height:          1080
    sync_duration_num:     60000
    sync_duration_den:     1001
";

    #[test]
    fn the_output_comes_from_the_drivers_listing() {
        let (output, name) = Output::parse(VINFO).unwrap();
        assert_eq!(name, "1080p60hz");
        assert_eq!(
            output,
            Output {
                size: (1920, 1080),
                refresh: Refresh(59_940),
            }
        );
        assert_eq!(Output::parse(""), None);
        assert_eq!(Output::parse(&VINFO.replace("1001", "0")), None);
    }
}
