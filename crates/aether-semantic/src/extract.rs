use std::fs::File;
use std::io::Read;
use std::path::Path;

use aether_core::semantic::{SemanticTag, TagSource};

use crate::embed::{is_stop, tokenize};

const MAX_READ: u64 = 256 * 1024;
const NUL_SAMPLE: usize = 8 * 1024;

/// Searchable text for a file: its name as words, plus its content if it is text. Binary
/// files are findable by name only. This only reads bytes and splits words; richer formats
/// (PDF, Office) must go through the sandboxed preview helper, never in-process.
pub(crate) fn text_for(path: &Path, name: &str) -> std::io::Result<String> {
    let mut bytes = Vec::new();
    File::open(path)?.take(MAX_READ).read_to_end(&mut bytes)?;
    let content = if bytes[..bytes.len().min(NUL_SAMPLE)].contains(&0) {
        String::new()
    } else {
        String::from_utf8_lossy(&bytes).into_owned()
    };
    let words = name.replace(['_', '-', '.'], " ");
    Ok(format!("{words}\n{content}"))
}

/// Broad kind of a file from its extension.
pub fn category(name: &str) -> Option<&'static str> {
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ext.as_str() {
        "rs" | "py" | "js" | "ts" | "c" | "cc" | "cpp" | "h" | "hpp" | "go" | "java" | "kt" | "sh" | "lua" | "rb" => {
            "code"
        }
        "md" | "txt" | "pdf" | "doc" | "docx" | "odt" | "rtf" | "tex" => "document",
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "tiff" | "avif" => "image",
        "mp3" | "flac" | "ogg" | "wav" | "m4a" | "opus" => "audio",
        "mp4" | "mkv" | "webm" | "mov" | "avi" => "video",
        "zip" | "tar" | "gz" | "tgz" | "7z" | "rar" | "xz" | "zst" => "archive",
        "csv" | "json" | "toml" | "yaml" | "yml" | "xml" | "db" | "sqlite" => "data",
        _ => return None,
    })
}

fn auto(label: &str, confidence: f32) -> SemanticTag {
    SemanticTag {
        label: label.to_owned(),
        source: TagSource::LocalModel,
        confidence,
        embedding: None,
    }
}

/// Tags derived locally: the file's category, plus up to three recurring content words.
pub fn auto_tags(name: &str, text: &str) -> Vec<SemanticTag> {
    let mut tags: Vec<SemanticTag> = category(name).map(|c| auto(c, 0.9)).into_iter().collect();
    let mut counts: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    for w in tokenize(text)
        .into_iter()
        .filter(|w| w.chars().count() >= 4 && !is_stop(w))
    {
        *counts.entry(w).or_default() += 1;
    }
    let mut top: Vec<(String, u32)> = counts.into_iter().filter(|(_, n)| *n >= 3).collect();
    top.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let max = top.first().map_or(1, |t| t.1) as f32;
    tags.extend(
        top.into_iter()
            .take(3)
            .map(|(w, n)| auto(&w, (0.3 + 0.5 * n as f32 / max).min(0.8))),
    );
    tags
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn categories() {
        assert_eq!(category("main.RS"), Some("code"));
        assert_eq!(category("photo.jpeg"), Some("image"));
        assert_eq!(category("Makefile"), None);
    }

    #[test]
    fn tags_include_category_and_recurring_words() {
        let text = "cargo cargo cargo workspace workspace workspace crate crate once";
        let tags = auto_tags("notes.md", text);
        let labels: Vec<_> = tags.iter().map(|t| t.label.as_str()).collect();
        assert_eq!(labels, ["document", "cargo", "workspace"]);
        assert!(tags
            .iter()
            .all(|t| t.source == TagSource::LocalModel && t.confidence <= 0.9));
    }

    #[test]
    fn binary_content_is_dropped_but_name_kept() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("holiday_photo.bin");
        std::fs::write(&p, b"\0\0\x01secretcontent").unwrap();
        let t = text_for(&p, "holiday_photo.bin").unwrap();
        assert!(t.contains("holiday photo") && !t.contains("secretcontent"));
    }
}
