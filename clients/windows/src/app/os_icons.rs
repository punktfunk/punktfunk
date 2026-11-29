//! The host card's OS mark — the avatar's face, and the only place this shell draws the host's
//! operating system: the monochrome SVGs under `assets/os/` (WHITE, because the avatar is an
//! accent-filled circle on both themes; derived from the `assets/os-icons` masters, see that
//! README for provenance/licensing), embedded in the exe. Drawn with `Image::source_svg`, so a
//! mark is a vector at any size and display scale.

use windows_reactor::EncodedImage;

/// SVG per icon token: the families the chain walk can land on, plus the distro
/// leaves that earn their own mark because "a Bazzite box" and "a Fedora box" are
/// different machines to the person reading the tile. A distro with no mark of its own
/// still degrades to its family's and finally to Tux.
static ICONS: &[(&str, &[u8])] = &[
    ("windows", include_bytes!("../../assets/os/windows.svg")),
    ("apple", include_bytes!("../../assets/os/apple.svg")),
    ("linux", include_bytes!("../../assets/os/linux.svg")),
    ("steam", include_bytes!("../../assets/os/steam.svg")),
    ("ubuntu", include_bytes!("../../assets/os/ubuntu.svg")),
    ("fedora", include_bytes!("../../assets/os/fedora.svg")),
    ("arch", include_bytes!("../../assets/os/arch.svg")),
    ("debian", include_bytes!("../../assets/os/debian.svg")),
    ("nixos", include_bytes!("../../assets/os/nixos.svg")),
    ("opensuse", include_bytes!("../../assets/os/opensuse.svg")),
    ("bazzite", include_bytes!("../../assets/os/bazzite.svg")),
    ("cachyos", include_bytes!("../../assets/os/cachyos.svg")),
    ("nobara", include_bytes!("../../assets/os/nobara.svg")),
    ("omarchy", include_bytes!("../../assets/os/omarchy.svg")),
];

/// The mark for an OS-identity chain: walk most-specific-first (pf-client-core's shared
/// order/aliases) and take the first token we ship art for. `None` (no image element at all)
/// when the host doesn't advertise a chain or nothing in it is recognized — which is what
/// keeps such a host's avatar on its name's initial rather than leaving an empty circle.
pub fn image(chain: &str) -> Option<EncodedImage> {
    pf_client_core::os::os_icon_tokens(chain)
        .iter()
        .find_map(|t| ICONS.iter().find(|(name, _)| *name == t.as_str()))
        .map(|(_, svg)| EncodedImage::from_static(svg))
}
