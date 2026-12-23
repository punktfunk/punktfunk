//! A profile's picture on this console: the copy it keeps, then the host's.
use std::path::Path;

use crate::services::art;
use crate::services::library::LibraryError;

/// Hands `show` this console's copy of the picture at `path`, then the host's when it differs.
/// The copy keeps a face up with the host off. A `?v=` URL names its bytes, so a hit ends there;
/// a bare one, all a host before 0.46 sends, can change under the hit, so `read` still runs.
pub fn load_picture(
    dir: &Path,
    path: &str,
    read: impl FnOnce() -> Result<Vec<u8>, LibraryError>,
    mut show: impl FnMut(Vec<u8>),
) -> Result<(), LibraryError> {
    let kept = art::cached_picture(dir, path);
    if let Some(bytes) = &kept {
        show(bytes.clone());
        if path.contains("?v=") {
            return Ok(());
        }
    }
    let bytes = read()?;
    if kept.as_ref() != Some(&bytes) {
        art::store_picture(dir, path, &bytes);
        show(bytes);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::budget;
    use crate::services::library::{host_api, IMAGE_TYPES};
    use crate::services::test_host::{json, TestHost};
    use pf_client_core::library::{agent_within, fetch_host_art};
    use pf_client_core::profiles::enumerate;
    use punktfunk_core::quic::endpoint::generate_identity;

    #[test]
    fn a_picture_must_be_a_path_on_the_host() {
        let me = generate_identity().expect("this console's identity");
        punktfunk_core::tls::install_default_provider();
        let limits = budget::limits(budget::REQUEST);
        let https = agent_within(&me, [0; 32], limits).expect("an agent");
        let api = host_api("10.0.0.2", 47990, &me, [0; 32]);
        let elsewhere = "https://elsewhere.example/x.png";
        let read = fetch_host_art(&api, &https, elsewhere, &IMAGE_TYPES);
        assert!(matches!(read, Err(LibraryError::BadReply(_))));
    }

    #[test]
    fn a_kept_picture_shows_before_the_host_answers() {
        let dir = std::env::temp_dir().join(format!("pf-picture-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let load = |path: &str, host: Result<&[u8], LibraryError>| {
            let mut shown = Vec::new();
            let result = load_picture(&dir, path, || host.map(<[u8]>::to_vec), |b| shown.push(b));
            (result.is_ok(), shown)
        };
        let down = || Err(LibraryError::NotPaired);

        // First sight: the host's bytes, kept.
        assert_eq!(load("/a?v=1", Ok(b"one")), (true, vec![b"one".to_vec()]));
        // A versioned hit never reads the host, so a host that is off still shows it.
        assert_eq!(load("/a?v=1", down()), (true, vec![b"one".to_vec()]));
        // Nothing kept and no host: the initials stay.
        assert_eq!(load("/b", down()), (false, vec![]));

        assert_eq!(load("/b", Ok(b"old")), (true, vec![b"old".to_vec()]));
        // A bare URL is read again: the same bytes draw nothing new.
        assert_eq!(load("/b", Ok(b"old")), (true, vec![b"old".to_vec()]));
        // New bytes follow the copy, and the next launch starts from them.
        let replaced = vec![b"old".to_vec(), b"new".to_vec()];
        assert_eq!(load("/b", Ok(b"new")), (true, replaced));
        assert_eq!(load("/b", down()), (false, vec![b"new".to_vec()]));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Only a 404 means "no profiles": any other failure is the host not answering the ask.
    #[test]
    fn only_a_404_reads_as_no_profiles() {
        let me = generate_identity().expect("this console's identity");
        let listed = |status: u16| {
            let host = TestHost::start(move |_| json(status, "[]"));
            let limits = budget::limits(budget::REQUEST);
            let https = agent_within(&me, host.pin, limits).expect("an agent");
            enumerate(&host_api("127.0.0.1", host.port, &me, host.pin), &https)
        };
        assert!(matches!(listed(200), Ok(Some(_))));
        assert!(matches!(listed(404), Ok(None)));
        assert!(matches!(listed(401), Err(LibraryError::NotPaired)));
    }
}
