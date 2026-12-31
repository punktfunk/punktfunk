//! The sides of the window as the presenter keeps them. A side is a part of the window that
//! shows one picture; `pf_client_core::sides` decides which part each side has. Per side the
//! presenter keeps the image its CSC pass converted into, the hardware frame a `Redraw` samples
//! again, the software rung's planes, the imports of its decoder's surfaces, a descriptor set
//! of each CSC pass, and where its picture lands.
//!
//! A present names every side. A lone side keeps the direct path: its frame converts straight
//! into the swapchain image wherever [`route`] allows. With several, each side converts into
//! its own image, and every present blits each side's image into its part of the window, so a
//! side with no new frame shows its last picture. [`route`], [`open`] and [`close`] are pinned
//! by the table tests below.

use super::{CpuPlanes, DirectLast, DirectSrc, FrameInput, Held, Retired, Staging, VideoImage};
use ash::vk;
use pf_client_core::sides::{Rect, SideId};
use punktfunk_core::video_fit::VideoFit;

/// How many sides one window draws: each CSC pass holds this many descriptor sets.
pub const MAX_SIDES: usize = 4;

/// One side's part of a present.
pub struct SidePicture<'a> {
    pub side: SideId,
    /// The side's part of the window in the swapchain image's pixels. The presenter cuts it
    /// to the window.
    pub rect: Rect,
    /// A new frame, or `Redraw` to show the side's last picture again.
    pub input: FrameInput<'a>,
}

impl<'a> SidePicture<'a> {
    /// The first side over the whole window, whatever its size.
    pub fn whole(input: FrameInput<'a>) -> SidePicture<'a> {
        SidePicture {
            side: SideId::FIRST,
            rect: Rect {
                x: 0,
                y: 0,
                w: u32::MAX,
                h: u32::MAX,
            },
            input,
        }
    }
}

pub(super) struct SideState {
    pub(super) id: SideId,
    /// Which descriptor set of each CSC pass this side binds. No two open sides share one.
    pub(super) set: usize,
    /// The format of the Y'CbCr pass this side's set was last bound in; `UNDEFINED` until a
    /// picture needed one.
    pub(super) ycbcr_format: vk::Format,
    /// Whether the side's picture is PQ, from its last real frame; `None` while the side has
    /// no picture. [`window_pq`] reads it.
    pub(super) pq: Option<bool>,
    /// The CSC target before the placed blit or filter; a direct frame skips it.
    pub(super) video: Option<VideoImage>,
    /// In-flight hardware frame; released after the next fence wait. A `Redraw` keeps it:
    /// a replay samples it again, so it lives until the next real frame's fence.
    pub(super) held: Option<Held>,
    /// What the last real frame's CSC pass sampled from the CPU planes, so a `Redraw` can
    /// sample them again. `None`: it was another lane's.
    pub(super) cpu_last: Option<DirectLast>,
    /// The video image holds the last real frame's picture, converted for the present HDR
    /// mode. A direct frame never writes the image, and an HDR switch changes the mode.
    pub(super) video_current: bool,
    /// CPU-rung Y/Cb/Cr R8 images. `None` until the first CPU frame.
    pub(super) cpu_planes: Option<CpuPlanes>,
    pub(super) staging: Option<Staging>,
    pub(super) fit: VideoFit,
    /// Wall time of this side's last D3D11 import lookup, for its presenter window line.
    pub(super) import_us: u32,
    /// Extent, frame size and draw path of the last logged placement.
    pub(super) placement_logged: Option<(vk::Extent2D, u32, u32, &'static str)>,
    /// Plane images per decoder surface, imported once per pool generation.
    #[cfg(target_os = "linux")]
    pub(super) imports: crate::dmabuf::ImportCache,
    /// Ring slots imported once per ring generation, not per frame.
    #[cfg(windows)]
    pub(super) imports: crate::d3d11::ImportCache,
    /// The last real fenced D3D11 frame. Kept past a suspend, which drops `held` while
    /// `retained_slot` still names this slot.
    #[cfg(windows)]
    pub(super) parked: Option<crate::d3d11::Parked>,
    /// D3D11 lane: the slot last composited and its picture size, which `Redraw` blits
    /// again. The import cache owns the objects; a newer picture in that slot (a whole
    /// ring of decodes later) is not a visual error.
    #[cfg(windows)]
    pub(super) retained_slot: Option<(crate::d3d11::Imported, u32, u32)>,
}

impl SideState {
    fn new(id: SideId, set: usize) -> SideState {
        SideState {
            id,
            set,
            ycbcr_format: vk::Format::UNDEFINED,
            pq: None,
            video: None,
            held: None,
            cpu_last: None,
            video_current: false,
            cpu_planes: None,
            staging: None,
            fit: VideoFit::default(),
            import_us: 0,
            placement_logged: None,
            imports: Default::default(),
            #[cfg(windows)]
            parked: None,
            #[cfg(windows)]
            retained_slot: None,
        }
    }

    /// Past the fence wait, for a new frame: the held one's reads are done and it goes back.
    pub(super) fn supersede(&mut self) {
        self.held = None;
    }

    /// After the submit of a new frame: hold it, with the planes its CSC pass sampled.
    pub(super) fn park(&mut self, frame: Option<Retired>, planes: Option<DirectLast>) {
        self.held = frame.map(|frame| Held { frame, planes });
    }

    /// The planes a `Redraw` converts again: the held frame's or the CPU planes', while the
    /// video image does not hold their picture.
    pub(super) fn replay(&self) -> Option<DirectLast> {
        if self.video_current {
            return None;
        }
        (self.held.as_ref().and_then(|h| h.planes))
            .or(self.cpu_last.filter(|_| self.cpu_planes.is_some()))
    }

    /// After a CSC pass of this side's planes, into the swapchain image when `direct` and
    /// otherwise into the video image.
    pub(super) fn converted(&mut self, direct: bool) {
        self.video_current = !direct && self.video.is_some();
    }

    /// Let go of the picture: the held frame, the imports that pin its decoder's pool, and the
    /// image. The software planes and the staging buffer stay for the next CPU frame. Only once
    /// no submit reads them. The side then has no say in the window's HDR.
    pub(super) fn drop_picture(&mut self, device: &ash::Device) {
        self.held = None;
        self.imports.destroy_all(device);
        self.cpu_last = None;
        self.video_current = false;
        self.pq = None;
        if let Some(v) = self.video.take() {
            v.destroy(device);
        }
        #[cfg(windows)]
        {
            self.retained_slot = None;
        }
    }

    /// Every object of this side. Only once no submit reads them.
    pub(super) fn destroy(mut self, device: &ash::Device) {
        self.drop_picture(device);
        if let Some(s) = self.staging.take() {
            s.destroy(device);
        }
        if let Some(p) = self.cpu_planes.take() {
            p.destroy(device);
        }
    }
}

/// The index of `side` in `sides`, opened with the lowest free set when it is new. `None` when
/// every set is taken.
pub(super) fn open(sides: &mut Vec<SideState>, side: SideId) -> Option<usize> {
    if let Some(at) = sides.iter().position(|s| s.id == side) {
        return Some(at);
    }
    let set = (0..MAX_SIDES).find(|&set| sides.iter().all(|s| s.set != set))?;
    sides.push(SideState::new(side, set));
    Some(sides.len() - 1)
}

/// `side`, taken out of `sides`: its set is free for the next side.
pub(super) fn close(sides: &mut Vec<SideState>, side: SideId) -> Option<SideState> {
    let at = sides.iter().position(|s| s.id == side)?;
    Some(sides.remove(at))
}

/// The part of a window `extent` big that `rect` asks for, cut to fit inside it.
pub(super) fn area(extent: vk::Extent2D, rect: Rect) -> Rect {
    let x = rect.x.min(extent.width);
    let y = rect.y.min(extent.height);
    Rect {
        x,
        y,
        w: rect.w.min(extent.width - x),
        h: rect.h.min(extent.height - y),
    }
}

/// The window is HDR while every side with a picture shows PQ and at least one does. A side
/// with no picture (`None`: it shows the console, or its stream has not shown a frame) has no
/// say: a PQ picture beside the console is not tone-mapped.
pub(super) fn window_pq(pictures: impl IntoIterator<Item = Option<bool>>) -> bool {
    let mut pq = pictures.into_iter().flatten().peekable();
    pq.peek().is_some() && pq.all(|pq| pq)
}

/// How a side's picture reaches the swapchain image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Route {
    /// The CSC pass draws straight into the swapchain image, at the picture's place.
    Direct,
    /// Into the side's image, then the scale pass (`scale.rs`) places it: the filter ladder
    /// or the upscaler.
    Filtered,
    /// Into the side's image, or from a D3D11 RGB slot, then a blit places it.
    Blit,
}

/// What a side's route is chosen from, for a picture that lands somewhere.
#[derive(Clone, Copy)]
pub(super) struct RouteFacts {
    /// Sides in this present.
    pub(super) sides: usize,
    /// `knobs.direct_present`.
    pub(super) direct_knob: bool,
    /// The planes this frame's CSC samples; `None` for a D3D11 slot or nothing to replay.
    pub(super) src: Option<DirectSrc>,
    /// The picture is a D3D11 RGB slot, which the composite reads itself.
    pub(super) from_slot: bool,
    /// Every swapchain image has its overlay framebuffer, which the shader passes draw through.
    pub(super) targets_ready: bool,
    /// The placement takes a scale shader ([`crate::scale::filter_for`]): a fractional
    /// scale, or growth with the upscaler on.
    pub(super) filtered: bool,
    /// The placement samples the whole picture, uncropped.
    pub(super) whole: bool,
}

/// A lone side takes the scale pass where its placement needs a shader, and otherwise the
/// direct pass wherever its planes, the knob and the targets allow. Several sides always
/// blit: the direct and scale passes clear the whole swapchain image around their one picture.
pub(super) fn route(f: RouteFacts) -> Route {
    let lone = f.sides == 1;
    if lone && f.targets_ready && !f.from_slot && f.filtered {
        return Route::Filtered;
    }
    // The conversion pipe takes the video image and a blit: `DirectPass` has no pipeline for
    // its layout.
    let planes = f.src.is_some_and(|s| s != DirectSrc::NativeYcbcr);
    if lone && f.direct_knob && planes && f.targets_ready && !f.from_slot && f.whole {
        Route::Direct
    } else {
        Route::Blit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One side that meets every condition of the direct pass: the knob on, planes on this
    /// device, the targets built, an exact scale of the whole picture.
    fn lone() -> RouteFacts {
        RouteFacts {
            sides: 1,
            direct_knob: true,
            src: Some(DirectSrc::Native),
            from_slot: false,
            targets_ready: true,
            filtered: false,
            whole: true,
        }
    }

    #[test]
    fn one_side_keeps_the_direct_path_and_two_take_their_own_images() {
        let two = RouteFacts { sides: 2, ..lone() };
        let rows = [
            ("one side", lone(), Route::Direct),
            (
                "the software planes",
                RouteFacts {
                    src: Some(DirectSrc::Cpu),
                    ..lone()
                },
                Route::Direct,
            ),
            ("two sides", two, Route::Blit),
            ("four sides", RouteFacts { sides: 4, ..lone() }, Route::Blit),
            (
                "a fractional scale filters",
                RouteFacts {
                    filtered: true,
                    ..lone()
                },
                Route::Filtered,
            ),
            (
                "two sides never filter",
                RouteFacts {
                    filtered: true,
                    ..two
                },
                Route::Blit,
            ),
            (
                "the conversion pipe never goes direct",
                RouteFacts {
                    src: Some(DirectSrc::NativeYcbcr),
                    ..lone()
                },
                Route::Blit,
            ),
            (
                "a D3D11 RGB slot never goes direct",
                RouteFacts {
                    src: None,
                    from_slot: true,
                    ..lone()
                },
                Route::Blit,
            ),
            (
                "nothing to replay",
                RouteFacts {
                    src: None,
                    ..lone()
                },
                Route::Blit,
            ),
            (
                "the knob off",
                RouteFacts {
                    direct_knob: false,
                    ..lone()
                },
                Route::Blit,
            ),
            (
                "a cropped picture",
                RouteFacts {
                    whole: false,
                    ..lone()
                },
                Route::Blit,
            ),
            (
                "no overlay framebuffers yet",
                RouteFacts {
                    targets_ready: false,
                    filtered: true,
                    ..lone()
                },
                Route::Blit,
            ),
        ];
        for (name, facts, want) in rows {
            assert_eq!(route(facts), want, "{name}");
        }
    }

    /// The `n`th side a window opens; ids are only made by `Sides`.
    fn side(n: u32) -> SideId {
        let mut sides = pf_client_core::sides::Sides::new(16);
        let mut id = SideId::FIRST;
        for pad in 0..n {
            id = sides
                .open(pf_client_core::sides::Who::Pad(pad))
                .expect("a side");
        }
        id
    }

    fn image(raw: u64) -> VideoImage {
        use ash::vk::Handle as _;
        VideoImage {
            image: vk::Image::from_raw(raw),
            memory: vk::DeviceMemory::null(),
            view: vk::ImageView::null(),
            framebuffer: vk::Framebuffer::null(),
            width: 2,
            height: 2,
        }
    }

    fn held(s: &SideState) -> Option<u32> {
        match s.held.as_ref().map(|h| &h.frame) {
            Some(Retired::Test(n)) => Some(*n),
            _ => None,
        }
    }

    /// The present loop's bookkeeping, side by side: a side with a new frame lets go of its
    /// held frame and holds the new one; a `Redraw` side keeps both its frame and its image.
    #[test]
    fn each_side_keeps_its_own_picture_until_it_closes() {
        use ash::vk::Handle as _;
        let (a, b) = (SideId::FIRST, side(1));
        let mut sides = Vec::new();
        let (at_a, at_b) = (open(&mut sides, a).unwrap(), open(&mut sides, b).unwrap());
        assert_eq!((sides[at_a].set, sides[at_b].set), (0, 1));
        assert_eq!(
            open(&mut sides, a),
            Some(at_a),
            "a side is found again by its id"
        );
        for (at, n) in [(at_a, 1), (at_b, 2)] {
            sides[at].video = Some(image(u64::from(n) * 10));
            sides[at].supersede();
            sides[at].park(Some(Retired::Test(n)), None);
        }
        // `a` brings a new frame, `b` redraws: nothing of `b` is touched.
        sides[at_a].supersede();
        assert_eq!((held(&sides[at_a]), held(&sides[at_b])), (None, Some(2)));
        sides[at_a].park(Some(Retired::Test(3)), None);
        assert_eq!((held(&sides[at_a]), held(&sides[at_b])), (Some(3), Some(2)));
        let image_of = |s: &SideState| s.video.as_ref().map(|v| v.image.as_raw());
        assert_eq!(
            (image_of(&sides[at_a]), image_of(&sides[at_b])),
            (Some(10), Some(20))
        );

        // Closing `a` hands over its image and its frame; `b` is untouched, and the next side
        // takes `a`'s descriptor set.
        let closed = close(&mut sides, a).expect("a is open");
        assert_eq!(
            (image_of(&closed), held(&closed), closed.set),
            (Some(10), Some(3), 0)
        );
        assert!(close(&mut sides, a).is_none(), "a closed side is gone");
        let at_b = open(&mut sides, b).unwrap();
        assert_eq!(
            (held(&sides[at_b]), image_of(&sides[at_b])),
            (Some(2), Some(20))
        );
        let at_c = open(&mut sides, side(2)).unwrap();
        assert_eq!(sides[at_c].set, 0);
        assert!(sides[at_c].held.is_none() && sides[at_c].video.is_none());
    }

    /// A side converts its held planes again only while its video image lacks the picture:
    /// after a direct frame, and after an HDR switch, until one pass writes the image.
    #[test]
    fn a_redraw_converts_again_only_while_the_image_lacks_the_picture() {
        enum Step {
            Frame { direct: bool },
            Replay { direct: bool },
            Switch,
            LetGo,
        }
        use Step::*;
        let planes = DirectLast {
            src: DirectSrc::Native,
            uv_scale: [1.0, 1.0],
            color: pf_client_core::video::ColorDesc {
                primaries: 2,
                transfer: 2,
                matrix: 2,
                full_range: false,
            },
            depth: 8,
            msb_packed: false,
        };
        let rows = [
            ("a frame into the image", Frame { direct: false }, false),
            ("an HDR switch", Switch, true),
            ("the replay after it", Replay { direct: false }, false),
            ("a direct frame", Frame { direct: true }, true),
            ("a direct replay", Replay { direct: true }, true),
            (
                "a replay for a second side",
                Replay { direct: false },
                false,
            ),
            ("a direct frame again", Frame { direct: true }, true),
            ("the frame let go", LetGo, false),
        ];
        let mut sides = Vec::new();
        let at = open(&mut sides, SideId::FIRST).unwrap();
        let s = &mut sides[at];
        s.video = Some(image(10));
        for (n, (name, step, replays)) in rows.into_iter().enumerate() {
            match step {
                Frame { direct } => {
                    s.supersede();
                    s.converted(direct);
                    s.park(Some(Retired::Test(n as u32)), Some(planes));
                }
                Replay { direct } => s.converted(direct),
                Switch => s.video_current = false,
                LetGo => s.held = None,
            }
            assert_eq!(s.replay().is_some(), replays, "{name}");
        }
    }

    /// Only the sides with a picture decide the window's HDR. A side whose stream ended let
    /// go of its picture (`drop_picture`), so its last flag no longer counts.
    #[test]
    fn only_sides_with_a_picture_decide_the_window_hdr() {
        let (pq, sdr, none) = (Some(true), Some(false), None);
        let rows: [(&str, &[Option<bool>], bool); 8] = [
            ("no side", &[], false),
            ("no picture anywhere", &[none, none], false),
            ("one PQ side alone", &[pq], true),
            ("one SDR side alone", &[sdr], false),
            ("PQ beside a side with no picture", &[none, pq], true),
            ("PQ beside SDR", &[pq, sdr], false),
            ("two PQ", &[pq, pq], true),
            ("PQ beside a lost SDR picture", &[pq, none], true),
        ];
        for (name, pictures, want) in rows {
            assert_eq!(window_pq(pictures.iter().copied()), want, "{name}");
        }
        let mut sides = Vec::new();
        let at = open(&mut sides, SideId::FIRST).unwrap();
        assert_eq!(sides[at].pq, None, "a new side has no picture");
    }

    #[test]
    fn no_more_sides_open_than_there_are_sets() {
        let mut sides = Vec::new();
        for n in 0..MAX_SIDES as u32 {
            assert!(open(&mut sides, side(n)).is_some());
        }
        assert_eq!(open(&mut sides, side(MAX_SIDES as u32)), None);
        assert!(
            open(&mut sides, SideId::FIRST).is_some(),
            "an open side is still found"
        );
    }

    #[test]
    fn a_side_is_cut_to_the_window() {
        let extent = vk::Extent2D {
            width: 1920,
            height: 1080,
        };
        let rect = |x, y, w, h| Rect { x, y, w, h };
        let whole = SidePicture::whole(FrameInput::Redraw).rect;
        assert_eq!(area(extent, whole), rect(0, 0, 1920, 1080));
        assert_eq!(
            area(extent, rect(960, 0, 960, 1080)),
            rect(960, 0, 960, 1080)
        );
        assert_eq!(
            area(extent, rect(960, 0, 1200, 1200)),
            rect(960, 0, 960, 1080)
        );
        assert_eq!(area(extent, rect(2000, 0, 10, 10)), rect(1920, 0, 0, 10));
    }
}
