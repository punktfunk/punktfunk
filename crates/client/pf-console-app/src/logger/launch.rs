//! Launch parameters: a JSON object in argv[1] when the loader passes one, else in `launch.json`
//! in the first folder the client names that has one. A developer's deploy writes them; a
//! player's launch has none, and every parameter is then absent.
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::OnceLock;

use tracing::Level;

/// The string values of the launch object; a value of another type is skipped.
static PARAMS: OnceLock<HashMap<String, String>> = OnceLock::new();

/// Reads the parameters once; a later call keeps the first read.
pub(super) fn read(dirs: &[PathBuf]) {
    PARAMS.get_or_init(|| {
        let raw = std::env::args()
            .nth(1)
            .filter(|arg| arg.starts_with('{'))
            .or_else(|| {
                dirs.iter()
                    .find_map(|dir| std::fs::read_to_string(dir.join("launch.json")).ok())
            });
        let Some(Ok(serde_json::Value::Object(object))) = raw.map(|raw| serde_json::from_str(&raw))
        else {
            return HashMap::new();
        };
        object
            .into_iter()
            .filter_map(|(key, value)| match value {
                serde_json::Value::String(value) => Some((key, value)),
                _ => None,
            })
            .collect()
    });
}

/// One launch parameter, `None` when absent or empty, and before [`super::init_subscriber`]
/// read them. A client reads the keys only it knows here.
pub fn launch_param(key: &str) -> Option<&'static str> {
    PARAMS
        .get()?
        .get(key)
        .map(String::as_str)
        .filter(|s| !s.is_empty())
}

/// `IP:PORT` of a `nc -lk` the log streams to beside the file; `None` means the file alone.
pub(super) fn telemetry_addr() -> Option<&'static str> {
    launch_param("telemetry")
}

/// Launch-time log level; `None` keeps the default.
pub(super) fn launch_level() -> Option<Level> {
    match launch_param("telemetry_level")?
        .to_ascii_lowercase()
        .as_str()
    {
        "trace" => Some(Level::TRACE),
        "debug" => Some(Level::DEBUG),
        "info" => Some(Level::INFO),
        "warn" => Some(Level::WARN),
        "error" => Some(Level::ERROR),
        _ => None,
    }
}
