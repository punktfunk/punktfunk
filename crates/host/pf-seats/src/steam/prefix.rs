//! What a made seat gets of the per-user registry in one of the owner's Proton prefixes.

/// The first line of a Wine registry file.
const MAGIC: &[u8] = b"WINE REGISTRY Version 2";

/// The header of a 64-bit prefix's `user.reg`, for an owner's file that has none.
const HEADER: &[u8] =
    b"WINE REGISTRY Version 2\n;; All keys relative to \\\\User\\\\S-1-5-21-0-0-0-1000\n\n#arch=win64\n";

/// The key Wine keeps its own settings under, as a `user.reg` spells it.
const WINE_KEY: &[u8] = b"[Software\\\\Wine";

/// A seat's first `user.reg` in a prefix of the owner's, from `owner`, the owner's `user.reg`:
/// its header and its keys under `Software\Wine`. Wine keeps its own settings there, such as the
/// DLL overrides Protontricks sets, so what the owner installed into the prefix works on the seat.
/// Every other key is a program's settings or sign-in and stays the owner's. Wine adds its
/// defaults at the seat's first start.
pub fn seat_user_reg(owner: &[u8]) -> Vec<u8> {
    let mut lines = owner.split(|&b| b == b'\n').peekable();
    if lines.peek().map(|line| line.trim_ascii_end()) != Some(MAGIC) {
        return HEADER.to_vec();
    }
    let mut out = Vec::new();
    let mut keep = true;
    for line in lines {
        if line.starts_with(b"[") {
            let rest = line.get(WINE_KEY.len()..).unwrap_or_default();
            let wine = line.len() >= WINE_KEY.len()
                && line[..WINE_KEY.len()].eq_ignore_ascii_case(WINE_KEY)
                && (rest.starts_with(b"]") || rest.starts_with(b"\\\\"));
            keep = wine;
        }
        if keep {
            out.extend_from_slice(line);
            out.push(b'\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The seat gets the header and Wine's own keys, a value over several lines included, and no
    /// other program's key. A file that is no registry gives the plain header.
    #[test]
    fn a_seat_s_registry_keeps_wine_s_settings_only() {
        let owner = concat!(
            "WINE REGISTRY Version 2\n",
            ";; All keys relative to \\\\User\\\\S-1-5-21-1-2-3-1000\n",
            "\n",
            "#arch=win64\n",
            "\n",
            "[Software\\\\Launcher] 1766000000\n",
            "\"token\"=\"secret\"\n",
            "\n",
            "[Software\\\\Wine\\\\DllOverrides] 1766000000\n",
            "#time=1dc0000000000000\n",
            "\"quartz\"=\"native,builtin\"\n",
            "\"blob\"=hex:01,02,\\\n",
            "  03\n",
            "\n",
            "[Software\\\\WineLauncher] 1766000000\n",
            "\"token\"=\"secret\"\n",
            "\n",
            "[software\\\\wine] 1766000000\n",
            "\"Version\"=\"win10\"\n",
        );
        let seat = String::from_utf8(seat_user_reg(owner.as_bytes())).unwrap();
        let expected = concat!(
            ";; All keys relative to \\\\User\\\\S-1-5-21-1-2-3-1000\n",
            "\n",
            "#arch=win64\n",
            "\n",
            "[Software\\\\Wine\\\\DllOverrides] 1766000000\n",
            "#time=1dc0000000000000\n",
            "\"quartz\"=\"native,builtin\"\n",
            "\"blob\"=hex:01,02,\\\n",
            "  03\n",
            "\n",
            "[software\\\\wine] 1766000000\n",
            "\"Version\"=\"win10\"\n",
            "\n",
        );
        assert_eq!(seat, format!("WINE REGISTRY Version 2\n{expected}"));
        assert!(!seat.contains("secret"));
        for none in ["", "root:x:0:0\n", "[Software\\\\Wine]\n"] {
            assert_eq!(seat_user_reg(none.as_bytes()), HEADER);
        }
    }
}
