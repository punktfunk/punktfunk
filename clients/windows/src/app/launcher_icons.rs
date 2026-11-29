//! The library's launcher-tile brand marks: the monochrome SVGs under `assets/launchers/`
//! (mid-gray — legible on both WinUI themes; derived from the `assets/launcher-icons` masters,
//! see that README for provenance/licensing), embedded in the exe. Drawn with
//! `Image::source_svg`, so a mark stays sharp at any poster width and display scale.

use windows_reactor::EncodedImage;

/// SVG per icon token. A plugin may name a mark a newer build ships; a tile whose token
/// isn't here falls back to naming its launcher.
static ICONS: &[(&str, &[u8])] = &[
    ("steam", include_bytes!("../../assets/launchers/steam.svg")),
    (
        "lutris",
        include_bytes!("../../assets/launchers/lutris.svg"),
    ),
    (
        "heroic",
        include_bytes!("../../assets/launchers/heroic.svg"),
    ),
    (
        "playnite",
        include_bytes!("../../assets/launchers/playnite.svg"),
    ),
    ("epic", include_bytes!("../../assets/launchers/epic.svg")),
    ("gog", include_bytes!("../../assets/launchers/gog.svg")),
    ("xbox", include_bytes!("../../assets/launchers/xbox.svg")),
    ("hydra", include_bytes!("../../assets/launchers/hydra.svg")),
    (
        "ubisoft",
        include_bytes!("../../assets/launchers/ubisoft.svg"),
    ),
];

/// The mark for an entry's `icon` token, or `None` — draw the launcher's name instead — when
/// the entry carries no token or names one we ship no art for.
pub fn image(token: Option<&str>) -> Option<EncodedImage> {
    let token = token?;
    ICONS
        .iter()
        .find(|(name, _)| *name == token)
        .map(|(_, svg)| EncodedImage::from_static(svg))
}
