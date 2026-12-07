use serde::{Deserialize, Serialize};

pub const MAX_TEXT_CHARS: usize = 8192;
pub const MAX_STR_CHARS: usize = 1024;
pub const MAX_LISTING: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveItem {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Preview {
    Text {
        size: u64,
        lines: u64,
        truncated: bool,
        text: String,
    },
    Image {
        size: u64,
        format: String,
        width: u64,
        height: u64,
    },
    Archive {
        size: u64,
        format: String,
        entries: u64,
        truncated: bool,
        listing: Vec<ArchiveItem>,
    },
    Binary {
        size: u64,
        magic: Option<String>,
        head_hex: String,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum PreviewError {
    #[error("not a regular file: {0}")]
    NotAFile(String),
    #[error("io: {0}")]
    Io(String),
    #[error("sandbox: {0}")]
    Sandbox(#[from] aether_platform::Error),
    #[error("preview helper timed out")]
    TimedOut,
    #[error("preview helper produced too much output")]
    TooMuchOutput,
    #[error("preview helper failed: {0}")]
    HelperFailed(String),
    #[error("preview helper sent a malformed reply: {0}")]
    Malformed(String),
}

/// Replace characters that could attack a terminal or spoof a name: control characters other
/// than newline and tab, and the bidirectional override and isolate controls.
pub fn sanitize(s: &str) -> String {
    s.chars()
        .map(|c| {
            let bidi = matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}');
            if (c.is_control() && c != '\n' && c != '\t') || bidi {
                '\u{FFFD}'
            } else {
                c
            }
        })
        .collect()
}

fn clip(s: &str, max: usize) -> String {
    sanitize(&s.chars().take(max).collect::<String>())
}

impl Preview {
    /// Defence in depth for data that came from another process: sanitise every string and
    /// bound every collection, regardless of what the helper claims to have done.
    pub fn sanitized(self) -> Self {
        match self {
            Preview::Text {
                size,
                lines,
                truncated,
                text,
            } => Preview::Text {
                size,
                lines,
                truncated,
                text: clip(&text, MAX_TEXT_CHARS),
            },
            Preview::Image {
                size,
                format,
                width,
                height,
            } => Preview::Image {
                size,
                format: clip(&format, MAX_STR_CHARS),
                width,
                height,
            },
            Preview::Archive {
                size,
                format,
                entries,
                truncated,
                listing,
            } => Preview::Archive {
                size,
                format: clip(&format, MAX_STR_CHARS),
                entries,
                truncated: truncated || listing.len() > MAX_LISTING,
                listing: listing
                    .into_iter()
                    .take(MAX_LISTING)
                    .map(|i| ArchiveItem {
                        name: clip(&i.name, MAX_STR_CHARS),
                        ..i
                    })
                    .collect(),
            },
            Preview::Binary { size, magic, head_hex } => Preview::Binary {
                size,
                magic: magic.map(|m| clip(&m, MAX_STR_CHARS)),
                head_hex: head_hex.chars().filter(char::is_ascii_hexdigit).take(256).collect(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_strips_terminal_and_bidi_tricks() {
        let s = sanitize("a\u{1b}[31mred\u{7}\u{202E}gnp.exe\nok\t");
        assert!(!s.contains('\u{1b}') && !s.contains('\u{7}') && !s.contains('\u{202E}'));
        assert!(s.contains('\n') && s.contains('\t'));
    }

    #[test]
    fn sanitized_bounds_everything() {
        let evil = Preview::Archive {
            size: 1,
            format: "x".repeat(10_000),
            entries: 5,
            truncated: false,
            listing: (0..500)
                .map(|i| ArchiveItem {
                    name: format!("\u{1b}{i}"),
                    is_dir: false,
                    size: 0,
                })
                .collect(),
        }
        .sanitized();
        let Preview::Archive {
            format,
            listing,
            truncated,
            ..
        } = evil
        else {
            return;
        };
        assert_eq!(format.chars().count(), MAX_STR_CHARS);
        assert_eq!(listing.len(), MAX_LISTING);
        assert!(truncated);
        assert!(listing.iter().all(|i| !i.name.contains('\u{1b}')));
    }

    #[test]
    fn unknown_fields_in_a_reply_are_rejected() {
        let bad = r#"{"kind":"text","size":1,"lines":1,"truncated":false,"text":"x","extra":1}"#;
        assert!(serde_json::from_str::<Preview>(bad).is_err());
    }
}
