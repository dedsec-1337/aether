//! Virtual archive browsing: index an archive once, expose it as a read-only folder tree.
//! Nothing is extracted; file bytes are streamed on demand, bounded by a caller limit.

mod backend;
mod path;

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::entry::EntryKind;
use crate::error::{Error, Result};

pub use path::normalize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ArchiveFormat {
    Zip,
    Tar,
    TarGz,
    SevenZ,
    Rar,
}

impl ArchiveFormat {
    /// Sniff magic bytes; extension is not trusted.
    pub fn detect(path: &Path) -> Result<Self> {
        let mut head = [0u8; 512];
        let n = File::open(path)
            .and_then(|mut f| f.read(&mut head))
            .map_err(|e| Error::io(path, e))?;
        let head = &head[..n];
        if head.starts_with(b"PK\x03\x04") || head.starts_with(b"PK\x05\x06") {
            Ok(Self::Zip)
        } else if head.starts_with(&[0x1f, 0x8b]) {
            Ok(Self::TarGz)
        } else if head.starts_with(b"7z\xBC\xAF\x27\x1C") {
            Ok(Self::SevenZ)
        } else if head.starts_with(b"Rar!\x1A\x07") {
            Ok(Self::Rar)
        } else if head.len() >= 262 && &head[257..262] == b"ustar" {
            Ok(Self::Tar)
        } else {
            Err(Error::UnsupportedFormat(path.display().to_string()))
        }
    }

    /// Formats this build can browse.
    pub fn is_supported(self) -> bool {
        matches!(self, Self::Zip | Self::Tar | Self::TarGz)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveEntry {
    /// Normalised, `/`-separated, no leading or trailing slash.
    pub path: String,
    pub kind: EntryKind,
    pub size: u64,
    pub modified_ms: Option<u64>,
    /// Position in the archive's own ordering; `None` for synthesised parent dirs.
    pub(crate) locator: Option<usize>,
}

impl ArchiveEntry {
    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ArchiveLimits {
    pub max_entries: usize,
}

impl Default for ArchiveLimits {
    fn default() -> Self {
        Self { max_entries: 1_000_000 }
    }
}

#[derive(Debug)]
pub struct VirtualArchive {
    source: PathBuf,
    format: ArchiveFormat,
    entries: Vec<ArchiveEntry>,
    by_path: HashMap<String, usize>,
    /// parent path ("" is root) -> indices into `entries`
    children: BTreeMap<String, Vec<usize>>,
    skipped_unsafe: usize,
}

impl VirtualArchive {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_with(path, ArchiveLimits::default())
    }

    pub fn open_with(path: impl AsRef<Path>, limits: ArchiveLimits) -> Result<Self> {
        let source = path.as_ref().to_path_buf();
        let format = ArchiveFormat::detect(&source)?;
        let scan = match format {
            ArchiveFormat::Zip => backend::scan_zip(&source, limits)?,
            ArchiveFormat::Tar | ArchiveFormat::TarGz => backend::scan_tar(&source, format, limits)?,
            other => return Err(Error::UnsupportedFormat(format!("{other:?}"))),
        };
        Ok(Self::build(source, format, scan))
    }

    /// Index off the async runtime's worker threads.
    pub async fn open_async(path: PathBuf) -> Result<Arc<Self>> {
        tokio::task::spawn_blocking(move || Self::open(path).map(Arc::new))
            .await
            .map_err(|e| Error::Join(e.to_string()))?
    }

    fn build(source: PathBuf, format: ArchiveFormat, scan: backend::Scan) -> Self {
        let mut map: BTreeMap<String, ArchiveEntry> = BTreeMap::new();
        for e in scan.entries {
            map.insert(e.path.clone(), e);
        }
        // Archives often omit directory records; synthesise missing ancestors.
        let paths: Vec<String> = map.keys().cloned().collect();
        for p in paths {
            let mut cur = p.as_str();
            while let Some((parent, _)) = cur.rsplit_once('/') {
                map.entry(parent.to_owned()).or_insert_with(|| ArchiveEntry {
                    path: parent.to_owned(),
                    kind: EntryKind::Dir,
                    size: 0,
                    modified_ms: None,
                    locator: None,
                });
                cur = parent;
            }
        }
        let entries: Vec<ArchiveEntry> = map.into_values().collect();
        let mut by_path = HashMap::with_capacity(entries.len());
        let mut children: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (i, e) in entries.iter().enumerate() {
            by_path.insert(e.path.clone(), i);
            let parent = e.path.rsplit_once('/').map_or("", |(p, _)| p);
            children.entry(parent.to_owned()).or_default().push(i);
        }
        Self {
            source,
            format,
            entries,
            by_path,
            children,
            skipped_unsafe: scan.skipped_unsafe,
        }
    }

    pub fn source(&self) -> &Path {
        &self.source
    }

    pub fn format(&self) -> ArchiveFormat {
        self.format
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Entries dropped because their paths tried to escape the archive root.
    pub fn skipped_unsafe(&self) -> usize {
        self.skipped_unsafe
    }

    /// Children of `dir` ("" or "/" for root): directories first, then by name.
    pub fn list_dir(&self, dir: &str) -> Result<Vec<&ArchiveEntry>> {
        let key = normalize(dir).ok_or_else(|| Error::NotFound(dir.to_owned()))?;
        if !key.is_empty() {
            match self.by_path.get(&key).map(|&i| &self.entries[i]) {
                None => return Err(Error::NotFound(key)),
                Some(e) if e.kind != EntryKind::Dir => return Err(Error::NotADirectory(key)),
                Some(_) => {}
            }
        }
        let mut out: Vec<&ArchiveEntry> = self
            .children
            .get(&key)
            .map(|idx| idx.iter().map(|&i| &self.entries[i]).collect())
            .unwrap_or_default();
        out.sort_by(|a, b| {
            (a.kind != EntryKind::Dir)
                .cmp(&(b.kind != EntryKind::Dir))
                .then_with(|| a.name().cmp(b.name()))
        });
        Ok(out)
    }

    pub fn stat(&self, path: &str) -> Option<&ArchiveEntry> {
        let key = normalize(path)?;
        self.by_path.get(&key).map(|&i| &self.entries[i])
    }

    /// Read one file's bytes, refusing anything over `limit` (decompression-bomb guard).
    pub fn read_file(&self, path: &str, limit: u64) -> Result<Vec<u8>> {
        let entry = self.stat(path).ok_or_else(|| Error::NotFound(path.to_owned()))?;
        if entry.kind != EntryKind::File {
            return Err(Error::Archive(format!("not a regular file: {}", entry.path)));
        }
        if entry.size > limit {
            return Err(Error::TooLarge {
                size: entry.size,
                limit,
            });
        }
        let locator = entry.locator.ok_or_else(|| Error::NotFound(entry.path.clone()))?;
        match self.format {
            ArchiveFormat::Zip => backend::read_zip(&self.source, locator, limit),
            ArchiveFormat::Tar | ArchiveFormat::TarGz => backend::read_tar(&self.source, self.format, locator, limit),
            other => Err(Error::UnsupportedFormat(format!("{other:?}"))),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::io::Write;

    fn make_zip(dir: &Path) -> PathBuf {
        let p = dir.join("t.zip");
        let mut w = zip::ZipWriter::new(File::create(&p).unwrap());
        let opts = zip::write::SimpleFileOptions::default();
        w.start_file("readme.txt", opts).unwrap();
        w.write_all(b"hello").unwrap();
        w.start_file("src/deep/main.rs", opts).unwrap(); // no explicit dir records
        w.write_all(b"fn main(){}").unwrap();
        w.add_directory("empty/", opts).unwrap();
        w.start_file("../evil.txt", opts).unwrap();
        w.write_all(b"x").unwrap();
        w.finish().unwrap();
        p
    }

    fn make_tar(dir: &Path, gz: bool) -> PathBuf {
        let p = dir.join(if gz { "t.tar.gz" } else { "t.tar" });
        let file = File::create(&p).unwrap();
        let sink: Box<dyn Write> = if gz {
            Box::new(flate2::write::GzEncoder::new(file, flate2::Compression::fast()))
        } else {
            Box::new(file)
        };
        let mut b = tar::Builder::new(sink);
        for (name, data) in [("a.txt", &b"alpha"[..]), ("dir/b.txt", &b"bravo"[..])] {
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            h.set_mtime(1_700_000_000);
            h.set_cksum();
            b.append_data(&mut h, name, data).unwrap();
        }
        b.into_inner().unwrap().flush().unwrap();
        p
    }

    #[test]
    fn zip_lists_as_folders_without_extracting() {
        let tmp = tempfile::tempdir().unwrap();
        let a = VirtualArchive::open(make_zip(tmp.path())).unwrap();
        assert_eq!(a.format(), ArchiveFormat::Zip);
        let root: Vec<_> = a.list_dir("").unwrap().iter().map(|e| e.name().to_owned()).collect();
        assert_eq!(root, ["empty", "src", "readme.txt"]); // dirs first
        let deep = a.list_dir("/src/deep/").unwrap();
        assert_eq!(deep.len(), 1);
        assert_eq!(a.read_file("src/deep/main.rs", 1024).unwrap(), b"fn main(){}");
        assert_eq!(a.skipped_unsafe(), 1, "zip-slip entry dropped");
        assert!(a.stat("../evil.txt").is_none());
    }

    #[test]
    fn read_limit_enforced() {
        let tmp = tempfile::tempdir().unwrap();
        let a = VirtualArchive::open(make_zip(tmp.path())).unwrap();
        assert!(matches!(a.read_file("readme.txt", 2), Err(Error::TooLarge { .. })));
    }

    #[test]
    fn errors_are_typed() {
        let tmp = tempfile::tempdir().unwrap();
        let a = VirtualArchive::open(make_zip(tmp.path())).unwrap();
        assert!(matches!(a.list_dir("nope"), Err(Error::NotFound(_))));
        assert!(matches!(a.list_dir("readme.txt"), Err(Error::NotADirectory(_))));
        assert!(matches!(a.list_dir("../x"), Err(Error::NotFound(_))));
    }

    #[test]
    fn tar_and_targz() {
        let tmp = tempfile::tempdir().unwrap();
        for gz in [false, true] {
            let a = VirtualArchive::open(make_tar(tmp.path(), gz)).unwrap();
            assert_eq!(a.format(), if gz { ArchiveFormat::TarGz } else { ArchiveFormat::Tar });
            assert_eq!(a.list_dir("").unwrap().len(), 2);
            assert_eq!(a.read_file("dir/b.txt", 64).unwrap(), b"bravo");
            assert_eq!(a.stat("a.txt").unwrap().modified_ms, Some(1_700_000_000_000));
        }
    }

    #[test]
    fn unsupported_and_unknown_formats() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("x.7z");
        std::fs::write(&p, b"7z\xBC\xAF\x27\x1C\x00\x04rest").unwrap();
        assert!(matches!(VirtualArchive::open(&p), Err(Error::UnsupportedFormat(_))));
        std::fs::write(&p, b"plain text").unwrap();
        assert!(matches!(ArchiveFormat::detect(&p), Err(Error::UnsupportedFormat(_))));
    }

    #[test]
    fn entry_cap_applies() {
        let tmp = tempfile::tempdir().unwrap();
        let r = VirtualArchive::open_with(make_zip(tmp.path()), ArchiveLimits { max_entries: 1 });
        assert!(matches!(r, Err(Error::Archive(_))));
    }

    #[tokio::test]
    async fn async_open() {
        let tmp = tempfile::tempdir().unwrap();
        let a = VirtualArchive::open_async(make_zip(tmp.path())).await.unwrap();
        assert!(a.len() >= 4);
    }
}
