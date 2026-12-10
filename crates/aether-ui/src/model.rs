//! Pure UI state and rules. No I/O, no drawing.

use std::path::PathBuf;

use aether_core::entry::{EntryKind, NodeId};
use aether_core::settings::UserMode;
use aether_preview::Preview;

/// Where the folder view is pointing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Location {
    Dir(PathBuf),
    /// A folder inside an archive. `inner` is `""` for the archive root.
    Archive {
        file: PathBuf,
        inner: String,
    },
}

impl Location {
    pub fn parent(&self) -> Option<Location> {
        match self {
            Location::Dir(p) => p.parent().map(|p| Location::Dir(p.to_path_buf())),
            Location::Archive { file, inner } if inner.is_empty() => {
                file.parent().map(|p| Location::Dir(p.to_path_buf()))
            }
            Location::Archive { file, inner } => {
                let up = inner.rsplit_once('/').map_or("", |(p, _)| p);
                Some(Location::Archive {
                    file: file.clone(),
                    inner: up.to_owned(),
                })
            }
        }
    }

    /// Human-readable path for the header.
    pub fn display(&self) -> String {
        match self {
            Location::Dir(p) => p.display().to_string(),
            Location::Archive { file, inner } => format!("{} : /{}", file.display(), inner),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub name: String,
    pub kind: EntryKind,
    pub size: u64,
    /// Filesystem path, or the path inside the archive.
    pub path: PathBuf,
    pub node: Option<NodeId>,
    pub hash: Option<String>,
    /// A file that can be opened as a virtual folder.
    pub openable_archive: bool,
}

impl Row {
    pub fn is_dir(&self) -> bool {
        self.kind == EntryKind::Dir
    }
}

/// Parts of the interface that progressive disclosure shows or hides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feature {
    Search,
    Preview,
    Timeline,
    Replay,
    Tags,
    NodeDetails,
    EventLog,
}

impl Feature {
    pub fn min_mode(self) -> UserMode {
        match self {
            Feature::Search | Feature::Preview => UserMode::Beginner,
            Feature::Timeline | Feature::Replay | Feature::Tags => UserMode::Intermediate,
            Feature::NodeDetails | Feature::EventLog => UserMode::Advanced,
        }
    }
}

pub fn visible(mode: UserMode, f: Feature) -> bool {
    mode.shows(f.min_mode())
}

/// The history scrubber. `at == None` means "now".
#[derive(Debug, Clone, PartialEq)]
pub struct Timeline {
    pub min_ms: u64,
    pub max_ms: u64,
    pub at: Option<u64>,
    replay_started: Option<f64>,
}

/// Seconds a full replay takes when motion is on.
pub const REPLAY_SECONDS: f64 = 4.0;

impl Timeline {
    pub fn new(min_ms: u64, max_ms: u64) -> Self {
        Self {
            min_ms,
            max_ms: max_ms.max(min_ms),
            at: None,
            replay_started: None,
        }
    }

    pub fn span(&self) -> u64 {
        self.max_ms - self.min_ms
    }

    /// 0.0 at the oldest recorded moment, 1.0 at now.
    pub fn fraction(&self) -> f64 {
        match (self.at, self.span()) {
            (None, _) | (_, 0) => 1.0,
            (Some(t), span) => (t.saturating_sub(self.min_ms)) as f64 / span as f64,
        }
    }

    pub fn set_fraction(&mut self, f: f64) {
        self.replay_started = None;
        let f = f.clamp(0.0, 1.0);
        self.at = if f >= 0.999 {
            None
        } else {
            Some(self.min_ms + (f * self.span() as f64) as u64)
        };
    }

    pub fn is_replaying(&self) -> bool {
        self.replay_started.is_some()
    }

    /// Begin an animated replay from the oldest moment. With motion off there is no
    /// animation: the view simply jumps to the start and the user scrubs by hand.
    pub fn start_replay(&mut self, motion: bool, now_s: f64) {
        self.at = Some(self.min_ms);
        self.replay_started = motion.then_some(now_s);
    }

    pub fn stop_replay(&mut self) {
        self.replay_started = None;
    }

    /// Advance the replay. Returns true if the view needs to reload.
    pub fn tick(&mut self, now_s: f64) -> bool {
        let Some(start) = self.replay_started else { return false };
        let f = ((now_s - start) / REPLAY_SECONDS).clamp(0.0, 1.0);
        self.at = Some(self.min_ms + (f * self.span() as f64) as u64);
        if f >= 1.0 {
            self.at = None;
            self.replay_started = None;
        }
        true
    }

    /// "Now", or how long before `now_ms` the view is.
    pub fn label(&self, now_ms: u64) -> String {
        match self.at {
            None => "Now".to_owned(),
            Some(t) => format!("{} ago", duration_label(now_ms.saturating_sub(t) / 1000)),
        }
    }
}

pub fn duration_label(secs: u64) -> String {
    match secs {
        0..=59 => format!("{secs} s"),
        60..=3599 => format!("{} min", secs / 60),
        3600..=86_399 => format!("{} h {} min", secs / 3600, secs % 3600 / 60),
        _ => format!("{} d {} h", secs / 86_400, secs % 86_400 / 3600),
    }
}

pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{bytes} B")
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

/// Text for the preview pane.
pub fn describe_preview(sandbox: &str, p: &Preview) -> String {
    let head = format!("Sandbox: {sandbox}\n");
    match p {
        Preview::Text {
            size,
            lines,
            truncated,
            text,
        } => {
            let cut = if *truncated { " (shortened)" } else { "" };
            format!("{head}Text, {}, {lines} lines{cut}\n\n{text}", human_size(*size))
        }
        Preview::Image {
            size,
            format,
            width,
            height,
        } => {
            format!("{head}Image ({format}), {width} x {height}, {}", human_size(*size))
        }
        Preview::Archive {
            size,
            format,
            entries,
            truncated,
            listing,
        } => {
            let mut s = format!("{head}Archive ({format}), {entries} entries, {}\n\n", human_size(*size));
            for i in listing {
                s.push_str(&format!("{}{}\n", i.name, if i.is_dir { "/" } else { "" }));
            }
            if *truncated {
                s.push_str("...\n");
            }
            s
        }
        Preview::Binary { size, magic, head_hex } => format!(
            "{head}Binary, {}\n{}\n\n{head_hex}",
            human_size(*size),
            magic.as_deref().unwrap_or("unknown type")
        ),
    }
}

/// Which archive name patterns can be opened as folders.
pub fn is_archive_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    [".zip", ".tar", ".tar.gz", ".tgz"].iter().any(|ext| n.ends_with(ext))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn disclosure_grows_with_mode() {
        use Feature::*;
        let shown = |m| [Search, Preview, Timeline, Replay, Tags, NodeDetails, EventLog].map(|f| visible(m, f));
        assert_eq!(
            shown(UserMode::Beginner),
            [true, true, false, false, false, false, false]
        );
        assert_eq!(
            shown(UserMode::Intermediate),
            [true, true, true, true, true, false, false]
        );
        assert_eq!(shown(UserMode::Advanced), [true; 7]);
    }

    #[test]
    fn locations_navigate_up_through_archives() {
        let a = Location::Archive {
            file: "/x/a.zip".into(),
            inner: "d/e".into(),
        };
        let up = a.parent().unwrap();
        assert_eq!(
            up,
            Location::Archive {
                file: "/x/a.zip".into(),
                inner: "d".into()
            }
        );
        let root = up.parent().unwrap();
        assert_eq!(
            root,
            Location::Archive {
                file: "/x/a.zip".into(),
                inner: String::new()
            }
        );
        assert_eq!(root.parent().unwrap(), Location::Dir(Path::new("/x").into()));
        assert_eq!(Location::Dir("/".into()).parent(), None);
    }

    #[test]
    fn timeline_maps_fraction_and_now() {
        let mut t = Timeline::new(1_000, 11_000);
        assert_eq!((t.fraction(), t.at), (1.0, None));
        t.set_fraction(0.5);
        assert_eq!(t.at, Some(6_000));
        assert!((t.fraction() - 0.5).abs() < 1e-9);
        t.set_fraction(1.0);
        assert_eq!(t.at, None, "the far end means now, not a frozen instant");
        assert_eq!(t.label(11_000), "Now");
        t.set_fraction(0.0);
        assert_eq!(t.label(61_000), "1 min ago");
    }

    #[test]
    fn replay_animates_only_with_motion() {
        let mut t = Timeline::new(0, 8_000);
        t.start_replay(true, 10.0);
        assert!(t.is_replaying() && t.at == Some(0));
        assert!(t.tick(12.0));
        assert_eq!(t.at, Some(4_000), "halfway through a 4 s replay");
        assert!(t.tick(15.0));
        assert!(!t.is_replaying() && t.at.is_none(), "ends at now");

        let mut calm = Timeline::new(0, 8_000);
        calm.start_replay(false, 10.0);
        assert!(
            !calm.is_replaying() && calm.at == Some(0),
            "reduced motion: jump, no animation"
        );
        assert!(!calm.tick(11.0));
    }

    #[test]
    fn scrubbing_cancels_a_replay() {
        let mut t = Timeline::new(0, 100);
        t.start_replay(true, 0.0);
        t.set_fraction(0.3);
        assert!(!t.is_replaying());
    }

    #[test]
    fn empty_history_does_not_divide_by_zero() {
        let mut t = Timeline::new(5, 5);
        t.set_fraction(0.2);
        assert!(t.fraction().is_finite());
    }

    #[test]
    fn formatting() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(1536), "1.5 KiB");
        assert_eq!(human_size(5 * 1024 * 1024), "5.0 MiB");
        assert_eq!(duration_label(59), "59 s");
        assert_eq!(duration_label(3720), "1 h 2 min");
        assert!(is_archive_name("Backup.TAR.GZ") && !is_archive_name("notes.txt"));
    }
}
