use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use super::{normalize, ArchiveEntry, ArchiveFormat, ArchiveLimits};
use crate::entry::EntryKind;
use crate::error::{Error, Result};

pub(super) struct Scan {
    pub entries: Vec<ArchiveEntry>,
    pub skipped_unsafe: usize,
}

fn arc_err(e: impl std::fmt::Display) -> Error {
    Error::Archive(e.to_string())
}

fn cap_check(count: usize, limits: ArchiveLimits) -> Result<()> {
    if count > limits.max_entries {
        return Err(Error::Archive(format!("more than {} entries", limits.max_entries)));
    }
    Ok(())
}

pub(super) fn scan_zip(path: &Path, limits: ArchiveLimits) -> Result<Scan> {
    let file = File::open(path).map_err(|e| Error::io(path, e))?;
    let mut zip = zip::ZipArchive::new(BufReader::new(file)).map_err(arc_err)?;
    cap_check(zip.len(), limits)?;
    let mut scan = Scan {
        entries: Vec::with_capacity(zip.len()),
        skipped_unsafe: 0,
    };
    for i in 0..zip.len() {
        // Raw access reads only the central-directory record, never the data.
        let f = zip.by_index_raw(i).map_err(arc_err)?;
        let Some(norm) = normalize(f.name()) else {
            tracing::warn!(name = f.name(), "dropping archive entry that escapes root");
            scan.skipped_unsafe += 1;
            continue;
        };
        if norm.is_empty() {
            continue;
        }
        let kind = if f.is_dir() { EntryKind::Dir } else { EntryKind::File };
        scan.entries.push(ArchiveEntry {
            path: norm,
            kind,
            size: f.size(),
            modified_ms: None,
            locator: Some(i),
        });
    }
    Ok(scan)
}

pub(super) fn read_zip(path: &Path, locator: usize, limit: u64) -> Result<Vec<u8>> {
    let file = File::open(path).map_err(|e| Error::io(path, e))?;
    let mut zip = zip::ZipArchive::new(BufReader::new(file)).map_err(arc_err)?;
    let f = zip.by_index(locator).map_err(arc_err)?;
    read_bounded(f, limit)
}

fn open_tar(path: &Path, format: ArchiveFormat) -> Result<tar::Archive<Box<dyn Read>>> {
    let file = File::open(path).map_err(|e| Error::io(path, e))?;
    let reader: Box<dyn Read> = match format {
        ArchiveFormat::TarGz => Box::new(flate2::read::GzDecoder::new(BufReader::new(file))),
        _ => Box::new(BufReader::new(file)),
    };
    Ok(tar::Archive::new(reader))
}

/// Tar has no index: one sequential header pass, skipping data.
pub(super) fn scan_tar(path: &Path, format: ArchiveFormat, limits: ArchiveLimits) -> Result<Scan> {
    let mut archive = open_tar(path, format)?;
    let mut scan = Scan {
        entries: Vec::new(),
        skipped_unsafe: 0,
    };
    for (i, entry) in archive.entries().map_err(arc_err)?.enumerate() {
        cap_check(i + 1, limits)?;
        let entry = entry.map_err(arc_err)?;
        let ty = entry.header().entry_type();
        let kind = if ty.is_dir() {
            EntryKind::Dir
        } else if ty.is_file() {
            EntryKind::File
        } else if ty.is_symlink() {
            EntryKind::Symlink
        } else {
            continue; // hard links, devices, pax/gnu metadata
        };
        let raw = entry.path().map_err(arc_err)?.to_string_lossy().into_owned();
        let Some(norm) = normalize(&raw) else {
            tracing::warn!(name = raw, "dropping archive entry that escapes root");
            scan.skipped_unsafe += 1;
            continue;
        };
        if norm.is_empty() {
            continue;
        }
        scan.entries.push(ArchiveEntry {
            path: norm,
            kind,
            size: entry.header().size().map_err(arc_err)?,
            modified_ms: entry.header().mtime().ok().map(|s| s.saturating_mul(1000)),
            locator: Some(i),
        });
    }
    Ok(scan)
}

pub(super) fn read_tar(path: &Path, format: ArchiveFormat, locator: usize, limit: u64) -> Result<Vec<u8>> {
    let mut archive = open_tar(path, format)?;
    let entry = archive
        .entries()
        .map_err(arc_err)?
        .nth(locator)
        .ok_or_else(|| Error::Archive("entry vanished".into()))?
        .map_err(arc_err)?;
    read_bounded(entry, limit)
}

/// Read at most `limit` bytes; one extra byte distinguishes "exactly limit" from "over".
fn read_bounded(reader: impl Read, limit: u64) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    reader.take(limit.saturating_add(1)).read_to_end(&mut buf)?;
    if buf.len() as u64 > limit {
        return Err(Error::TooLarge {
            size: buf.len() as u64,
            limit,
        });
    }
    Ok(buf)
}
