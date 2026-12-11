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
    PARAMS.get_or_init(|| parse(std::env::args().nth(1), dirs));
}

/// The launch object: `argv1` when it holds a JSON object, else the first `launch.json` in
/// `dirs`. Anything else reads as no parameters.
fn parse(argv1: Option<String>, dirs: &[PathBuf]) -> HashMap<String, String> {
    let raw = argv1.filter(|arg| arg.starts_with('{')).or_else(|| {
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

#[cfg(test)]
mod tests {
    use super::parse;

    /// argv[1] wins when it is a JSON object; otherwise the first folder holding a
    /// `launch.json` does, and a value that is not a string is skipped.
    #[test]
    fn launch_parameters_come_from_argv_then_the_first_folder_with_a_file() {
        let root = std::env::temp_dir().join(format!("pf-launch-{}", std::process::id()));
        let (title, data) = (root.join("title"), root.join("data"));
        std::fs::create_dir_all(&title).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(
            data.join("launch.json"),
            r#"{"telemetry":"10.0.0.2:9","n":1}"#,
        )
        .unwrap();
        let dirs = [title.clone(), data];
        let from = |argv1: Option<&str>| parse(argv1.map(String::from), &dirs);
        assert_eq!(from(None)["telemetry"], "10.0.0.2:9");
        assert!(!from(None).contains_key("n"), "a number is not a parameter");
        assert_eq!(from(Some(r#"{"telemetry":"argv"}"#))["telemetry"], "argv");
        assert_eq!(
            from(Some("nxlink"))["telemetry"],
            "10.0.0.2:9",
            "argv[1] that is no object"
        );
        std::fs::write(title.join("launch.json"), r#"{"telemetry_level":"debug"}"#).unwrap();
        assert_eq!(
            from(None).get("telemetry"),
            None,
            "the first folder with a file wins"
        );
        assert!(parse(Some("[1]".into()), &[]).is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
