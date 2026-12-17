//! What the presenter keeps of a side's picture between presents: the image the CSC pass
//! converted into, the hardware frame a `Redraw` samples again, the software rung's planes,
//! the imports of its decoder's surfaces, and where the picture lands in the window.
//!
//! A side is a part of the window that shows one picture (`pf_client_core::sides`).

use super::{CpuPlanes, DirectLast, Held, Staging, VideoImage};
use ash::vk;
use punktfunk_core::video_fit::VideoFit;

pub(super) struct SideState {
    /// The CSC target before the placed blit or filter; a direct frame skips it.
    pub(super) video: Option<VideoImage>,
    /// In-flight hardware frame; released after the next fence wait. A `Redraw` keeps it:
    /// the direct path samples it again, so it lives until the next real frame's fence.
    pub(super) held: Option<Held>,
    /// What the last real frame drew direct from the CPU planes, so a `Redraw` can sample
    /// them again. `None`: it was another lane's, or went through the video image.
    pub(super) cpu_direct: Option<DirectLast>,
    /// CPU-rung Y/Cb/Cr R8 images. `None` until the first CPU frame.
    pub(super) cpu_planes: Option<CpuPlanes>,
    pub(super) staging: Option<Staging>,
    pub(super) fit: VideoFit,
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
    /// again. The import cache owns the objects; a newer picture in that slot (six
    /// decodes later) is not a visual error.
    #[cfg(windows)]
    pub(super) retained_slot: Option<(crate::d3d11::Imported, u32, u32)>,
}

impl SideState {
    pub(super) fn new() -> SideState {
        SideState {
            video: None,
            held: None,
            cpu_direct: None,
            cpu_planes: None,
            staging: None,
            fit: VideoFit::default(),
            placement_logged: None,
            imports: Default::default(),
            #[cfg(windows)]
            parked: None,
            #[cfg(windows)]
            retained_slot: None,
        }
    }

    /// Let go of the picture: the held frame, the imports that pin its decoder's pool, and the
    /// image. The software planes and the staging buffer stay for the next CPU frame. Only once
    /// no submit reads them.
    pub(super) fn drop_picture(&mut self, device: &ash::Device) {
        self.held = None;
        self.imports.destroy_all(device);
        self.cpu_direct = None;
        if let Some(v) = self.video.take() {
            v.destroy(device);
        }
        #[cfg(windows)]
        {
            self.retained_slot = None;
        }
    }

    /// Every object of this side, at teardown. Only once the device is idle.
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
