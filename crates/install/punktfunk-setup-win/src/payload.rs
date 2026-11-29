//! What the D3 sandwich carries: one tar, xz-compressed behind the x86 BCJ filter (which
//! makes the exes and DLLs pack smaller), holding up to three trees plus a manifest:
//!
//!   runtime/       the self-contained WinAppSDK set the wizard runs from (always)
//!   app/           what lands in `{app}` (the installer)
//!   staging/       driver payloads the plan hands `driver install --dir <staging>\…`
//!   manifest.json  `{ artifact, version, uninstaller }` — decides the mode (D1, D6)
//!
//! Both directions stream through the compressor, so a 500 MB tree never sits in memory.
//! `extract` relies on the tar crate's path checks (no `..`, no absolute paths), so a crafted
//! archive cannot escape the extract dir; the footer sha (`overlay`) plus the Authenticode
//! signature over the whole file are what make the bytes trusted in the first place.

use std::io::{Read, Write};
use std::path::Path;

use punktfunk_setup::platform::windows::plan::Artifact;
use serde::{Deserialize, Serialize};

pub const MANIFEST: &str = "manifest.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub artifact: Artifact,
    pub version: String,
    /// D6: the payload-less `unins000.exe` — runtime only, teardown path only.
    pub uninstaller: bool,
}

/// The trees to pack; `None` is simply absent from the archive.
pub struct Trees<'a> {
    pub runtime: &'a Path,
    pub app: Option<&'a Path>,
    pub staging: Option<&'a Path>,
}

/// Uncompressed bytes per xz block: one preset-9 dictionary.
const BLOCK: u64 = 64 << 20;

/// What the xz decoder may hold at once to run blocks side by side. A block in flight takes about
/// 175 MiB (its dictionary and buffers), so this lets two decode together.
const DECODE_MEM: u64 = 400 << 20;

pub fn build(trees: &Trees, manifest: &Manifest) -> Result<Vec<u8>, String> {
    build_in_blocks(trees, manifest, BLOCK)
}

fn build_in_blocks(trees: &Trees, manifest: &Manifest, block: u64) -> Result<Vec<u8>, String> {
    use liblzma::stream::{Check, Filters, LzmaOptions, MtStreamBuilder};
    let mut filters = Filters::new();
    filters.x86();
    filters.lzma2(&LzmaOptions::new_preset(9).map_err(|e| e.to_string())?);
    // A block per dictionary, so blocks compress on separate threads for a little more size, and
    // `decoder` reads them on separate threads. Still one xz stream.
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get() as u32);
    let stream = MtStreamBuilder::new()
        .threads(threads)
        .block_size(block)
        .filters(filters)
        .check(Check::Crc64)
        .encoder()
        .map_err(|e| e.to_string())?;
    let mut tar = tar::Builder::new(liblzma::write::XzEncoder::new_stream(Vec::new(), stream));
    tar.follow_symlinks(false);
    append(&mut tar, "runtime", trees.runtime)?;
    if let Some(app) = trees.app {
        append(&mut tar, "app", app)?;
    }
    if let Some(staging) = trees.staging {
        append(&mut tar, "staging", staging)?;
    }
    // Last on purpose: `inspect` stops streaming as soon as it has read it.
    let json = serde_json::to_vec_pretty(manifest).map_err(|e| e.to_string())?;
    let mut header = tar::Header::new_gnu();
    header.set_size(json.len() as u64);
    header.set_mode(0o644);
    header.set_cksum();
    tar.append_data(&mut header, MANIFEST, json.as_slice())
        .map_err(|e| e.to_string())?;
    let mut enc = tar.into_inner().map_err(|e| e.to_string())?;
    enc.flush().map_err(|e| e.to_string())?;
    enc.finish().map_err(|e| e.to_string())
}

fn append<W: Write>(tar: &mut tar::Builder<W>, name: &str, dir: &Path) -> Result<(), String> {
    tar.append_dir_all(name, dir)
        .map_err(|e| format!("{}: {e}", dir.display()))
}

/// An xz reader that decodes the packer's blocks on separate threads, as many as `DECODE_MEM`
/// allows. The decode runs ahead of the reader, so it overlaps the file writes.
fn decoder(payload: &[u8]) -> Result<liblzma::read::XzDecoder<&[u8]>, String> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get() as u32);
    let stream = liblzma::stream::MtStreamBuilder::new()
        .threads(threads)
        .memlimit_threading(DECODE_MEM)
        .memlimit_stop(u64::MAX)
        .decoder()
        .map_err(|e| e.to_string())?;
    Ok(liblzma::read::XzDecoder::new_stream(payload, stream))
}

/// Unpack into `into` (created as needed) and return the manifest.
///
/// The threaded decoder reads first. If it fails, for instance on an allocation, the plain one
/// reads the payload again with one block's memory and overwrites what the first pass wrote. A
/// payload that is cut short fails both.
pub fn extract(payload: &[u8], into: &Path) -> Result<Manifest, String> {
    unpack_or_retry(payload, into, decoder(payload))
}

fn unpack_or_retry<R: Read>(
    payload: &[u8],
    into: &Path,
    first: Result<R, String>,
) -> Result<Manifest, String> {
    if let Err(e) = first.and_then(|xz| unpack(xz, into)) {
        eprintln!("threaded unpack, retrying on one thread: {e}");
        unpack(liblzma::read::XzDecoder::new(payload), into)?;
    }
    manifest_at(into)
}

fn unpack<R: Read>(xz: R, into: &Path) -> Result<(), String> {
    tar::Archive::new(xz)
        .unpack(into)
        .map_err(|e| format!("unpack into {}: {e}", into.display()))
}

pub fn manifest_at(root: &Path) -> Result<Manifest, String> {
    let text =
        std::fs::read_to_string(root.join(MANIFEST)).map_err(|e| format!("{MANIFEST}: {e}"))?;
    serde_json::from_str(&text).map_err(|e| format!("{MANIFEST}: {e}"))
}

/// Read the manifest and count entries without touching the disk.
pub fn peek(payload: &[u8]) -> Result<(Manifest, usize), String> {
    let mut archive = tar::Archive::new(liblzma::read::XzDecoder::new(payload));
    let mut count = 0;
    for entry in archive.entries().map_err(|e| e.to_string())? {
        let mut entry = entry.map_err(|e| e.to_string())?;
        count += 1;
        if entry.path().map_err(|e| e.to_string())?.as_os_str() == MANIFEST {
            let mut text = String::new();
            entry.read_to_string(&mut text).map_err(|e| e.to_string())?;
            let manifest = serde_json::from_str(&text).map_err(|e| format!("{MANIFEST}: {e}"))?;
            return Ok((manifest, count));
        }
    }
    Err(format!("no {MANIFEST} in the payload"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(root: &Path, files: &[(&str, &[u8])]) {
        for (rel, bytes) in files {
            let p = root.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, bytes).unwrap();
        }
    }

    fn manifest() -> Manifest {
        Manifest {
            artifact: Artifact::Host,
            version: "0.35.0".into(),
            uninstaller: false,
        }
    }

    #[test]
    fn the_three_trees_and_the_manifest_round_trip() {
        let src = tempfile::tempdir().unwrap();
        tree(
            src.path(),
            &[
                ("runtime/microsoft.ui.xaml.dll", b"xaml"),
                ("runtime/en-us/microsoft.ui.xaml.dll.mui", b"mui"),
                ("app/punktfunk-host.exe", &[0x4d, 0x5a, 0, 1, 2, 3]),
                ("app/web/.output/index.mjs", b"export {}"),
                ("staging/pfvdisplay/pf_vdisplay.inf", b"[Version]"),
                ("app/staging/pfvdisplay/pf_vdisplay_seats.inf", b"[Version]"),
            ],
        );
        let payload = build(
            &Trees {
                runtime: &src.path().join("runtime"),
                app: Some(&src.path().join("app")),
                staging: Some(&src.path().join("staging")),
            },
            &manifest(),
        )
        .unwrap();

        let (peeked, entries) = peek(&payload).unwrap();
        assert_eq!(peeked, manifest());
        assert!(entries > 5, "{entries}");

        let dst = tempfile::tempdir().unwrap();
        assert_eq!(extract(&payload, dst.path()).unwrap(), manifest());
        for (rel, bytes) in [
            ("runtime/microsoft.ui.xaml.dll", &b"xaml"[..]),
            ("runtime/en-us/microsoft.ui.xaml.dll.mui", b"mui"),
            ("app/web/.output/index.mjs", b"export {}"),
            ("staging/pfvdisplay/pf_vdisplay.inf", b"[Version]"),
            ("app/staging/pfvdisplay/pf_vdisplay_seats.inf", b"[Version]"),
        ] {
            assert_eq!(std::fs::read(dst.path().join(rel)).unwrap(), bytes, "{rel}");
        }
    }

    // D6: the uninstaller carries the runtime and the manifest, nothing else.
    #[test]
    fn a_runtime_only_payload_has_no_app_tree() {
        let src = tempfile::tempdir().unwrap();
        tree(src.path(), &[("runtime/microsoft.ui.dll", b"ui")]);
        let payload = build(
            &Trees {
                runtime: &src.path().join("runtime"),
                app: None,
                staging: None,
            },
            &Manifest {
                uninstaller: true,
                ..manifest()
            },
        )
        .unwrap();
        let dst = tempfile::tempdir().unwrap();
        let m = extract(&payload, dst.path()).unwrap();
        assert!(m.uninstaller);
        assert!(dst.path().join("runtime/microsoft.ui.dll").is_file());
        assert!(!dst.path().join("app").exists());
    }

    /// 5 MiB of noise in blocks of 1 MiB, so the threaded decoder has several to read.
    fn many_blocks() -> (Vec<u8>, Vec<u8>) {
        let src = tempfile::tempdir().unwrap();
        let mut state = 0x2545_f491_4f6c_dd1du64;
        let bytes: Vec<u8> = (0..(5 << 20))
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 24) as u8
            })
            .collect();
        tree(src.path(), &[("runtime/big.bin", &bytes)]);
        let payload = build_in_blocks(
            &Trees {
                runtime: &src.path().join("runtime"),
                app: None,
                staging: None,
            },
            &manifest(),
            1 << 20,
        )
        .unwrap();
        (bytes, payload)
    }

    #[test]
    fn a_payload_of_many_blocks_round_trips() {
        let (bytes, payload) = many_blocks();
        let dst = tempfile::tempdir().unwrap();
        assert_eq!(extract(&payload, dst.path()).unwrap(), manifest());
        assert!(std::fs::read(dst.path().join("runtime/big.bin")).unwrap() == bytes);
        assert!(extract(&payload[..payload.len() / 2], dst.path()).is_err());
    }

    /// Reads `left` bytes, then fails the way the threaded decoder does when an allocation fails.
    struct DiesAfter<R> {
        inner: R,
        left: usize,
    }

    impl<R: Read> Read for DiesAfter<R> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.left == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::OutOfMemory,
                    "can't allocate memory",
                ));
            }
            let n = buf.len().min(self.left);
            let read = self.inner.read(&mut buf[..n])?;
            self.left -= read;
            Ok(read)
        }
    }

    #[test]
    fn a_threaded_decoder_that_fails_is_retried_on_one_thread() {
        let (bytes, payload) = many_blocks();
        // Dies in the middle of big.bin, so the first pass leaves a cut file the retry replaces.
        let midway = DiesAfter {
            inner: liblzma::read::XzDecoder::new(&payload[..]),
            left: 2 << 20,
        };
        let dst = tempfile::tempdir().unwrap();
        assert_eq!(
            unpack_or_retry(&payload, dst.path(), Ok(midway)).unwrap(),
            manifest()
        );
        assert!(std::fs::read(dst.path().join("runtime/big.bin")).unwrap() == bytes);

        // A decoder that does not start at all.
        let dst = tempfile::tempdir().unwrap();
        let none = Err::<std::io::Empty, _>("no decoder".to_string());
        assert_eq!(
            unpack_or_retry(&payload, dst.path(), none).unwrap(),
            manifest()
        );
        assert!(std::fs::read(dst.path().join("runtime/big.bin")).unwrap() == bytes);
    }

    #[test]
    fn a_truncated_payload_is_an_error_not_a_partial_tree() {
        let src = tempfile::tempdir().unwrap();
        tree(src.path(), &[("runtime/a.dll", &[7u8; 4096])]);
        let payload = build(
            &Trees {
                runtime: &src.path().join("runtime"),
                app: None,
                staging: None,
            },
            &manifest(),
        )
        .unwrap();
        let dst = tempfile::tempdir().unwrap();
        assert!(extract(&payload[..payload.len() / 2], dst.path()).is_err());
    }
}
