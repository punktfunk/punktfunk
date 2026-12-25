//! The `/serverinfo` capability/status XML Moonlight GETs before pairing and each launch.

use super::{APP_VERSION, GFE_VERSION, SCM_HEVC, SERVER_CODEC_MODE_SUPPORT};
use crate::identity::Host;

/// GFE's advertised HEVC luma-pixel ceiling. Moonlight rejects a mode above this.
const MAX_LUMA_PIXELS_HEVC: u64 = 1_869_449_984;

/// Build the `<root status_code="200">…</root>` document. `https` selects the
/// paired-HTTPS variant (real MAC); `paired` is whether the HTTPS peer's client
/// cert is on the allow-list (`PairStatus`). Element names are case-sensitive
/// and match moonlight-common-c.
///
/// `current_game` is the running app id **as this caller may see it** (0 = none).
/// Moonlight keys Resume/Quit on `currentgame != 0` and `_SERVER_BUSY` together;
/// a non-owner shown the live id would hit owner-only `/resume`/`/cancel`.
///
/// `reached` is the host address the request arrived on: `LocalIP` and the MAC come from that
/// interface, else from the default route's.
pub fn serverinfo_xml(
    host: &Host,
    https: bool,
    paired: bool,
    current_game: u32,
    reached: Option<std::net::IpAddr>,
) -> String {
    let reached = reached
        .map(|ip| ip.to_canonical())
        .filter(|ip| !ip.is_loopback() && !ip.is_unspecified());
    // Plain HTTP has no per-client identity, so the MAC is zeros. HTTPS is the reached NIC's
    // MAC: Moonlight persists it for Wake-on-LAN.
    let real_mac = if https { host_mac(reached) } else { None };
    let mac = real_mac.as_deref().unwrap_or("00:00:00:00:00:00");
    let pair_status = u8::from(paired);
    let state = if current_game != 0 {
        "SUNSHINE_SERVER_BUSY"
    } else {
        "SUNSHINE_SERVER_FREE"
    };
    let codec_mode_support = codec_mode_support();
    // Follow the mask: `0` is "no HEVC" in this field's terms. The ceiling beside a
    // mask without HEVC would contradict the same document.
    let max_luma_hevc = if codec_mode_support & SCM_HEVC != 0 {
        MAX_LUMA_PIXELS_HEVC
    } else {
        0
    };
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<root status_code="200">
<hostname>{hostname}</hostname>
<appversion>{APP_VERSION}</appversion>
<GfeVersion>{GFE_VERSION}</GfeVersion>
<uniqueid>{uniqueid}</uniqueid>
<HttpsPort>{https_port}</HttpsPort>
<ExternalPort>{http_port}</ExternalPort>
<MaxLumaPixelsHEVC>{max_luma_hevc}</MaxLumaPixelsHEVC>
<mac>{mac}</mac>
<LocalIP>{local_ip}</LocalIP>
<ServerCodecModeSupport>{codec_mode_support}</ServerCodecModeSupport>
<PairStatus>{pair_status}</PairStatus>
<currentgame>{current_game}</currentgame>
<state>{state}</state>
</root>
"#,
        // Free text from the console: a raw `&` or `<` makes Moonlight's parser drop the host.
        hostname = super::apps::xml_escape(&host.hostname),
        uniqueid = host.uniqueid,
        https_port = host.https_port,
        http_port = host.http_port,
        local_ip = reached.unwrap_or_else(|| host.local_ip()),
    )
}

/// Wake MAC of the NIC holding `reached`, else of the routed NIC (`crate::wol::wake_macs`).
/// The routed one is cached on first success only: a latched miss would advertise zeros after
/// a boot with no address yet.
fn host_mac(reached: Option<std::net::IpAddr>) -> Option<String> {
    if let Some(mac) = reached.and_then(reached_mac) {
        return Some(mac);
    }
    static MAC: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
    let mut cached = MAC.lock().unwrap_or_else(|p| p.into_inner());
    if cached.is_none() {
        *cached = crate::identity::primary_local_ip()
            .map(crate::wol::wake_macs)
            .unwrap_or_default()
            .into_iter()
            .next();
    }
    cached.clone()
}

/// The first wake MAC for `ip`, kept per address for [`MAC_TTL`]: Moonlight polls serverinfo
/// every few seconds, and each lookup enumerates every NIC. A miss is never kept.
fn reached_mac(ip: std::net::IpAddr) -> Option<String> {
    type Kept = std::sync::Mutex<Vec<(std::net::IpAddr, std::time::Instant, String)>>;
    static KEPT: Kept = std::sync::Mutex::new(Vec::new());
    let mut kept = KEPT.lock().unwrap_or_else(|p| p.into_inner());
    kept.retain(|(_, at, _)| at.elapsed() < MAC_TTL);
    if let Some((.., mac)) = kept.iter().find(|(at_ip, ..)| *at_ip == ip) {
        return Some(mac.clone());
    }
    let mac = crate::wol::wake_macs(ip).into_iter().next()?;
    kept.push((ip, std::time::Instant::now(), mac.clone()));
    Some(mac)
}

/// 60 s: a swapped NIC shows in serverinfo within a minute.
const MAC_TTL: std::time::Duration = std::time::Duration::from_secs(60);

/// `<ServerCodecModeSupport>`: SDR baseline ([`base_codec_mode_support`]) plus each codec's
/// 10-bit bit the host can deliver on every GPU a session may land on ([`apply_hdr`] /
/// [`crate::gamestream::host_hdr_capable`] / [`crate::encode::offer_10bit`]), plus PyroWave's
/// profiles where its encoder exists ([`pyrowave_modes`]). Moonlight offers its HDR toggle only
/// when a 10-bit bit is set.
pub(super) fn codec_mode_support() -> u32 {
    use crate::encode::Codec;
    let encoder = crate::encode::resolve();
    let hdr = crate::gamestream::host_hdr_capable(&encoder);
    apply_hdr(
        base_codec_mode_support(),
        hdr && crate::encode::offer_10bit(Codec::H265),
        hdr && crate::encode::offer_10bit(Codec::Av1),
    ) | pyrowave_modes(
        // The native plane's PyroWave bit: built in and not on the software backend.
        crate::encode::offer_caps() & punktfunk_core::quic::CODEC_PYROWAVE != 0,
        super::pyrowave_444(None, &encoder).chroma.is_444(),
        hdr && crate::encode::offer_10bit(Codec::PyroWave),
    )
}

/// Pure so tests can pin the PyroWave bits without a GPU. `chroma_444` is whether this host
/// serves a 4:4:4 ask ([`super::pyrowave_444`]).
fn pyrowave_modes(available: bool, chroma_444: bool, ten_bit: bool) -> u32 {
    if !available {
        return 0;
    }
    let mut m = super::SCM_PYROWAVE;
    if chroma_444 {
        m |= super::SCM_PYROWAVE_444;
    }
    if ten_bit {
        m |= super::SCM_PYROWAVE_HDR10;
        if chroma_444 {
            m |= super::SCM_PYROWAVE_HDR10_444;
        }
    }
    m
}

/// Pure so tests can pin HDR layering without a GPU.
fn apply_hdr(base: u32, hevc_10bit: bool, av1_10bit: bool) -> u32 {
    let mut m = base;
    if hevc_10bit && base & super::SCM_HEVC != 0 {
        m |= super::SCM_HEVC_MAIN10;
    }
    if av1_10bit && base & super::SCM_AV1_MAIN8 != 0 {
        m |= super::SCM_AV1_MAIN10;
    }
    m
}

/// SDR baseline. Probe when the backend can, so Moonlight never negotiates a
/// codec the encoder cannot open; fail open to [`SERVER_CODEC_MODE_SUPPORT`].
/// HDR bits are layered by [`codec_mode_support`].
fn base_codec_mode_support() -> u32 {
    // No codec at all is a Windows box with no GPU encoder, which has no software one either.
    // A launch is then refused for want of a codec; the reason is in the host's log.
    if crate::encode::offer_caps() == 0 {
        return 0;
    }
    // Software encodes H.264 only, before any probe.
    if matches!(
        pf_host_config::config().encoder_pref.as_str(),
        "software" | "sw" | "openh264"
    ) {
        return super::SCM_H264;
    }
    // The probe the native plane advertises, so Moonlight is never offered a codec it
    // withholds: on Linux, what every GPU a session may land on encodes. Unprobed (a Windows
    // backend this build has no probe for) or empty → the static superset below.
    if let Some(m) = crate::encode::offer_advertised().and_then(probed_mask) {
        return m;
    }
    SERVER_CODEC_MODE_SUPPORT
}

/// Map a probe to a `ServerCodecModeSupport` mask. `None` means the GPU was
/// unusable at probe time, not that it encodes nothing — the caller then
/// advertises the static superset rather than claiming zero codecs.
fn probed_mask(caps: crate::encode::CodecSupport) -> Option<u32> {
    use super::{SCM_AV1_MAIN8, SCM_H264, SCM_HEVC};
    let mut m = 0;
    if caps.h264 {
        m |= SCM_H264;
    }
    if caps.h265 {
        m |= SCM_HEVC;
    }
    if caps.av1 {
        m |= SCM_AV1_MAIN8;
    }
    (m != 0).then_some(m)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gamestream::{SCM_AV1_MAIN10, SCM_AV1_MAIN8, SCM_H264, SCM_HEVC, SCM_HEVC_MAIN10};

    /// Static SDR superset (moonlight-common-c `Limelight.h`). No 10-bit bits:
    /// HDR is layered at advertise time, not baked into this constant.
    #[test]
    fn codec_mode_support_mask() {
        assert_eq!(SERVER_CODEC_MODE_SUPPORT, 0x1 | 0x100 | 0x10000);
        assert_eq!(SERVER_CODEC_MODE_SUPPORT, 65793);
        assert_eq!(
            SERVER_CODEC_MODE_SUPPORT & SCM_HEVC_MAIN10,
            0,
            "no 10-bit/HDR claim"
        );
        assert_eq!(
            SERVER_CODEC_MODE_SUPPORT,
            SCM_H264 | SCM_HEVC | SCM_AV1_MAIN8
        );
    }

    /// Each 10-bit bit needs encode capability and the SDR baseline bit. An
    /// over-claim invites the client into a mode the encoder cannot open.
    #[test]
    fn apply_hdr_adds_each_codecs_10bit_bit_independently() {
        let sdr = SCM_H264 | SCM_HEVC | SCM_AV1_MAIN8;
        assert_eq!(
            apply_hdr(sdr, true, true),
            sdr | SCM_HEVC_MAIN10 | SCM_AV1_MAIN10
        );
        assert_eq!(apply_hdr(sdr, false, false), sdr);
        assert_eq!(apply_hdr(sdr, true, false), sdr | SCM_HEVC_MAIN10);
        assert_eq!(apply_hdr(sdr, false, true), sdr | SCM_AV1_MAIN10);
        assert_eq!(apply_hdr(SCM_H264, true, true), SCM_H264);
        assert_eq!(
            apply_hdr(SCM_H264 | SCM_HEVC, true, true),
            SCM_H264 | SCM_HEVC | SCM_HEVC_MAIN10
        );
    }

    /// HDR10 needs 10-bit capability, 4:4:4 the host's policy; 8-bit 4:2:0 rides on
    /// availability alone.
    #[test]
    fn pyrowave_modes_layer_hdr10_on_availability() {
        use crate::gamestream::{
            SCM_PYROWAVE, SCM_PYROWAVE_444, SCM_PYROWAVE_HDR10, SCM_PYROWAVE_HDR10_444,
        };
        assert_eq!(pyrowave_modes(false, true, true), 0);
        assert_eq!(pyrowave_modes(true, false, false), SCM_PYROWAVE);
        assert_eq!(
            pyrowave_modes(true, true, false),
            SCM_PYROWAVE | SCM_PYROWAVE_444
        );
        assert_eq!(
            pyrowave_modes(true, false, true),
            SCM_PYROWAVE | SCM_PYROWAVE_HDR10
        );
        assert_eq!(
            pyrowave_modes(true, true, true),
            SCM_PYROWAVE | SCM_PYROWAVE_444 | SCM_PYROWAVE_HDR10 | SCM_PYROWAVE_HDR10_444
        );
    }

    #[test]
    fn serverinfo_xml_carries_codec_mask() {
        let host = Host {
            hostname: "test".into(),
            uniqueid: "uid".into(),
            http_port: 47989,
            https_port: 47984,
            os_chain: "linux".into(),
            os_name: "Linux".into(),
        };
        let xml = serverinfo_xml(&host, false, false, 0, None);
        // Pin the XML to `codec_mode_support()`, not a literal: the mask is GPU-probed.
        let mask = codec_mode_support();
        let encodes = crate::encode::offer_caps() != 0;
        assert_eq!(mask != 0, encodes, "no codec only where nothing encodes");
        assert!(xml.contains(&format!(
            "<ServerCodecModeSupport>{mask}</ServerCodecModeSupport>"
        )));
    }

    #[test]
    fn serverinfo_xml_escapes_the_host_name() {
        let host = Host {
            hostname: "Tom & Jerry <3".into(),
            uniqueid: "uid".into(),
            http_port: 47989,
            https_port: 47984,
            os_chain: "linux".into(),
            os_name: "Linux".into(),
        };
        let xml = serverinfo_xml(&host, false, false, 0, None);
        assert!(
            xml.contains("<hostname>Tom &amp; Jerry &lt;3</hostname>"),
            "{xml}"
        );
    }

    /// Moonlight stores `LocalIP` (and the MAC beside it) for reconnects and Wake-on-LAN.
    #[test]
    fn serverinfo_reports_the_address_the_client_reached() {
        let host = Host {
            hostname: "test".into(),
            uniqueid: "uid".into(),
            http_port: 47989,
            https_port: 47984,
            os_chain: "linux".into(),
            os_name: "Linux".into(),
        };
        for reached in ["10.9.8.7", "::ffff:10.9.8.7"] {
            let xml = serverinfo_xml(&host, false, false, 0, Some(reached.parse().unwrap()));
            assert!(
                xml.contains("<LocalIP>10.9.8.7</LocalIP>"),
                "{reached}: {xml}"
            );
        }
    }

    /// Plain HTTP always zeros. HTTPS is the routed-NIC MAC or zeros, never
    /// `01:02:03:04:05:06` — Moonlight persists `<mac>` for Wake-on-LAN.
    #[test]
    fn mac_is_real_or_hidden_never_fake() {
        let host = Host {
            hostname: "test".into(),
            uniqueid: "uid".into(),
            http_port: 47989,
            https_port: 47984,
            os_chain: "linux".into(),
            os_name: "Linux".into(),
        };
        let http = serverinfo_xml(&host, false, false, 0, None);
        assert!(http.contains("<mac>00:00:00:00:00:00</mac>"));
        let https = serverinfo_xml(&host, true, true, 0, None);
        assert!(!https.contains("01:02:03:04:05:06"), "the fake MAC is gone");
        assert!(https.contains("<mac>"), "a mac element is always present");
    }

    /// Moonlight keys Resume/Quit on `currentgame` and `_SERVER_BUSY` moving together.
    #[test]
    fn serverinfo_busy_state_tracks_current_game() {
        let host = Host {
            hostname: "test".into(),
            uniqueid: "uid".into(),
            http_port: 47989,
            https_port: 47984,
            os_chain: "linux".into(),
            os_name: "Linux".into(),
        };
        let free = serverinfo_xml(&host, true, true, 0, None);
        assert!(free.contains("<currentgame>0</currentgame>"));
        assert!(free.contains("<state>SUNSHINE_SERVER_FREE</state>"));
        let busy = serverinfo_xml(&host, true, true, 881_448_767, None);
        assert!(busy.contains("<currentgame>881448767</currentgame>"));
        assert!(busy.contains("<state>SUNSHINE_SERVER_BUSY</state>"));
    }
}
