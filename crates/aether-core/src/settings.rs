use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// Progressive disclosure level. Ordered: Beginner < Intermediate < Advanced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UserMode {
    #[default]
    Beginner,
    Intermediate,
    Advanced,
}

impl UserMode {
    /// True if a feature gated at `required` should be shown in this mode.
    pub fn shows(self, required: UserMode) -> bool {
        self >= required
    }
}

/// Single user-chosen accent, `#rrggbb`. Applied to interactive elements only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Accent(String);

impl Accent {
    pub fn parse(s: &str) -> Result<Self> {
        let hex = s.strip_prefix('#').unwrap_or(s);
        if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            Ok(Self(format!("#{}", hex.to_ascii_lowercase())))
        } else {
            Err(Error::Settings(format!("accent must be #rrggbb, got {s:?}")))
        }
    }

    pub fn as_hex(&self) -> &str {
        &self.0
    }

    pub fn rgb(&self) -> [u8; 3] {
        let v = |i: usize| u8::from_str_radix(&self.0[i..i + 2], 16).unwrap_or(0);
        [v(1), v(3), v(5)]
    }
}

impl Default for Accent {
    fn default() -> Self {
        Self("#7c9cff".into())
    }
}

impl TryFrom<String> for Accent {
    type Error = Error;
    fn try_from(s: String) -> Result<Self> {
        Self::parse(&s)
    }
}

impl From<Accent> for String {
    fn from(a: Accent) -> String {
        a.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MotionSettings {
    /// Master switch; default on.
    pub enabled: bool,
    /// Explicit "Reduce motion" toggle.
    pub reduce_motion: bool,
    /// Also honour the OS prefers-reduced-motion signal.
    pub follow_system: bool,
}

impl Default for MotionSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            reduce_motion: false,
            follow_system: true,
        }
    }
}

impl MotionSettings {
    /// Whether animations should run, given the OS preference.
    pub fn effective(&self, system_prefers_reduced: bool) -> bool {
        self.enabled && !self.reduce_motion && !(self.follow_system && system_prefers_reduced)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UiSettings {
    pub mode: UserMode,
    pub accent: Accent,
    pub motion: MotionSettings,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FileSettings {
    /// Enter/double-click on an archive opens it as a read-only folder.
    pub archive_as_folder: bool,
    pub show_hidden: bool,
    pub archive_read_limit_mib: u64,
    pub temporal_versioning: bool,
}

impl Default for FileSettings {
    fn default() -> Self {
        Self {
            archive_as_folder: true,
            show_hidden: false,
            archive_read_limit_mib: 256,
            temporal_versioning: true,
        }
    }
}

impl FileSettings {
    pub fn archive_read_limit_bytes(&self) -> u64 {
        self.archive_read_limit_mib.saturating_mul(1024 * 1024)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SecuritySettings {
    pub sandbox_previews: bool,
    pub sandbox_archive_handlers: bool,
    pub sandbox_remote_mounts: bool,
}

impl Default for SecuritySettings {
    fn default() -> Self {
        Self {
            sandbox_previews: true,
            sandbox_archive_handlers: true,
            sandbox_remote_mounts: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SemanticSettings {
    pub enabled: bool,
    pub auto_tag: bool,
}

impl Default for SemanticSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            auto_tag: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceSettings {
    pub enabled: bool,
}

impl Default for DeviceSettings {
    fn default() -> Self {
        Self { enabled: true }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub ui: UiSettings,
    pub files: FileSettings,
    pub security: SecuritySettings,
    pub semantic: SemanticSettings,
    pub devices: DeviceSettings,
}

impl Settings {
    pub fn from_toml_str(s: &str) -> Result<Self> {
        toml::from_str(s).map_err(|e| Error::Settings(e.to_string()))
    }

    pub fn to_toml_string(&self) -> Result<String> {
        toml::to_string_pretty(self).map_err(|e| Error::Settings(e.to_string()))
    }

    /// Missing file yields defaults; a malformed file is an error, never silently reset.
    pub fn load(path: &Path) -> Result<Self> {
        match fs::read_to_string(path) {
            Ok(s) => Self::from_toml_str(&s),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(Error::io(path, e)),
        }
    }

    /// Write via temp file + rename so a crash cannot leave a half-written config.
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            fs::create_dir_all(dir).map_err(|e| Error::io(dir, e))?;
        }
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, self.to_toml_string()?).map_err(|e| Error::io(&tmp, e))?;
        fs::rename(&tmp, path).map_err(|e| Error::io(path, e))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_spec() {
        let s = Settings::default();
        assert!(s.ui.motion.enabled && s.files.archive_as_folder && s.security.sandbox_previews);
        assert_eq!(s.ui.mode, UserMode::Beginner);
    }

    #[test]
    fn reduce_motion_rules() {
        let m = MotionSettings::default();
        assert!(m.effective(false));
        assert!(!m.effective(true), "system preference honoured");
        assert!(!MotionSettings {
            reduce_motion: true,
            ..m.clone()
        }
        .effective(false));
        assert!(MotionSettings {
            follow_system: false,
            ..m
        }
        .effective(true));
    }

    #[test]
    fn mode_gating() {
        assert!(UserMode::Advanced.shows(UserMode::Intermediate));
        assert!(!UserMode::Beginner.shows(UserMode::Intermediate));
    }

    #[test]
    fn accent_validation() {
        assert_eq!(Accent::parse("FF8800").unwrap().as_hex(), "#ff8800");
        assert_eq!(Accent::parse("#ff8800").unwrap().rgb(), [255, 136, 0]);
        assert!(Accent::parse("#12345").is_err());
        assert!(Accent::parse("#gggggg").is_err());
    }

    #[test]
    fn partial_toml_fills_defaults_and_roundtrips() {
        let s = Settings::from_toml_str("[ui]\nmode = \"advanced\"\n[ui.motion]\nreduce_motion = true\n").unwrap();
        assert_eq!(s.ui.mode, UserMode::Advanced);
        assert!(s.ui.motion.enabled && s.ui.motion.reduce_motion);
        assert_eq!(Settings::from_toml_str(&s.to_toml_string().unwrap()).unwrap(), s);
    }

    #[test]
    fn bad_accent_in_file_is_rejected() {
        assert!(Settings::from_toml_str("[ui]\naccent = \"red\"\n").is_err());
    }

    #[test]
    fn load_save_cycle() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("cfg/aether.toml");
        assert_eq!(Settings::load(&p).unwrap(), Settings::default());
        let mut s = Settings::default();
        s.files.archive_as_folder = false;
        s.save(&p).unwrap();
        assert_eq!(Settings::load(&p).unwrap(), s);
        fs::write(&p, "[[[").unwrap();
        assert!(Settings::load(&p).is_err());
    }
}
