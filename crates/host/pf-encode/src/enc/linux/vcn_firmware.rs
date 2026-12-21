//! The AMD video chip's firmware version, which colour conversions its RGB front end (EFC)
//! gets right, and at which unspent count ([`crate::unspent`]) its encoder reopens.
//!
//! VCN 5 firmware before 9.13.38 converts BT.709 narrow and BT.2020 full and gets the other
//! two pairs wrong. A driver's two masks cannot name two pairs, so RADV offers 709 narrow
//! alone there, and hands whatever pair a session names to the firmware unchecked. The
//! version comes from the kernel, decoded as Mesa's `ac_gpu_info.c` decodes it.
//!
//! Pure but for [`query`] and [`unspent_due_bits`], so the table runs on every target.

/// One VCN's generation and firmware version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VcnFirmware {
    /// Hardware generation: 5 on an RX 9000.
    pub ip_major: u32,
    /// The chip's VCN as the kernel discovered it, `major << 16 | minor << 8 | revision`.
    /// Zero on a kernel that does not report it.
    pub ip_version: u32,
    pub dec: u32,
    pub enc_minor: u32,
    pub revision: u32,
}

/// The `(model, range)` pairs an EFC converts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EfcPairs {
    /// The pairs the driver's masks span.
    #[default]
    AsReported,
    /// BT.709 narrow and BT.2020 full, nothing else.
    TwoPairs,
}

impl VcnFirmware {
    /// The first firmware whose EFC converts every pair on VCN 5 (Mesa's `have_efc_range_bug`).
    pub const EFC_FIXED: (u32, u32, u32) = (9, 13, 38);

    /// The Steam Deck's VCN, 3.0.2.
    pub const VAN_GOGH: u32 = 3 << 16 | 2;

    /// `ver` is `AMDGPU_INFO_FW_VCN`'s.
    pub(crate) fn decode(ip_major: u32, ver: u32) -> Self {
        VcnFirmware {
            ip_major,
            ip_version: 0,
            dec: (ver >> 24) & 0xf,
            enc_minor: (ver >> 12) & 0xff,
            revision: ver & 0xfff,
        }
    }

    /// A VCN before generation 4 carries unspent rate budget until its rate control breaks
    /// ([`crate::unspent`]). A Van Gogh on encode firmware 1.27 or older runs the same modes
    /// without a break, so it is left out.
    pub fn carries_unspent(self) -> bool {
        let clean = self.ip_version == Self::VAN_GOGH && self.enc_minor <= 27;
        self.ip_major < 4 && !clean
    }

    /// This firmware gets two of the four pairs wrong.
    pub fn efc_two_pairs(self) -> bool {
        let (dec, enc, rev) = Self::EFC_FIXED;
        let fixed = self.dec > dec
            || self.enc_minor > enc
            || (self.dec == dec && self.enc_minor == enc && self.revision >= rev);
        self.ip_major >= 5 && !fixed
    }
}

impl std::fmt::Display for VcnFirmware {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.dec, self.enc_minor, self.revision)
    }
}

/// What an EFC converts, from RADV's `offered` masks and the chip's firmware. `narrow_709` is
/// the `(model, range)` mask pair naming 709 narrow alone: RADV offers exactly that on VCN 5
/// where it cannot tell, or will not say, that 2020 full works too.
pub(crate) fn efc_pairs(
    radv: bool,
    firmware: Option<VcnFirmware>,
    offered: (u32, u32),
    narrow_709: (u32, u32),
) -> EfcPairs {
    let old = firmware.is_some_and(VcnFirmware::efc_two_pairs);
    if radv && (old || offered == narrow_709) {
        EfcPairs::TwoPairs
    } else {
        EfcPairs::AsReported
    }
}

/// One encode block as the kernel answers for it: `drm_amdgpu_info_hw_ip` in words (0 the
/// block's major version, 6 its ring count, 7 its discovered version) and the firmware word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EncodeBlock {
    pub hw_ip: [u32; 8],
    pub firmware: u32,
}

impl EncodeBlock {
    /// The block's major version, `None` without a ring or without firmware.
    fn encoder_major(self) -> Option<u32> {
        (self.hw_ip[6] != 0 && self.firmware != 0).then_some(self.hw_ip[0])
    }

    /// This block read as a VCN, `None` without firmware. The generation is the discovered
    /// major (bits 23:16), or the block's own on a kernel that reports no discovered version.
    pub(crate) fn vcn(self) -> Option<VcnFirmware> {
        if self.firmware == 0 {
            return None;
        }
        let ip_major = match (self.hw_ip[7] >> 16) & 0xff {
            0 => self.hw_ip[0],
            major => major,
        };
        Some(VcnFirmware {
            ip_version: self.hw_ip[7] & 0x00ff_ffff,
            ..VcnFirmware::decode(ip_major, self.firmware)
        })
    }
}

/// The unspent count at which a session reopens, `None` where the firmware carries none.
/// `uvd_enc` is the UVD encode block, which decides on a card with no VCN.
pub(crate) fn unspent_due_bits_of(
    vcn: Option<VcnFirmware>,
    uvd_enc: Option<EncodeBlock>,
) -> Option<u64> {
    if let Some(vcn) = vcn {
        return vcn.carries_unspent().then_some(crate::unspent::DUE_BITS);
    }
    // A UVD 6 with an encode ring is the Polaris family. H.264 on such a card counts too.
    (uvd_enc?.encoder_major()? == 6).then_some(crate::unspent::UVD_6_DUE_BITS)
}

#[cfg(target_os = "linux")]
mod amdgpu {
    use std::os::fd::AsRawFd;

    use super::EncodeBlock;

    /// `struct drm_amdgpu_info` with its `query_hw_ip` / `query_fw` arms, `<drm/amdgpu_drm.h>`.
    #[repr(C)]
    struct Info {
        return_pointer: u64,
        return_size: u32,
        query: u32,
        arg: [u32; 4],
    }

    /// `DRM_IOW(DRM_COMMAND_BASE + DRM_AMDGPU_INFO, struct drm_amdgpu_info)`.
    pub(super) const AMDGPU_INFO: u64 = (1 << 30) | (32 << 16) | (0x64 << 8) | 0x45;
    const HW_IP_INFO: u32 = 0x02;
    pub(super) const HW_IP_UVD_ENC: u32 = 5;
    pub(super) const HW_IP_VCN_ENC: u32 = 7;
    const FW_VERSION: u32 = 0x0e;
    pub(super) const FW_UVD: u32 = 0x02;
    pub(super) const FW_VCN: u32 = 0x0e;

    /// A render node that amdgpu drives. Only this type sends `AMDGPU_INFO`: on any other
    /// driver the number is a different ioctl, `DRM_IOCTL_XE_VM_BIND` on xe.
    pub(super) struct Node(std::fs::File);

    impl Node {
        pub(super) fn open(node: &std::path::Path) -> Option<Self> {
            let file = std::fs::File::open(node).ok()?;
            let amdgpu = pf_dmabuf::driver_name(file.as_raw_fd()).as_deref() == Some("amdgpu");
            amdgpu.then_some(Self(file))
        }

        fn info(&self, query: u32, arg: u32, out: &mut [u32]) -> bool {
            let mut info = Info {
                return_pointer: out.as_mut_ptr() as u64,
                return_size: std::mem::size_of_val(out) as u32,
                query,
                arg: [arg, 0, 0, 0],
            };
            // SAFETY: `open` let only an amdgpu node become a `Node`, so `info` is the struct
            // this ioctl reads, and the kernel writes at most `return_size` bytes to `out`,
            // which outlives the call.
            unsafe { libc::ioctl(self.0.as_raw_fd(), AMDGPU_INFO as _, &mut info) == 0 }
        }

        /// The encode block `ip_type` and the firmware word `fw_type`, `None` where the
        /// kernel refuses the block. A refused firmware question leaves the word zero.
        pub(super) fn block(&self, ip_type: u32, fw_type: u32) -> Option<EncodeBlock> {
            let mut hw_ip = [0u32; 8];
            if !self.info(HW_IP_INFO, ip_type, &mut hw_ip) {
                return None;
            }
            // `drm_amdgpu_info_firmware { ver, feature }`.
            let mut fw = [0u32; 2];
            self.info(FW_VERSION, fw_type, &mut fw);
            Some(EncodeBlock {
                hw_ip,
                firmware: fw[0],
            })
        }
    }
}

/// `node`'s VCN generation and firmware, `None` off amdgpu or without an encode VCN.
#[cfg(target_os = "linux")]
pub(crate) fn query(node: &std::path::Path) -> Option<VcnFirmware> {
    amdgpu::Node::open(node)?
        .block(amdgpu::HW_IP_VCN_ENC, amdgpu::FW_VCN)?
        .vcn()
}

/// The unspent count at which a session on `node` reopens ([`unspent_due_bits_of`]), `None`
/// off amdgpu.
#[cfg(target_os = "linux")]
pub(crate) fn unspent_due_bits(node: &std::path::Path) -> Option<u64> {
    let gpu = amdgpu::Node::open(node)?;
    let vcn = gpu
        .block(amdgpu::HW_IP_VCN_ENC, amdgpu::FW_VCN)
        .and_then(EncodeBlock::vcn);
    unspent_due_bits_of(vcn, gpu.block(amdgpu::HW_IP_UVD_ENC, amdgpu::FW_UVD))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NARROW_709: (u32, u32) = (0x04, 0x02);
    const ALL: (u32, u32) = (0x14, 0x03);

    /// The kernel's boot line for these words: "ENC: 1.24 DEC: 9 VEP: 0 Revision: 34" and
    /// "ENC: 1.13 DEC: 9 VEP: 0 Revision: 33".
    #[test]
    fn a_firmware_word_decodes_as_the_kernel_prints_it() {
        let vcn4 = VcnFirmware::decode(4, 0x0911_8022);
        assert_eq!((vcn4.dec, vcn4.enc_minor, vcn4.revision), (9, 24, 34));
        assert_eq!(VcnFirmware::decode(5, 0x0910_d021).to_string(), "9.13.33");
    }

    #[test]
    fn a_vcn_before_generation_4_carries_unspent_budget() {
        let carries = [1, 2, 3, 4, 5].map(|major| VcnFirmware::decode(major, 1).carries_unspent());
        assert_eq!(carries, [true, true, true, false, false]);
        let van_gogh = |enc_minor| VcnFirmware {
            ip_version: VcnFirmware::VAN_GOGH,
            enc_minor,
            ..VcnFirmware::decode(3, 0)
        };
        assert!(
            !van_gogh(27).carries_unspent(),
            "the Steam Deck as measured"
        );
        assert!(van_gogh(33).carries_unspent());
    }

    fn block(major: u32, rings: u32, firmware: u32) -> EncodeBlock {
        let mut hw_ip = [0; 8];
        (hw_ip[0], hw_ip[6]) = (major, rings);
        EncodeBlock { hw_ip, firmware }
    }

    #[test]
    fn only_a_carrying_vcn_or_a_uvd_6_encoder_reopens_on_a_count() {
        use crate::unspent::{DUE_BITS, UVD_6_DUE_BITS};

        let vcn = |major| Some(VcnFirmware::decode(major, 1));
        let polaris = Some(block(6, 1, 0x0182_1000));
        for (label, vcn, uvd_enc, want) in [
            ("VCN 3", vcn(3), None, Some(DUE_BITS)),
            ("VCN 4", vcn(4), None, None),
            ("a VCN decides alone", vcn(4), polaris, None),
            ("Polaris", None, polaris, Some(UVD_6_DUE_BITS)),
            ("UVD 6, no encode ring", None, Some(block(6, 0, 1)), None),
            ("UVD 6 without firmware", None, Some(block(6, 1, 0)), None),
            ("UVD 7", None, Some(block(7, 1, 1)), None),
            ("no encode block", None, None, None),
        ] {
            assert_eq!(unspent_due_bits_of(vcn, uvd_enc), want, "{label}");
        }
    }

    #[test]
    fn a_vcn_block_takes_its_generation_from_the_discovered_version() {
        let mut deck = block(1, 1, 0x0001_b000);
        deck.hw_ip[7] = VcnFirmware::VAN_GOGH;
        let vcn = deck.vcn().expect("firmware loaded");
        assert_eq!((vcn.ip_major, vcn.ip_version), (3, VcnFirmware::VAN_GOGH));
        assert_eq!(vcn.enc_minor, 27);
        assert_eq!(block(2, 1, 1).vcn().map(|v| v.ip_major), Some(2));
        assert_eq!(block(2, 1, 0).vcn(), None, "no firmware, no VCN");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_info_ioctl_is_amdgpus_and_a_missing_node_answers_nothing() {
        assert_eq!(amdgpu::AMDGPU_INFO, 0x4020_6445);
        let missing = std::path::Path::new("/nonexistent/drm/node");
        assert_eq!(unspent_due_bits(missing), None);
        assert_eq!(query(missing), None);
    }

    /// Mesa's `check_vcn_fw_version(info, 9, 13, 38)`, on VCN 5 and up only.
    #[test]
    fn only_vcn_5_firmware_before_9_13_38_converts_two_pairs() {
        let fw = |ip, dec, enc, rev| VcnFirmware {
            ip_major: ip,
            ip_version: 0,
            dec,
            enc_minor: enc,
            revision: rev,
        };
        assert!(fw(5, 9, 13, 33).efc_two_pairs());
        assert!(fw(5, 9, 13, 37).efc_two_pairs());
        assert!(fw(5, 9, 12, 99).efc_two_pairs());
        assert!(!fw(5, 9, 13, 38).efc_two_pairs());
        assert!(!fw(5, 9, 14, 0).efc_two_pairs());
        assert!(!fw(5, 10, 0, 0).efc_two_pairs());
        assert!(!fw(4, 9, 13, 33).efc_two_pairs());
        assert!(fw(6, 9, 13, 33).efc_two_pairs());
    }

    /// Old firmware decides whatever the driver offers, and RADV's 709-narrow-only offer
    /// decides whatever the firmware. No other driver's offer is read that way.
    #[test]
    fn two_pairs_follow_the_firmware_or_the_offer() {
        let old = Some(VcnFirmware::decode(5, 0x0910_d021));
        let fixed = Some(VcnFirmware::decode(5, 0x0910_d026));
        let vcn4 = Some(VcnFirmware::decode(4, 0x0911_8022));
        for (radv, fw, offered, want) in [
            (true, old, NARROW_709, EfcPairs::TwoPairs),
            (true, old, ALL, EfcPairs::TwoPairs),
            (true, fixed, NARROW_709, EfcPairs::TwoPairs),
            (true, None, NARROW_709, EfcPairs::TwoPairs),
            (true, fixed, ALL, EfcPairs::AsReported),
            (true, vcn4, ALL, EfcPairs::AsReported),
            (true, None, ALL, EfcPairs::AsReported),
            (false, old, NARROW_709, EfcPairs::AsReported),
        ] {
            assert_eq!(
                efc_pairs(radv, fw, offered, NARROW_709),
                want,
                "{radv} {fw:?} {offered:?}"
            );
        }
    }
}
