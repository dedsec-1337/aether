//! Accessibility signals from the operating system.

/// Whether the user has asked the system to reduce motion. Best effort: GNOME's animation
/// switch on Linux, plus an `AETHER_REDUCE_MOTION=1` override on every platform. macOS and
/// Windows report `false` until their backends are written.
pub fn prefers_reduced_motion() -> bool {
    if let Some(v) = std::env::var_os("AETHER_REDUCE_MOTION") {
        return v == "1" || v == "true";
    }
    #[cfg(target_os = "linux")]
    {
        let out = std::process::Command::new("gsettings")
            .args(["get", "org.gnome.desktop.interface", "enable-animations"])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output();
        if let Ok(o) = out {
            return parse_gsettings_bool(&String::from_utf8_lossy(&o.stdout)) == Some(false);
        }
    }
    false
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_gsettings_bool(s: &str) -> Option<bool> {
    match s.trim() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gsettings_output() {
        assert_eq!(parse_gsettings_bool("false\n"), Some(false));
        assert_eq!(parse_gsettings_bool(" true "), Some(true));
        assert_eq!(parse_gsettings_bool(""), None);
    }
}
