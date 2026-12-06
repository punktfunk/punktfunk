//! Pins a tablet to an output through KWin's input-device D-Bus object. Without a pin KWin
//! maps a tablet onto the active output, which follows focus.

use anyhow::{Context, Result};
use ashpd::zbus;
use std::path::Path;
use std::time::{Duration, Instant};

/// How long the device's D-Bus object may take to appear after the tablet is made.
const APPEAR_BUDGET: Duration = Duration::from_secs(2);
const RETRY: Duration = Duration::from_millis(50);

/// Sets the `outputName` of the tablet at `node` (`/dev/input/eventN`) to `head`. KWin keeps
/// it in kcminputrc. The object appears once libinput adds the device, so a failed set is
/// retried until [`APPEAR_BUDGET`].
pub(crate) fn map_tablet(node: &Path, head: &str) -> Result<Option<String>> {
    let path = input_device_path(node)
        .with_context(|| format!("{} is not an event node", node.display()))?;
    let rt = pf_portal::portal_runtime().map_err(anyhow::Error::msg)?;
    rt.block_on(async {
        let conn = pf_portal::session_bus()
            .await
            .context("connect session D-Bus (KWin input device)")?;
        let deadline = Instant::now() + APPEAR_BUDGET;
        loop {
            let set = conn
                .call_method(
                    Some("org.kde.KWin"),
                    path.as_str(),
                    Some("org.freedesktop.DBus.Properties"),
                    "Set",
                    &(
                        "org.kde.KWin.InputDevice",
                        "outputName",
                        zbus::zvariant::Value::from(head),
                    ),
                )
                .await;
            match set {
                Ok(_) => return Ok(Some(head.to_owned())),
                Err(e) if Instant::now() >= deadline => {
                    return Err(e).with_context(|| format!("set outputName on {path}"));
                }
                Err(_) => tokio::time::sleep(RETRY).await,
            }
        }
    })
}

/// KWin's object path for `/dev/input/eventN`.
fn input_device_path(node: &Path) -> Option<String> {
    let name = node.file_name()?.to_str()?;
    name.starts_with("event")
        .then(|| format!("/org/kde/KWin/InputDevice/{name}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_event_node_names_its_kwin_object() {
        assert_eq!(
            input_device_path(Path::new("/dev/input/event17")).as_deref(),
            Some("/org/kde/KWin/InputDevice/event17")
        );
        assert_eq!(input_device_path(Path::new("/dev/uinput")), None);
        assert_eq!(input_device_path(Path::new("")), None);
    }
}
