//! A display for a GPU that has none of its own.
//!
//! Under SDL's KMSDRM driver the surface comes from `VK_KHR_display`, and SDL asks the
//! first GPU for its displays. On an SoC the display controller is another DRM device, so
//! a GPU driver that looks only at its own device lists none (PanVK on Rockchip) and SDL
//! finds no surface. [`lend`] opens the card SDL chose and hands it to that GPU through
//! `VK_EXT_acquire_drm_display`; SDL's lookup then finds the display. A GPU that lists a
//! display is left alone.
//!
//! The driver keeps the descriptor it is given. DRM master goes to the first open of a
//! card that has no master, so the card is opened once per process and each instance gets
//! a duplicate: a duplicate shares the open, and the master with it.

use ash::vk;
use std::ffi::CStr;
use std::fs::File;
use std::os::fd::{AsRawFd as _, IntoRawFd as _, OwnedFd};
use std::path::Path;
use std::sync::OnceLock;

/// The instance extensions [`lend`] calls through; the second is the first's dependency.
pub(super) const INSTANCE_EXTS: [&CStr; 2] = [
    ash::ext::acquire_drm_display::NAME,
    ash::ext::direct_mode_display::NAME,
];

static CARD: OnceLock<Option<OwnedFd>> = OnceLock::new();

/// Hand SDL's display card to the GPU SDL will ask, when that GPU lists no display.
/// `enabled` is the instance's extension list. Every failure leaves SDL to report its own.
pub(super) fn lend(
    entry: &ash::Entry,
    instance: &ash::Instance,
    enabled: &[String],
    window: &sdl3::video::Window,
) {
    let wanted = INSTANCE_EXTS[0].to_string_lossy();
    if window.subsystem().current_video_driver() != "kmsdrm"
        || !enabled.iter().any(|e| *e == wanted)
    {
        return;
    }
    // SDL asks the first integrated or discrete GPU.
    // SAFETY: read-only queries on the live instance.
    let gpu = unsafe { instance.enumerate_physical_devices() }
        .unwrap_or_default()
        .into_iter()
        .find(|&p| {
            // SAFETY: `p` was enumerated from this instance.
            let kind = unsafe { instance.get_physical_device_properties(p) }.device_type;
            matches!(
                kind,
                vk::PhysicalDeviceType::INTEGRATED_GPU | vk::PhysicalDeviceType::DISCRETE_GPU
            )
        });
    let Some(gpu) = gpu else { return };
    let displays = ash::khr::display::Instance::new(entry, instance);
    // SAFETY: read-only query; `gpu` was enumerated from this instance.
    if unsafe { displays.get_physical_device_display_properties(gpu) }.is_ok_and(|d| !d.is_empty())
    {
        return;
    }
    let card = sdl_card(window);
    let Some(connector) = connected_connector(Path::new("/sys/class/drm"), card) else {
        tracing::info!(card, "no connected connector on SDL's display card");
        return;
    };
    let Some(fd) = card_fd(card) else { return };
    let acquire = ash::ext::acquire_drm_display::Instance::new(entry, instance);
    // SAFETY: `gpu` is this instance's and `fd` is an open DRM card; the extension is enabled.
    let lent = unsafe {
        acquire
            .get_drm_display(gpu, fd.as_raw_fd(), connector)
            .and_then(|display| acquire.acquire_drm_display(gpu, fd.as_raw_fd(), display))
    };
    match lent {
        Ok(()) => {
            tracing::info!(
                card,
                connector,
                "display card lent to a GPU with no display"
            );
            // The driver keeps the descriptor for the instance's life.
            let _ = fd.into_raw_fd();
        }
        Err(e) => tracing::info!(card, connector, error = %e, "GPU did not take the display card"),
    }
}

/// The index of the card SDL's KMSDRM driver opened: the `N` of `/dev/dri/cardN`.
fn sdl_card(window: &sdl3::video::Window) -> i64 {
    // SAFETY: the live window owns its properties; a number is read by value.
    unsafe {
        let props = sdl3::sys::video::SDL_GetWindowProperties(window.raw());
        sdl3::sys::properties::SDL_GetNumberProperty(
            props,
            sdl3::sys::video::SDL_PROP_WINDOW_KMSDRM_DEVICE_INDEX_NUMBER,
            0,
        )
    }
}

/// A duplicate of the process's one open of the card.
fn card_fd(card: i64) -> Option<OwnedFd> {
    CARD.get_or_init(|| {
        let path = format!("/dev/dri/card{card}");
        File::options()
            .read(true)
            .write(true)
            .open(&path)
            .map(OwnedFd::from)
            .inspect_err(|e| tracing::info!(path, error = %e, "display card did not open"))
            .ok()
    })
    .as_ref()?
    .try_clone()
    .ok()
}

/// The DRM id of the card's first connected connector, by name, from sysfs under `root`.
fn connected_connector(root: &Path, card: i64) -> Option<u32> {
    let prefix = format!("card{card}-");
    let mut connected: Vec<_> = std::fs::read_dir(root)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with(&prefix))
                && std::fs::read_to_string(p.join("status")).is_ok_and(|s| s.trim() == "connected")
        })
        .collect();
    connected.sort();
    let id = std::fs::read_to_string(connected.first()?.join("connector_id")).ok()?;
    id.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::connected_connector;

    #[test]
    fn the_first_connected_connector_of_the_card_is_picked() {
        let root = std::env::temp_dir().join(format!("pf-drm-display-{}", std::process::id()));
        let connector = |name: &str, status: &str, id: &str| {
            let dir = root.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("status"), status).unwrap();
            std::fs::write(dir.join("connector_id"), id).unwrap();
        };
        connector("card0-DP-1", "disconnected\n", "70\n");
        connector("card0-HDMI-A-1", "connected\n", "82\n");
        connector("card0-HDMI-A-2", "connected\n", "90\n");
        connector("card1-HDMI-A-1", "connected\n", "33\n");
        std::fs::create_dir_all(root.join("card0")).unwrap();
        assert_eq!(connected_connector(&root, 0), Some(82));
        assert_eq!(connected_connector(&root, 1), Some(33));
        assert_eq!(connected_connector(&root, 2), None);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
