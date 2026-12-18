//! Which Bluetooth devices are game controllers, from the properties BlueZ keeps for each.

/// The controller maker, for the pair gesture the board shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    PlayStation,
    Xbox,
    Nintendo,
    Other,
}

/// The properties of one BlueZ `Device1` that the filter reads.
#[derive(Clone, Debug, Default)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) struct DeviceProps {
    pub name: Option<String>,
    /// Class of Device, classic Bluetooth only.
    pub class: Option<u32>,
    /// GAP appearance, Bluetooth LE only.
    pub appearance: Option<u16>,
    pub icon: Option<String>,
    pub uuids: Vec<String>,
    /// `usb:vVVVVpPPPPdDDDD` or `bluetooth:v…`: only the `usb:` form names a USB vendor.
    pub modalias: Option<String>,
    pub paired: bool,
    /// BlueZ reports a signal strength: the running search heard the device.
    pub heard: bool,
}

const SONY: u16 = 0x054C;
const MICROSOFT: u16 = 0x045E;
const NINTENDO: u16 = 0x057E;
const VALVE: u16 = 0x28DE;

/// HID over classic Bluetooth and HID over GATT.
const HID_UUIDS: [&str; 2] = ["00001124-", "00001812-"];

/// The name and family of a controller the board can offer: heard by this search, not paired,
/// named, and a game controller. The name loses control characters and direction marks, then
/// its outer spaces; a name with nothing left is no name.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn offer(p: &DeviceProps) -> Option<(String, Family)> {
    let name: String = p
        .name
        .as_deref()?
        .chars()
        .filter(|c| !c.is_control() && !is_direction_mark(*c))
        .collect();
    let name = Some(name.trim()).filter(|n| !n.is_empty())?;
    (p.heard && !p.paired && is_controller(p)).then(|| (name.to_owned(), family(p, name)))
}

/// A direction mark, embedding or isolate: in a name it could reorder the text around it.
fn is_direction_mark(c: char) -> bool {
    matches!(
        c,
        '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

/// Whether the device is a game controller. Forget and turn off act on nothing else, because a
/// controller can report any address as its serial.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn is_controller(p: &DeviceProps) -> bool {
    // Valve and Nintendo sell no other Bluetooth device.
    if matches!(usb_vendor(p), Some(VALVE | NINTENDO)) {
        return true;
    }
    // Peripheral major class (0x05); minor 1 is a joystick, 2 a gamepad.
    let class_kind = p
        .class
        .filter(|c| (c >> 8) & 0x1F == 0x05)
        .map(|c| (c >> 2) & 0x0F);
    if matches!(class_kind, Some(1 | 2))
        || matches!(p.appearance, Some(0x03C3 | 0x03C4))
        || p.icon.as_deref() == Some("input-gaming")
    {
        return true;
    }
    // A class or appearance that names something else settles it.
    if p.class.is_some() || p.appearance.is_some_and(|a| a != 0x03C0) {
        return false;
    }
    // A HID device that says nothing else about itself, named like a controller.
    let hid = p
        .uuids
        .iter()
        .any(|u| HID_UUIDS.iter().any(|h| u.starts_with(h)));
    let name = p.name.as_deref().unwrap_or("").to_ascii_lowercase();
    hid && ["controller", "gamepad", "joy-con", "8bitdo"]
        .iter()
        .any(|w| name.contains(w))
}

fn family(p: &DeviceProps, name: &str) -> Family {
    match usb_vendor(p) {
        Some(SONY) => return Family::PlayStation,
        Some(MICROSOFT) => return Family::Xbox,
        Some(NINTENDO) => return Family::Nintendo,
        _ => {}
    }
    let name = name.to_ascii_lowercase();
    if name.contains("dualsense") || name.contains("dualshock") || name == "wireless controller" {
        Family::PlayStation
    } else if name.contains("xbox") {
        Family::Xbox
    } else if name.contains("pro controller") || name.contains("joy-con") {
        Family::Nintendo
    } else {
        Family::Other
    }
}

fn usb_vendor(p: &DeviceProps) -> Option<u16> {
    let hex = p.modalias.as_deref()?.strip_prefix("usb:v")?.get(..4)?;
    u16::from_str_radix(hex, 16).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const HID: &str = "00001124-0000-1000-8000-00805f9b34fb";
    const HOGP: &str = "00001812-0000-1000-8000-00805f9b34fb";
    const A2DP: &str = "0000110b-0000-1000-8000-00805f9b34fb";

    fn heard(name: &str) -> DeviceProps {
        DeviceProps {
            name: Some(name.into()),
            heard: true,
            ..Default::default()
        }
    }

    fn classic(name: &str, class: u32, modalias: &str) -> DeviceProps {
        DeviceProps {
            class: Some(class),
            uuids: vec![HID.into()],
            modalias: Some(modalias.into()),
            ..heard(name)
        }
    }

    fn le(name: &str, appearance: u16, modalias: Option<&str>) -> DeviceProps {
        DeviceProps {
            appearance: Some(appearance),
            uuids: vec![HOGP.into()],
            modalias: modalias.map(Into::into),
            ..heard(name)
        }
    }

    fn controllers() -> Vec<(DeviceProps, Family)> {
        use Family::*;
        vec![
            (
                classic(
                    "DualSense Wireless Controller",
                    0x002508,
                    "usb:v054Cp0CE6d0100",
                ),
                PlayStation,
            ),
            (
                classic("Wireless Controller", 0x002508, "usb:v054Cp09CCd0100"),
                PlayStation,
            ),
            (
                le(
                    "Xbox Wireless Controller",
                    0x03C4,
                    Some("usb:v045Ep0B13d0509"),
                ),
                Xbox,
            ),
            (
                classic("Pro Controller", 0x002508, "usb:v057Ep2009d0001"),
                Nintendo,
            ),
            (
                classic("Joy-Con (L)", 0x002508, "usb:v057Ep2006d0001"),
                Nintendo,
            ),
            (
                classic("8BitDo Pro 2", 0x002508, "usb:v2DC8p6006d0001"),
                Other,
            ),
            // A Steam Controller says it is a generic HID device; Valve's vendor id settles it.
            (
                le("SteamController", 0x03C0, Some("usb:v28DEp1106d0001")),
                Other,
            ),
            // An LE controller that has not told its vendor yet, named like one.
            (le("8BitDo Lite 2", 0x03C0, None), Other),
        ]
    }

    #[test]
    fn every_controller_family_is_offered_with_its_family() {
        for (props, family) in controllers() {
            let name = props.name.clone().unwrap();
            assert_eq!(offer(&props), Some((name.clone(), family)), "{name}");
        }
    }

    #[test]
    fn devices_that_are_no_controller_are_not_offered() {
        let headphones = DeviceProps {
            class: Some(0x240404),
            icon: Some("audio-headset".into()),
            uuids: vec![A2DP.into()],
            modalias: Some("bluetooth:v012Dp0D58d0100".into()),
            ..heard("WH-1000XM5")
        };
        let headset = DeviceProps {
            class: Some(0x240404),
            ..heard("Xbox Wireless Headset")
        };
        let keyboard = DeviceProps {
            class: Some(0x002540),
            icon: Some("input-keyboard".into()),
            ..le("MX Keys", 0x03C1, Some("usb:v046DpB35Bd0001"))
        };
        let mouse = le("MX Master 3 Controller Edition", 0x03C2, None);
        let phone = DeviceProps {
            class: Some(0x5A020C),
            icon: Some("phone".into()),
            ..heard("Pixel 9")
        };
        for p in [headphones, headset, keyboard, mouse, phone] {
            assert_eq!(offer(&p), None, "{:?}", p.name);
        }
    }

    #[test]
    fn a_controller_is_offered_only_when_heard_unpaired_and_named() {
        let (pad, _) = controllers().remove(0);
        assert!(offer(&pad).is_some());
        assert_eq!(
            offer(&DeviceProps {
                paired: true,
                ..pad.clone()
            }),
            None
        );
        assert_eq!(
            offer(&DeviceProps {
                heard: false,
                ..pad.clone()
            }),
            None
        );
        assert_eq!(
            offer(&DeviceProps {
                name: None,
                ..pad.clone()
            }),
            None
        );
        assert_eq!(
            offer(&DeviceProps {
                name: Some("  ".into()),
                ..pad
            }),
            None
        );
    }

    #[test]
    fn an_offered_name_carries_no_control_or_direction_mark() {
        let (pad, _) = controllers().remove(0);
        let named = |name: &str| {
            offer(&DeviceProps {
                name: Some(name.into()),
                ..pad.clone()
            })
            .map(|(name, _)| name)
        };
        assert_eq!(
            named("Pad\u{202E}txet lufmrah\nSecond line").as_deref(),
            Some("Padtxet lufmrahSecond line")
        );
        let plain = "Manette Élan 手柄 🎮 Pro";
        assert_eq!(named(plain).as_deref(), Some(plain));
        assert_eq!(named("\u{200E}\u{2069}\n\t\u{202A}\u{7}"), None);
    }
}
