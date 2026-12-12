//! The scale map: the desktop scale the host remembers per screen, in `display-scale.json`,
//! and the keys it is filed under. Only the screen reads and writes it.

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use crate::identity::{identity_key, identity_policy_for, screen_of, write_private};

const SCALE_FILE: &str = "display-scale.json";

/// Scale-map key: [`identity_key`], or `"shared"` for Shared/anonymous, under the device's
/// own identity policy. A shared further screen keys by its index, `"shared-s<index>"`: screen 1
/// of every device alike. Neither collides with an identity key, which is 64 hex chars.
pub(super) fn scale_key(
    fp: Option<[u8; 32]>,
    mode: (u32, u32),
    default: crate::policy::Identity,
) -> String {
    let key = scale_key_for(identity_policy_for(fp, default), fp, mode);
    match screen_of(crate::policy::fp_hex(fp)) {
        Some((_, k)) if k != 0 && key == "shared" => format!("shared-s{k}"),
        _ => key,
    }
}

/// [`scale_key`] with policy already resolved (no global prefs).
fn scale_key_for(
    policy: crate::policy::Identity,
    fp: Option<[u8; 32]>,
    mode: (u32, u32),
) -> String {
    use crate::policy::Identity;
    match (policy, fp) {
        (Identity::Shared, _) | (_, None) => "shared".to_string(),
        (Identity::PerClient, Some(fp)) => identity_key(fp, mode, false),
        (Identity::PerClientMode, Some(fp)) => identity_key(fp, mode, true),
    }
}

/// The scale-map key of a Windows host: the device and the size of its display. Windows keeps
/// a scale per display size already, and the host only stops it being forgotten. `None` for
/// a device with no identity of its own, whose display other devices use too.
pub(super) fn sized_scale_key(
    fp: Option<[u8; 32]>,
    mode: (u32, u32),
    default: crate::policy::Identity,
) -> Option<String> {
    sized_scale_key_for(identity_policy_for(fp, default), fp, mode)
}

/// [`sized_scale_key`] with policy already resolved (no global prefs).
fn sized_scale_key_for(
    policy: crate::policy::Identity,
    fp: Option<[u8; 32]>,
    mode: (u32, u32),
) -> Option<String> {
    if policy == crate::policy::Identity::Shared {
        return None;
    }
    Some(identity_key(fp?, mode, true))
}

/// Client-key → desktop-scale, for the desktops that forget it. GNOME never rematches
/// `RecordVirtual` EDIDs (fresh serial, no override). Windows files a scale under the exact
/// EDID, which changes with the mode, the refresh rate and the client's panel. On both the
/// host stores the scale and its backend reapplies it. KDE keeps the scale once the id is
/// stable, the host's own included: the `kwin:<output>` and `kwin` keys are the scales the
/// host set last, on that output and on any, which tell them from one the player set.
pub(super) struct ScaleMap {
    path: PathBuf,
    map: std::collections::BTreeMap<String, f64>,
}

impl ScaleMap {
    fn load() -> Self {
        Self::load_from(pf_paths::config_dir().join(SCALE_FILE))
    }

    /// Empty on first run. One unreadable value loses only its entry; a non-finite scale or
    /// one outside 0.25..=8.0 (a hand-edited file can store anything) is dropped too. A file
    /// that is not a map, or that the OS refused, keeps nothing and says so.
    fn load_from(path: PathBuf) -> Self {
        let raw: std::collections::BTreeMap<String, serde_json::Value> = match std::fs::read(&path)
        {
            Ok(b) => serde_json::from_slice(&b).unwrap_or_else(|e| {
                tracing::warn!(path = %path.display(), error = %e,
                        "display-scale.json is not a map — every remembered scale is forgotten");
                Default::default()
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Default::default(),
            Err(e) => {
                tracing::warn!(path = %path.display(), error = %e,
                        "display-scale.json could not be read — remembered scales do not apply");
                Default::default()
            }
        };
        let map = raw
            .into_iter()
            .filter_map(|(k, v)| {
                let s = v.as_f64()?;
                (s.is_finite() && (0.25..=8.0).contains(&s)).then_some((k, s))
            })
            .collect();
        Self { path, map }
    }

    pub(super) fn get(&self, key: &str) -> Option<f64> {
        self.map.get(key).copied()
    }

    pub(super) fn set(&mut self, key: &str, scale: f64) {
        if !scale.is_finite() || !(0.25..=8.0).contains(&scale) {
            return;
        }
        self.map.insert(key.to_string(), scale);
        let Ok(bytes) = serde_json::to_vec_pretty(&self.map) else {
            return;
        };
        write_private(&self.path, &bytes, "the remembered scale");
    }
}

/// Process-wide scale map, loaded once.
pub(super) fn scales() -> &'static Mutex<ScaleMap> {
    static MAP: OnceLock<Mutex<ScaleMap>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(ScaleMap::load()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fp(n: u8) -> [u8; 32] {
        let mut f = [0u8; 32];
        f[0] = n;
        f
    }

    #[test]
    fn scale_key_follows_the_identity_policy() {
        use crate::policy::Identity;
        assert_eq!(
            scale_key_for(Identity::Shared, Some(fp(1)), (1920, 1080)),
            "shared"
        );
        assert_eq!(
            scale_key_for(Identity::PerClient, None, (1920, 1080)),
            "shared"
        );
        let pc = scale_key_for(Identity::PerClient, Some(fp(1)), (1920, 1080));
        assert_eq!(pc, identity_key(fp(1), (1920, 1080), false));
        let pcm = scale_key_for(Identity::PerClientMode, Some(fp(1)), (1920, 1080));
        assert!(pcm.ends_with("@1920x1080"));
    }

    #[test]
    fn a_sized_scale_key_names_a_device_and_a_size_or_nothing() {
        use crate::policy::Identity;
        let size = (3840, 2160);
        let sized = identity_key(fp(1), size, true);
        for policy in [Identity::PerClient, Identity::PerClientMode] {
            assert_eq!(
                sized_scale_key_for(policy, Some(fp(1)), size),
                Some(sized.clone())
            );
            assert_eq!(sized_scale_key_for(policy, None, size), None);
        }
        assert_eq!(
            sized_scale_key_for(Identity::Shared, Some(fp(1)), size),
            None
        );
    }

    /// A tablet whose overlay says per-client remembers its own scale on a shared-identity
    /// host: the key follows the same per-device identity the slot does.
    #[test]
    fn scale_key_follows_the_devices_own_identity_overlay() {
        crate::fake::in_child(
            module_path!(),
            "scale_key_follows_the_devices_own_identity_overlay",
            &[],
            || {
                let fp = fp(7);
                let hex = crate::policy::fp_hex(Some(fp)).unwrap();
                let doc = format!(
                    r#"{{"identity":"shared","clients":{{"{hex}":{{"identity":"per-client"}}}}}}"#
                );
                std::fs::write(pf_paths::config_dir().join("display-settings.json"), doc).unwrap();
                let key = scale_key(Some(fp), (1920, 1080), crate::policy::Identity::Shared);
                assert_eq!(
                    key,
                    scale_key_for(crate::policy::Identity::PerClient, Some(fp), (1920, 1080))
                );
            },
        );
    }

    /// Under a shared identity a further screen keeps a scale of its own, by its index. One
    /// whose device's overlay says per-client keys by its own identity.
    #[test]
    fn a_further_screen_keys_its_scale_by_its_device() {
        crate::fake::in_child(
            module_path!(),
            "a_further_screen_keys_its_scale_by_its_device",
            &[],
            || {
                let hex = crate::policy::fp_hex(Some(fp(7))).unwrap();
                let doc = format!(
                    r#"{{"identity":"shared","clients":{{"{hex}":{{"identity":"per-client"}}}}}}"#
                );
                std::fs::write(pf_paths::config_dir().join("display-settings.json"), doc).unwrap();
                crate::identity::remember_screen_of(fp(9), fp(7), 1);
                crate::identity::remember_screen_of(fp(5), fp(4), 2);
                let shared = crate::policy::Identity::Shared;
                let mode = (1920, 1080);
                assert_eq!(
                    scale_key(Some(fp(9)), mode, shared),
                    identity_key(fp(9), mode, false)
                );
                assert_eq!(scale_key(Some(fp(5)), mode, shared), "shared-s2");
                assert_eq!(scale_key(Some(fp(4)), mode, shared), "shared");
            },
        );
    }

    #[test]
    fn one_bad_scale_entry_costs_only_itself() {
        // A hand-edited or half-written value loses its own entry, not every client's scale.
        let dir = std::env::temp_dir().join(format!("pf-scale-bad-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("scale.json");
        std::fs::write(&path, br#"{"a": 1.5, "b": "1.5", "c": 100.0}"#).unwrap();
        let m = ScaleMap::load_from(path);
        assert_eq!(m.get("a"), Some(1.5));
        assert_eq!(m.get("b"), None);
        assert_eq!(m.get("c"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scale_map_roundtrips_and_rejects_junk() {
        // Its own dir: `set` hardens the parent, which must not be the shared temp root.
        let dir = std::env::temp_dir().join(format!("pf-scale-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("scale.json");
        let mut m = ScaleMap {
            path: path.clone(),
            map: Default::default(),
        };
        assert_eq!(m.get("k"), None);
        m.set("k", 1.5);
        m.set("bad-nan", f64::NAN);
        m.set("bad-range", 100.0);
        assert_eq!(m.get("k"), Some(1.5));
        assert_eq!(m.get("bad-nan"), None);
        assert_eq!(m.get("bad-range"), None);
        let bytes = std::fs::read(&path).unwrap();
        let reread: std::collections::BTreeMap<String, f64> =
            serde_json::from_slice(&bytes).unwrap();
        assert_eq!(reread.get("k"), Some(&1.5));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
