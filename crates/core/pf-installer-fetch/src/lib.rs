//! Download an installer, then check it before anyone runs it: SHA-256 against the signed
//! manifest, free disk space, and the Authenticode signature.
//!
//! Signer information comes from the same `WinVerifyTrust` state used for verification.
//! A second file parse would inspect different bytes.

#![cfg(windows)]

use std::io::{Read, Seek, Write};
use std::os::windows::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};

/// 3× download size: installer + the extract dir it unpacks into + headroom.
const DISK_MARGIN: u64 = 3;

/// Target plus one previous installer, for manual rollback.
const KEEP_INSTALLERS: usize = 2;

/// Sets a file that failed a check aside as `.bad`, so a resume never continues from it.
pub fn quarantine(part: &Path) {
    let bad = part.with_extension("bad");
    let _ = std::fs::remove_file(&bad);
    let _ = std::fs::rename(part, &bad);
}

/// Fetches `url` into `part`, resuming a partial file, and reports `(received, total)`.
/// `user_agent` names the caller in the server's log.
pub fn download(
    url: &str,
    part: &Path,
    user_agent: &str,
    progress: &dyn Fn(u64, Option<u64>),
) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err("installer url must be https".into());
    }
    // Connect timeout only. A whole-request deadline would abort a slow but healthy
    // multi-MB download.
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(std::time::Duration::from_secs(15)))
        .max_redirects(3)
        .user_agent(user_agent)
        .build()
        .into();

    let existing = std::fs::metadata(part).map(|m| m.len()).unwrap_or(0);
    let ranged = |from: u64| {
        let mut req = agent.get(url);
        if from > 0 {
            req = req.header("Range", &format!("bytes={from}-"));
        }
        req.call()
    };
    // A resume that the server refuses is usually a `.part` at or past the object's length —
    // 416 says so outright. The file is never touched on this path, so without a restart every
    // later attempt at this version replays the same refusal forever. Drop it and retry whole,
    // once, so a wedged leftover costs one download rather than the update.
    let resp = match ranged(existing) {
        Ok(resp) => resp,
        Err(e) if existing > 0 => {
            tracing::warn!(
                error = %e,
                "update: resuming the partial download was refused — starting it again from scratch"
            );
            let _ = std::fs::remove_file(part);
            ranged(0).map_err(|e| match e {
                ureq::Error::StatusCode(code) => format!("download returned HTTP {code}"),
                other => format!("download failed: {other}"),
            })?
        }
        Err(e) => {
            return Err(match e {
                ureq::Error::StatusCode(code) => format!("download returned HTTP {code}"),
                other => format!("download failed: {other}"),
            })
        }
    };

    let resumed = resp.status() == 206;
    let content_len: Option<u64> = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok());
    let total = content_len.map(|l| if resumed { existing + l } else { l });
    if let Some(t) = total {
        preflight_disk(part, t.saturating_mul(DISK_MARGIN))?;
    }

    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        // Do not truncate at open: a 206 appends; a fresh download uses `set_len(0)` below.
        .truncate(false)
        .open(part)
        .map_err(|e| format!("open staging file: {e}"))?;
    let mut received = if resumed {
        file.seek(std::io::SeekFrom::End(0))
            .map_err(|e| format!("seek: {e}"))?
    } else {
        file.set_len(0).map_err(|e| format!("truncate: {e}"))?;
        0
    };
    progress(received, total);

    // Stream to disk. `read_to_vec` would load the installer; ureq 3's body-read caps
    // do not apply here.
    let mut reader = resp.into_body().into_reader();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf).map_err(|e| format!("read: {e}"))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])
            .map_err(|e| format!("write: {e}"))?;
        received += n as u64;
        progress(received, total);
    }
    file.sync_all().map_err(|e| format!("fsync: {e}"))?;
    if let Some(t) = total {
        if received != t {
            return Err(format!("download truncated: {received} of {t} bytes"));
        }
    }
    Ok(())
}

pub fn verify_sha256(path: &Path, expected_hex: &str) -> Result<(), String> {
    let mut file = std::fs::File::open(path).map_err(|e| format!("open for hashing: {e}"))?;
    let mut ctx = aws_lc_rs::digest::Context::new(&aws_lc_rs::digest::SHA256);
    let mut buf = [0u8; 128 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("read for hashing: {e}"))?;
        if n == 0 {
            break;
        }
        ctx.update(&buf[..n]);
    }
    let got = hex::encode(ctx.finish());
    if got != expected_hex.to_ascii_lowercase() {
        return Err(format!(
            "installer sha256 mismatch: got {got}, manifest says {expected_hex}"
        ));
    }
    Ok(())
}

fn preflight_disk(at: &Path, needed: u64) -> Result<(), String> {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let dir = at.parent().unwrap_or(at);
    let mut free: u64 = 0;
    // SAFETY: `HSTRING` is a valid path that outlives the call; `free` is a live local.
    // The API retains neither.
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(dir.as_os_str()), Some(&mut free), None, None) }
        .map_err(|e| format!("disk preflight: {e}"))?;
    if free < needed {
        return Err(format!(
            "not enough disk space for the update: {free} bytes free, {needed} needed"
        ));
    }
    Ok(())
}

/// Authenticode. With `subject` (stable): `S_OK` trusted chain, and the signing cert's
/// simple display name equals it — the publisher identity that survives leaf rotation.
/// Without: valid embedded signature (untrusted root allowed); leaf SHA-256 ∈ `pins`
/// when pins are present.
///
/// The leaf comes from the same `WinVerifyTrust` state via `WTHelperGetProvSignerFromChain`.
pub fn verify_authenticode(
    path: &Path,
    pins: &[String],
    subject: Option<&str>,
) -> Result<(), String> {
    use windows::core::{GUID, PCWSTR};
    use windows::Win32::Foundation::{CERT_E_UNTRUSTEDROOT, S_OK};
    use windows::Win32::Security::WinTrust::{
        WTHelperGetProvSignerFromChain, WTHelperProvDataFromStateData, WinVerifyTrust,
        WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0, WINTRUST_FILE_INFO,
        WTD_CHOICE_FILE, WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY,
        WTD_UI_NONE,
    };

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let file_info = WINTRUST_FILE_INFO {
        cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(wide.as_ptr()),
        hFile: Default::default(),
        pgKnownSubject: std::ptr::null_mut(),
    };
    let mut data = WINTRUST_DATA {
        cbStruct: std::mem::size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 {
            pFile: (&raw const file_info).cast_mut(),
        },
        dwStateAction: WTD_STATEACTION_VERIFY,
        ..Default::default()
    };
    let mut action: GUID = WINTRUST_ACTION_GENERIC_VERIFY_V2;

    // SAFETY: `data`, the `file_info` it points to, and the path's wide buffer all outlive
    // the call; `action` is a live mutable GUID. WinVerifyTrust reads the structs and stores
    // its state into `data.hWVTStateData`, released by the CLOSE call below.
    let status = unsafe {
        WinVerifyTrust(
            Default::default(),
            &mut action,
            &mut data as *mut _ as *mut core::ffi::c_void,
        )
    };
    let verdict = (|| {
        let ok = status == S_OK.0 || (subject.is_none() && status == CERT_E_UNTRUSTEDROOT.0);
        if !ok {
            return Err(format!(
                "installer Authenticode signature is invalid{} (WinVerifyTrust 0x{status:08x})",
                if subject.is_some() {
                    " or does not chain to a trusted root"
                } else {
                    ""
                }
            ));
        }
        if pins.is_empty() && subject.is_none() {
            tracing::warn!(
                "update manifest carries no Authenticode subject or leaf pins — accepting on \
                 the manifest sha256 + signature validity alone"
            );
            return Ok(());
        }
        // Same-state leaf: do not parse the file again.
        // SAFETY: `hWVTStateData` is the live VERIFY state (status already OK). The
        // returned pointer borrows that state until CLOSE below, and is null-checked.
        let prov = unsafe { WTHelperProvDataFromStateData(data.hWVTStateData) };
        if prov.is_null() {
            return Err("WinVerifyTrust returned no provider state".into());
        }
        // SAFETY: `prov` was null-checked and borrows the same live verification state;
        // index 0 addresses the primary (only) signer, no counter-signer requested.
        let signer = unsafe { WTHelperGetProvSignerFromChain(prov, 0, false, 0) };
        if signer.is_null() {
            return Err("no signer in the Authenticode chain".into());
        }
        // SAFETY: `signer` was null-checked and borrows the live verification state; the
        // chain array is length/null-checked before indexing, and the CERT_CONTEXT borrows
        // the same state — every read of it happens before the CLOSE call below.
        let leaf = unsafe {
            let s = &*signer;
            if s.csCertChain == 0 || s.pasCertChain.is_null() {
                return Err("empty Authenticode cert chain".into());
            }
            // `pasCertChain[0]` is the signing cert (leaf → root).
            &*(*s.pasCertChain).pCert
        };
        if let Some(expected) = subject {
            use windows::Win32::Security::Cryptography::{
                CertGetNameStringW, CERT_CONTEXT, CERT_NAME_SIMPLE_DISPLAY_TYPE,
            };
            let leaf_ptr: *const CERT_CONTEXT = leaf;
            // Two-call `CertGetNameStringW`: required length (including NUL), then the string.
            // SAFETY: `leaf` borrows the live verification state; the length call only reads
            // the context.
            let len = unsafe {
                CertGetNameStringW(leaf_ptr, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, None, None)
            } as usize;
            let mut buf = vec![0u16; len.max(1)];
            // SAFETY: same live context; `buf` is a valid mutable u16 buffer whose length the
            // slice itself carries.
            let n = unsafe {
                CertGetNameStringW(
                    leaf_ptr,
                    CERT_NAME_SIMPLE_DISPLAY_TYPE,
                    0,
                    None,
                    Some(&mut buf),
                )
            } as usize;
            let name = String::from_utf16_lossy(&buf[..n.saturating_sub(1)]);
            if !name.eq_ignore_ascii_case(expected) {
                return Err(format!(
                    "installer signing subject {name:?} does not match the manifest's {expected:?}"
                ));
            }
        }
        if !pins.is_empty() {
            // SAFETY: `pbCertEncoded`/`cbCertEncoded` describe the DER buffer owned by the live
            // cert context above; the slice is consumed (hashed) before the state is closed.
            let der = unsafe {
                std::slice::from_raw_parts(leaf.pbCertEncoded, leaf.cbCertEncoded as usize)
            };
            let fp = hex::encode(aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, der));
            if !pins.iter().any(|p| p.eq_ignore_ascii_case(&fp)) {
                return Err(format!(
                    "installer signing-leaf fingerprint {fp} matches none of the manifest's \
                     {} pin(s)",
                    pins.len()
                ));
            }
        }
        Ok(())
    })();

    // CLOSE even when `verdict` is Err; the state is live until this call.
    data.dwStateAction = WTD_STATEACTION_CLOSE;
    // SAFETY: same live `data`/`file_info`/`action` as the VERIFY call; CLOSE releases
    // `hWVTStateData`, after which no borrow of the state remains (the leaf/DER reads all
    // happened inside `verdict` above).
    unsafe {
        WinVerifyTrust(
            Default::default(),
            &mut action,
            &mut data as *mut _ as *mut core::ffi::c_void,
        )
    };
    verdict
}

/// Deletes the files in `dir` whose name starts with `prefix`, keeping `keep_newest` and the
/// newest one besides it.
pub fn prune_installers(dir: &Path, prefix: &str, keep_newest: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut exes: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p != keep_newest)
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.starts_with(prefix))
                .unwrap_or(false)
        })
        .map(|p| {
            let t = p
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            (t, p)
        })
        .collect();
    exes.sort_by_key(|e| std::cmp::Reverse(e.0));
    for (_, p) in exes.into_iter().skip(KEEP_INSTALLERS - 1) {
        let _ = std::fs::remove_file(p);
    }
}
