//! Runs inside the sandboxed helper. Reads only what it needs: a bounded head for detection,
//! a bounded scan for the line count, and the archive directory for archives.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use aether_core::archive::{ArchiveFormat, ArchiveLimits, VirtualArchive};
use aether_core::entry::EntryKind;
use serde::{Deserialize, Serialize};

use crate::model::{sanitize, ArchiveItem, Preview, PreviewError, MAX_LISTING};

const HEAD: usize = 64 * 1024;
const TEXT_DETECT: usize = 8 * 1024;
const TEXT_PREVIEW: usize = 4 * 1024;
const LINE_SCAN_CAP: u64 = 4 * 1024 * 1024;
const ARCHIVE_ENTRY_CAP: usize = 200_000;

const MAGIC: [(&[u8], &str); 7] = [
    (b"%PDF", "PDF document"),
    (b"\x7fELF", "ELF executable"),
    (b"MZ", "DOS/Windows executable"),
    (b"\x1f\x8b", "gzip data"),
    (b"7z\xBC\xAF\x27\x1C", "7z archive (not browsable yet)"),
    (b"Rar!\x1A\x07", "RAR archive (not browsable yet)"),
    (b"SQLite format 3\0", "SQLite database"),
];

/// Wire format between helper and host.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Reply {
    Ok(Preview),
    Err(String),
}

/// Generate a preview in this process. Call this only inside the sandboxed helper.
pub fn generate(path: &Path) -> Result<Preview, PreviewError> {
    let name = sanitize(&path.display().to_string());
    let io = |e: std::io::Error| PreviewError::Io(format!("{name}: {e}"));
    let meta = std::fs::metadata(path).map_err(io)?;
    if !meta.is_file() {
        return Err(PreviewError::NotAFile(sanitize(&path.display().to_string())));
    }
    let size = meta.len();
    let mut head = Vec::new();
    File::open(path)
        .map_err(io)?
        .take(HEAD as u64)
        .read_to_end(&mut head)
        .map_err(io)?;

    if let Some(p) = archive_preview(path, size) {
        return Ok(p);
    }
    if let (Ok(dim), Ok(kind)) = (imagesize::blob_size(&head), imagesize::image_type(&head)) {
        return Ok(Preview::Image {
            size,
            format: format!("{kind:?}"),
            width: dim.width as u64,
            height: dim.height as u64,
        });
    }
    if looks_like_text(&head[..head.len().min(TEXT_DETECT)], size <= TEXT_DETECT as u64) {
        return text_preview(path, &head, size);
    }
    Ok(Preview::Binary {
        size,
        magic: magic_of(&head),
        head_hex: hex(&head[..head.len().min(64)]),
    })
}

/// Entry point for the helper process: one JSON object on stdout, success or error.
pub fn helper_json(path: &Path) -> (String, bool) {
    let (reply, ok) = match generate(path) {
        Ok(p) => (Reply::Ok(p), true),
        Err(e) => (Reply::Err(e.to_string()), false),
    };
    let json = serde_json::to_string(&reply).unwrap_or_else(|_| r#"{"err":"serialisation failed"}"#.into());
    (json, ok)
}

fn archive_preview(path: &Path, size: u64) -> Option<Preview> {
    let format = ArchiveFormat::detect(path).ok().filter(|f| f.is_supported())?;
    // A gzip file that is not a tar fails here and falls through to the generic path.
    let arc = VirtualArchive::open_with(
        path,
        ArchiveLimits {
            max_entries: ARCHIVE_ENTRY_CAP,
        },
    )
    .ok()?;
    let top = arc.list_dir("").ok()?;
    let listing = top
        .iter()
        .take(MAX_LISTING)
        .map(|e| ArchiveItem {
            name: sanitize(e.name()),
            is_dir: e.kind == EntryKind::Dir,
            size: e.size,
        })
        .collect();
    Some(Preview::Archive {
        size,
        format: format!("{format:?}"),
        entries: arc.len() as u64,
        truncated: top.len() > MAX_LISTING,
        listing,
    })
}

/// Text means no NUL and valid UTF-8. A multi-byte character cut off by the end of the sample
/// is acceptable unless the sample is the whole file.
fn looks_like_text(sample: &[u8], whole_file: bool) -> bool {
    if sample.contains(&0) {
        return false;
    }
    match std::str::from_utf8(sample) {
        Ok(_) => true,
        Err(e) => !whole_file && e.error_len().is_none(),
    }
}

fn text_preview(path: &Path, head: &[u8], size: u64) -> Result<Preview, PreviewError> {
    let sample = &head[..head.len().min(TEXT_PREVIEW)];
    let valid = match std::str::from_utf8(sample) {
        Ok(s) => s,
        Err(e) => std::str::from_utf8(&sample[..e.valid_up_to()]).unwrap_or(""),
    };
    let lines = count_lines(path)?;
    Ok(Preview::Text {
        size,
        lines,
        truncated: size > valid.len() as u64,
        text: sanitize(valid),
    })
}

/// Newline count over at most `LINE_SCAN_CAP` bytes.
fn count_lines(path: &Path) -> Result<u64, PreviewError> {
    let io = |e: std::io::Error| PreviewError::Io(e.to_string());
    let mut f = File::open(path).map_err(io)?.take(LINE_SCAN_CAP);
    let (mut buf, mut newlines, mut total, mut last) = (vec![0u8; 64 * 1024], 0u64, 0u64, b'\n');
    loop {
        let n = f.read(&mut buf).map_err(io)?;
        if n == 0 {
            break;
        }
        newlines += buf[..n].iter().filter(|b| **b == b'\n').count() as u64;
        total += n as u64;
        last = buf[n - 1];
    }
    Ok(newlines + u64::from(total > 0 && last != b'\n'))
}

fn magic_of(head: &[u8]) -> Option<String> {
    MAGIC
        .iter()
        .find(|(m, _)| head.starts_with(m))
        .map(|(_, name)| (*name).to_owned())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write(dir: &Path, name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }

    #[test]
    fn text_with_line_count_and_sanitising() {
        let d = tempfile::tempdir().unwrap();
        let p = write(d.path(), "t.txt", b"one\ntwo\x1b[31m\nthree");
        let Preview::Text {
            lines,
            truncated,
            text,
            size,
        } = generate(&p).unwrap()
        else {
            unreachable!()
        };
        assert_eq!((lines, truncated, size), (3, false, 18));
        assert!(!text.contains('\u{1b}') && text.starts_with("one\ntwo"));
    }

    #[test]
    fn long_text_is_truncated_but_counted() {
        let d = tempfile::tempdir().unwrap();
        let p = write(d.path(), "big.txt", "line\n".repeat(10_000).as_bytes());
        let Preview::Text {
            lines, truncated, text, ..
        } = generate(&p).unwrap()
        else {
            unreachable!()
        };
        assert_eq!(lines, 10_000);
        assert!(truncated && text.len() <= TEXT_PREVIEW);
    }

    #[test]
    fn png_header_gives_dimensions() {
        let d = tempfile::tempdir().unwrap();
        let mut png = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR".to_vec();
        png.extend_from_slice(&[0, 0, 0, 7, 0, 0, 0, 5, 8, 2, 0, 0, 0]);
        let p = write(d.path(), "i.png", &png);
        let Preview::Image {
            width, height, format, ..
        } = generate(&p).unwrap()
        else {
            unreachable!()
        };
        assert_eq!((width, height), (7, 5));
        assert_eq!(format, "Png");
    }

    #[test]
    fn zip_lists_top_level_only() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.zip");
        let mut w = zip::ZipWriter::new(File::create(&p).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        w.start_file("readme.txt", o).unwrap();
        w.write_all(b"hi").unwrap();
        w.start_file("src/deep/x.rs", o).unwrap();
        w.write_all(b"x").unwrap();
        w.finish().unwrap();
        let Preview::Archive {
            entries,
            listing,
            format,
            ..
        } = generate(&p).unwrap()
        else {
            unreachable!()
        };
        assert_eq!(format, "Zip");
        assert_eq!(entries, 4); // readme.txt, src, src/deep, src/deep/x.rs
        assert_eq!(
            listing.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(),
            ["src", "readme.txt"]
        );
    }

    #[test]
    fn binary_gets_magic_and_hex() {
        let d = tempfile::tempdir().unwrap();
        let p = write(d.path(), "b", b"\x7fELF\x02\x01\x01\x00\x00\x00");
        let Preview::Binary { magic, head_hex, .. } = generate(&p).unwrap() else {
            unreachable!()
        };
        assert_eq!(magic.as_deref(), Some("ELF executable"));
        assert!(head_hex.starts_with("7f454c46"));
    }

    #[test]
    fn hostile_inputs_never_panic() {
        let d = tempfile::tempdir().unwrap();
        let cases: [(&str, Vec<u8>); 8] = [
            ("empty", vec![]),
            ("zip-garbage", [&b"PK\x03\x04"[..], &[0xff; 200]].concat()),
            (
                "zip-eocd-only",
                b"PK\x05\x06\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0".to_vec(),
            ),
            ("gzip-not-tar", b"\x1f\x8b\x08\x00garbage-garbage".to_vec()),
            ("png-truncated", b"\x89PNG\r\n\x1a\n\x00\x00".to_vec()),
            ("utf8-cut", [b"hello ".as_slice(), &[0xe2, 0x82]].concat()),
            ("nul-heavy", vec![0u8; 100_000]),
            ("7z", b"7z\xBC\xAF\x27\x1C\x00\x04junk".to_vec()),
        ];
        for (name, bytes) in cases {
            let p = write(d.path(), name, &bytes);
            assert!(
                generate(&p).is_ok(),
                "{name} should yield a preview, not an error or panic"
            );
        }
        assert!(matches!(generate(d.path()), Err(PreviewError::NotAFile(_))));
    }

    #[test]
    fn helper_reply_round_trips() {
        let d = tempfile::tempdir().unwrap();
        let p = write(d.path(), "t.txt", b"x\n");
        let (json, ok) = helper_json(&p);
        assert!(ok);
        assert!(matches!(
            serde_json::from_str::<Reply>(&json).unwrap(),
            Reply::Ok(Preview::Text { .. })
        ));
        let (json, ok) = helper_json(&d.path().join("missing"));
        assert!(!ok && json.contains("\"err\""));
    }
}
