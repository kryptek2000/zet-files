//! Bounded, read-only archive browsing and safe extraction primitives.
//!
//! Supported formats: uncompressed TAR (ustar/GNU/PAX), gzip-compressed TAR
//! (`.tar.gz`/`.tgz`), and ZIP (stored or deflate, non-ZIP64, unencrypted).
//! Archive contents are parsed without executing or extracting until the
//! operation engine stages validated entries through the ordinary safe
//! publication/conflict/journal pipeline.
//!
//! Unsafe paths (absolute, traversal, empty/dot components), symlink/hardlink
//! and special entries, encrypted/unsupported ZIP entries, oversized entries,
//! suspicious compression ratios, and decompression limits are rejected.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::thread::{self, JoinHandle};

use flate2::read::{DeflateDecoder, GzDecoder};

pub const MAX_ENTRY_SIZE: u64 = 64 * 1024 * 1024;
pub const MAX_TOTAL_UNCOMPRESSED: u64 = 256 * 1024 * 1024;
pub const MAX_ENTRIES: usize = 4096;
pub const MAX_COMPRESSION_RATIO: u64 = 200;
/// Small files can legitimately compress extremely well; allow this absolute
/// slack before enforcing the ratio cap.
pub const RATIO_SLACK_BYTES: u64 = 1024 * 1024;
/// Hard cap on the EOCD-declared ZIP central-directory buffer allocated during
/// parsing. The central directory is read as one bounded buffer; reject larger
/// declarations before allocating instead of trusting the archive length.
pub const MAX_ZIP_CENTRAL_DIRECTORY_SIZE: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveKind {
    Tar,
    TarGz,
    Zip,
}

impl ArchiveKind {
    pub fn label(self) -> &'static str {
        match self {
            ArchiveKind::Tar => "TAR",
            ArchiveKind::TarGz => "TAR.GZ",
            ArchiveKind::Zip => "ZIP",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveEntryKind {
    File,
    Directory,
    Symlink,
    Hardlink,
    Other,
}

impl ArchiveEntryKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::File => "File",
            Self::Directory => "Folder",
            Self::Symlink => "Symlink",
            Self::Hardlink => "Hard link",
            Self::Other => "Special entry",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveEntry {
    pub index: usize,
    pub name: Vec<u8>,
    pub kind: ArchiveEntryKind,
    pub size: u64,
    pub compressed_size: Option<u64>,
    pub mode: u32,
    pub mtime: Option<i64>,
    pub link_target: Option<Vec<u8>>,
    /// `None` when the entry may be extracted safely; otherwise a clear reason.
    pub unsafe_reason: Option<String>,
}

impl ArchiveEntry {
    pub fn display_name(&self) -> String {
        crate::fs::sanitize_os_str(OsStr::from_bytes(&self.name))
    }

    pub fn is_extractable(&self) -> bool {
        self.unsafe_reason.is_none()
            && matches!(
                self.kind,
                ArchiveEntryKind::File | ArchiveEntryKind::Directory
            )
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ArchiveLimits {
    pub max_entries: usize,
    pub max_entry_size: u64,
    pub max_total_uncompressed: u64,
    pub max_ratio: u64,
    /// Test-only per-chunk delay so extraction cancellation tests are
    /// deterministic; never set by the real UI.
    pub chunk_delay: Option<std::time::Duration>,
}

impl Default for ArchiveLimits {
    fn default() -> Self {
        Self {
            max_entries: MAX_ENTRIES,
            max_entry_size: MAX_ENTRY_SIZE,
            max_total_uncompressed: MAX_TOTAL_UNCOMPRESSED,
            max_ratio: MAX_COMPRESSION_RATIO,
            chunk_delay: None,
        }
    }
}

pub fn kind_from_extension(path: &Path) -> Option<ArchiveKind> {
    let name = path.file_name()?.as_bytes();
    let lower: Vec<u8> = name.iter().map(|b| b.to_ascii_lowercase()).collect();
    if lower.ends_with(b".zip") {
        return Some(ArchiveKind::Zip);
    }
    if lower.ends_with(b".tar.gz") || lower.ends_with(b".tgz") {
        return Some(ArchiveKind::TarGz);
    }
    if lower.ends_with(b".tar") {
        return Some(ArchiveKind::Tar);
    }
    None
}

pub fn detect_archive_kind(path: &Path) -> Option<ArchiveKind> {
    if let Some(kind) = kind_from_extension(path) {
        return Some(kind);
    }
    // Conservative magic fallback only when there is no recognized extension.
    let mut file = File::open(path).ok()?;
    let mut head = [0u8; 512];
    let n = file.read(&mut head).ok()?;
    if n >= 4 && &head[..4] == b"PK\x03\x04" {
        return Some(ArchiveKind::Zip);
    }
    if n >= 2 && head[0] == 0x1f && head[1] == 0x8b {
        return Some(ArchiveKind::TarGz);
    }
    if n >= 262 && &head[257..262] == b"ustar" {
        return Some(ArchiveKind::Tar);
    }
    None
}

pub fn validate_entry_path(name: &[u8]) -> Result<(), String> {
    if name.is_empty() {
        return Err("empty archive path".to_string());
    }
    if name.contains(&0) {
        return Err("archive path contains NUL".to_string());
    }
    if name[0] == b'/' {
        return Err("absolute archive path is rejected".to_string());
    }
    if name.len() > 4096 {
        return Err("archive path is too long".to_string());
    }
    let mut trimmed = name;
    if trimmed.len() > 1 && trimmed.ends_with(b"/") {
        trimmed = &trimmed[..trimmed.len() - 1];
    }
    if trimmed.is_empty() {
        return Err("empty archive path".to_string());
    }
    for component in trimmed.split(|&b| b == b'/') {
        if component.is_empty() {
            return Err("empty path component in archive path".to_string());
        }
        if component == b"." || component == b".." {
            return Err("archive path traversal component is rejected".to_string());
        }
        if component.len() > 255 {
            return Err("archive path component is too long".to_string());
        }
    }
    Ok(())
}

/// Lexically map a validated archive entry path beneath `destination` without
/// following or touching filesystem symlinks.
pub fn safe_join(destination: &Path, name: &[u8]) -> Result<PathBuf, String> {
    validate_entry_path(name)?;
    let mut trimmed = name;
    if trimmed.len() > 1 && trimmed.ends_with(b"/") {
        trimmed = &trimmed[..trimmed.len() - 1];
    }
    let mut out = destination.to_path_buf();
    for component in trimmed.split(|&b| b == b'/') {
        out.push(OsString::from_vec(component.to_vec()));
    }
    if !out.starts_with(destination) || out == destination {
        return Err("archive entry would escape destination".to_string());
    }
    Ok(out)
}

fn ratio_suspicious(size: u64, compressed: Option<u64>, limits: &ArchiveLimits) -> bool {
    let Some(compressed) = compressed else {
        return false;
    };
    if compressed == 0 {
        return false;
    }
    let cap = compressed
        .saturating_mul(limits.max_ratio)
        .saturating_add(RATIO_SLACK_BYTES);
    size > cap
}

#[allow(clippy::too_many_arguments)]
fn entry_from_raw(
    index: usize,
    name: Vec<u8>,
    kind: ArchiveEntryKind,
    size: u64,
    compressed_size: Option<u64>,
    mode: u32,
    mtime: Option<i64>,
    link_target: Option<Vec<u8>>,
    extra_issue: Option<String>,
    limits: &ArchiveLimits,
) -> Result<ArchiveEntry, String> {
    if index >= limits.max_entries {
        return Err(format!(
            "archive has more than {} entries (limit reached)",
            limits.max_entries
        ));
    }
    if size > limits.max_entry_size {
        return Err(format!(
            "archive entry exceeds per-entry size limit ({} bytes)",
            limits.max_entry_size
        ));
    }
    let mut unsafe_reason = extra_issue;
    if unsafe_reason.is_none()
        && let Err(err) = validate_entry_path(&name)
    {
        unsafe_reason = Some(err);
    }
    if unsafe_reason.is_none() {
        match kind {
            ArchiveEntryKind::Symlink => {
                unsafe_reason = Some("symbolic link entries are not extracted".to_string());
            }
            ArchiveEntryKind::Hardlink => {
                unsafe_reason = Some("hard link entries are not extracted".to_string());
            }
            ArchiveEntryKind::Other => {
                unsafe_reason = Some("special archive entries are not extracted".to_string());
            }
            ArchiveEntryKind::File | ArchiveEntryKind::Directory => {}
        }
    }
    if kind == ArchiveEntryKind::File
        && unsafe_reason.is_none()
        && ratio_suspicious(size, compressed_size, limits)
    {
        unsafe_reason = Some("suspicious compression ratio (possible decompression bomb)".into());
    }
    Ok(ArchiveEntry {
        index,
        name,
        kind,
        size,
        compressed_size,
        mode,
        mtime,
        link_target,
        unsafe_reason,
    })
}

fn check_total(entries: &[ArchiveEntry], limits: &ArchiveLimits) -> Result<(), String> {
    let total: u64 = entries
        .iter()
        .filter(|e| e.kind == ArchiveEntryKind::File)
        .map(|e| e.size)
        .sum();
    if total > limits.max_total_uncompressed {
        return Err(format!(
            "archive uncompressed size exceeds total limit ({} bytes)",
            limits.max_total_uncompressed
        ));
    }
    Ok(())
}

pub fn list_archive(
    path: &Path,
    limits: &ArchiveLimits,
    cancel: &dyn Fn() -> bool,
) -> Result<(ArchiveKind, Vec<ArchiveEntry>), String> {
    let kind = detect_archive_kind(path).ok_or_else(|| {
        "Unsupported archive format (supported: .tar, .tar.gz/.tgz, .zip)".to_string()
    })?;
    let entries = match kind {
        ArchiveKind::Zip => list_zip(path, limits, cancel)?,
        ArchiveKind::Tar => list_tar(path, false, limits, cancel)?,
        ArchiveKind::TarGz => list_tar(path, true, limits, cancel)?,
    };
    check_total(&entries, limits)?;
    Ok((kind, entries))
}

pub fn extract_entry_bytes(
    path: &Path,
    kind: ArchiveKind,
    entry_index: usize,
    limits: &ArchiveLimits,
    cancel: &dyn Fn() -> bool,
) -> Result<Vec<u8>, String> {
    match kind {
        ArchiveKind::Zip => read_zip_entry(path, entry_index, limits, cancel),
        ArchiveKind::Tar => read_tar_entry(path, false, entry_index, limits, cancel),
        ArchiveKind::TarGz => read_tar_entry(path, true, entry_index, limits, cancel),
    }
}

// ---------------------------------------------------------------------------
// TAR
// ---------------------------------------------------------------------------

struct LimitedReader<R: Read> {
    inner: R,
    remaining: u64,
}

impl<R: Read> Read for LimitedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.remaining == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "decompressed archive exceeds configured limit",
            ));
        }
        let want = buf.len().min(self.remaining as usize);
        let n = self.inner.read(&mut buf[..want])?;
        self.remaining = self.remaining.saturating_sub(n as u64);
        Ok(n)
    }
}

struct TarHeader {
    name: Vec<u8>,
    size: u64,
    mode: u32,
    mtime: i64,
    typeflag: u8,
    linkname: Vec<u8>,
}

fn parse_octal(field: &[u8]) -> Result<u64, String> {
    let bytes: Vec<u8> = field.iter().copied().take_while(|&b| b != 0).collect();
    let trimmed = bytes
        .iter()
        .skip_while(|&&b| b == b' ' || b == b'0')
        .copied()
        .collect::<Vec<_>>();
    if trimmed.is_empty() {
        return Ok(0);
    }
    let mut value = 0u64;
    for b in trimmed {
        if !(b'0'..=b'7').contains(&b) {
            return Err("invalid octal field in TAR header".to_string());
        }
        value = value
            .checked_mul(8)
            .and_then(|v| v.checked_add((b - b'0') as u64))
            .ok_or_else(|| "TAR header numeric overflow".to_string())?;
    }
    Ok(value)
}

fn parse_tar_number(field: &[u8]) -> Result<u64, String> {
    if field.first().is_some_and(|&b| b & 0x80 != 0) {
        // GNU base-256 signed positive integer.
        let mut value = (field[0] & 0x7f) as u64;
        for &b in &field[1..] {
            value = value
                .checked_mul(256)
                .and_then(|v| v.checked_add(b as u64))
                .ok_or_else(|| "TAR base-256 overflow".to_string())?;
        }
        return Ok(value);
    }
    parse_octal(field)
}

fn read_exact_or_eof<R: Read>(reader: &mut R, buf: &mut [u8]) -> io::Result<bool> {
    let mut read = 0usize;
    while read < buf.len() {
        match reader.read(&mut buf[read..]) {
            Ok(0) => {
                if read == 0 {
                    return Ok(false);
                }
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated TAR header",
                ));
            }
            Ok(n) => read += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(true)
}

fn parse_tar_header(raw: &[u8; 512]) -> Result<Option<TarHeader>, String> {
    if raw.iter().all(|&b| b == 0) {
        return Ok(None);
    }
    let stored = parse_tar_number(&raw[148..156])?;
    let mut unsigned_sum = 0u64;
    let mut signed_sum = 0i64;
    for (i, &b) in raw.iter().enumerate() {
        let byte = if (148..156).contains(&i) { b' ' } else { b };
        unsigned_sum += byte as u64;
        signed_sum += (byte as i8) as i64;
    }
    if stored != unsigned_sum && stored as i64 != signed_sum {
        return Err("invalid TAR header checksum".to_string());
    }
    let cut = |slice: &[u8]| -> Vec<u8> {
        let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
        slice[..end].to_vec()
    };
    let mut name = cut(&raw[0..100]);
    let prefix = cut(&raw[345..500]);
    if !prefix.is_empty() {
        let mut combined = prefix;
        combined.push(b'/');
        combined.extend_from_slice(&name);
        name = combined;
    }
    let size = parse_tar_number(&raw[124..136])?;
    let mode = (parse_tar_number(&raw[100..108])? & 0o7777) as u32;
    let mtime = parse_tar_number(&raw[136..148])? as i64;
    let typeflag = raw[156];
    let linkname = cut(&raw[157..257]);
    Ok(Some(TarHeader {
        name,
        size,
        mode,
        mtime,
        typeflag,
        linkname,
    }))
}

fn parse_pax(
    data: &[u8],
    path: &mut Option<Vec<u8>>,
    link: &mut Option<Vec<u8>>,
    size: &mut Option<u64>,
) {
    let mut offset = 0usize;
    while offset < data.len() {
        let Some(space_rel) = data[offset..].iter().position(|&b| b == b' ') else {
            break;
        };
        let space = offset + space_rel;
        let Ok(len_str) = std::str::from_utf8(&data[offset..space]) else {
            break;
        };
        let Ok(len) = len_str.parse::<usize>() else {
            break;
        };
        if len == 0 || offset + len > data.len() {
            break;
        }
        let record = &data[space + 1..offset + len];
        let record = record.strip_suffix(b"\n").unwrap_or(record);
        if let Some(eq) = record.iter().position(|&b| b == b'=') {
            let key = &record[..eq];
            let value = &record[eq + 1..];
            match key {
                b"path" => *path = Some(value.to_vec()),
                b"linkpath" => *link = Some(value.to_vec()),
                b"size" => {
                    if let Ok(text) = std::str::from_utf8(value)
                        && let Ok(n) = text.parse::<u64>()
                    {
                        *size = Some(n);
                    }
                }
                _ => {}
            }
        }
        offset += len;
    }
}

fn skip_tar_padding<R: Read>(
    reader: &mut R,
    size: u64,
    cancel: &dyn Fn() -> bool,
) -> Result<(), String> {
    let padding = (512 - (size % 512)) % 512;
    if padding == 0 {
        return Ok(());
    }
    if cancel() {
        return Err("cancelled".to_string());
    }
    let mut pad = [0u8; 512];
    let mut read = 0usize;
    while read < padding as usize {
        match reader.read(&mut pad[read..padding as usize]) {
            Ok(0) => return Err("truncated TAR padding".to_string()),
            Ok(n) => read += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(format!("read TAR padding: {err}")),
        }
    }
    Ok(())
}

fn skip_tar_data<R: Read>(
    reader: &mut R,
    size: u64,
    cancel: &dyn Fn() -> bool,
) -> Result<(), String> {
    let mut remaining = size;
    let mut buf = [0u8; 64 * 1024];
    while remaining > 0 {
        if cancel() {
            return Err("cancelled".to_string());
        }
        let want = remaining.min(buf.len() as u64) as usize;
        match reader.read(&mut buf[..want]) {
            Ok(0) => return Err("truncated TAR entry data".to_string()),
            Ok(n) => remaining -= n as u64,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(format!("read TAR data: {err}")),
        }
    }
    skip_tar_padding(reader, size, cancel)
}

fn open_tar_reader(
    path: &Path,
    gzip: bool,
    limits: &ArchiveLimits,
) -> Result<Box<dyn Read>, String> {
    let file = File::open(path).map_err(|err| format!("open archive: {err}"))?;
    let cap = limits
        .max_total_uncompressed
        .saturating_add((limits.max_entries as u64).saturating_mul(1024))
        .saturating_add(1024 * 1024);
    if gzip {
        let decoder = GzDecoder::new(file);
        Ok(Box::new(LimitedReader {
            inner: decoder,
            remaining: cap,
        }))
    } else {
        Ok(Box::new(LimitedReader {
            inner: file,
            remaining: cap,
        }))
    }
}

fn list_tar(
    path: &Path,
    gzip: bool,
    limits: &ArchiveLimits,
    cancel: &dyn Fn() -> bool,
) -> Result<Vec<ArchiveEntry>, String> {
    let mut reader = open_tar_reader(path, gzip, limits)?;
    let mut entries = Vec::new();
    let mut pending_name: Option<Vec<u8>> = None;
    let mut pending_link: Option<Vec<u8>> = None;
    let mut pending_size: Option<u64> = None;
    let mut raw = [0u8; 512];
    loop {
        if cancel() {
            return Err("cancelled".to_string());
        }
        let got = read_exact_or_eof(&mut reader, &mut raw).map_err(|err| err.to_string())?;
        if !got {
            break;
        }
        let Some(mut header) = parse_tar_header(&raw)? else {
            break;
        };
        if let Some(size) = pending_size.take() {
            header.size = size;
        }
        match header.typeflag {
            b'L' => {
                if header.size > 64 * 1024 {
                    return Err("TAR long name exceeds limit".to_string());
                }
                let mut data = vec![0u8; header.size as usize];
                reader
                    .read_exact(&mut data)
                    .map_err(|err| format!("read TAR long name: {err}"))?;
                if let Some(end) = data.iter().position(|&b| b == 0) {
                    data.truncate(end);
                }
                pending_name = Some(data);
                skip_tar_padding(&mut reader, header.size, cancel)?;
                continue;
            }
            b'K' => {
                if header.size > 64 * 1024 {
                    return Err("TAR long link name exceeds limit".to_string());
                }
                let mut data = vec![0u8; header.size as usize];
                reader
                    .read_exact(&mut data)
                    .map_err(|err| format!("read TAR long link: {err}"))?;
                if let Some(end) = data.iter().position(|&b| b == 0) {
                    data.truncate(end);
                }
                pending_link = Some(data);
                skip_tar_padding(&mut reader, header.size, cancel)?;
                continue;
            }
            b'x' | b'g' => {
                if header.size > 1024 * 1024 {
                    return Err("TAR extended header exceeds limit".to_string());
                }
                let mut data = vec![0u8; header.size as usize];
                reader
                    .read_exact(&mut data)
                    .map_err(|err| format!("read TAR extended header: {err}"))?;
                if header.typeflag == b'x' {
                    parse_pax(
                        &data,
                        &mut pending_name,
                        &mut pending_link,
                        &mut pending_size,
                    );
                }
                skip_tar_padding(&mut reader, header.size, cancel)?;
                continue;
            }
            _ => {}
        }
        if let Some(name) = pending_name.take() {
            header.name = name;
        }
        if let Some(link) = pending_link.take() {
            header.linkname = link;
        }
        let kind = match header.typeflag {
            b'0' | 0 => ArchiveEntryKind::File,
            b'5' => ArchiveEntryKind::Directory,
            b'2' => ArchiveEntryKind::Symlink,
            b'1' => ArchiveEntryKind::Hardlink,
            _ => ArchiveEntryKind::Other,
        };
        // Validate declared size/ratio before consuming/decompressing data.
        if header.size > limits.max_entry_size {
            return Err(format!(
                "archive entry exceeds per-entry size limit ({} bytes)",
                limits.max_entry_size
            ));
        }
        let index = entries.len();
        let entry = entry_from_raw(
            index,
            header.name,
            kind,
            header.size,
            None,
            header.mode,
            Some(header.mtime),
            if header.linkname.is_empty() {
                None
            } else {
                Some(header.linkname)
            },
            None,
            limits,
        )?;
        if index >= limits.max_entries {
            return Err(format!(
                "archive has more than {} entries (limit reached)",
                limits.max_entries
            ));
        }
        entries.push(entry);
        let running: u64 = entries
            .iter()
            .filter(|e| e.kind == ArchiveEntryKind::File)
            .map(|e| e.size)
            .sum();
        if running > limits.max_total_uncompressed {
            return Err(format!(
                "archive uncompressed size exceeds total limit ({} bytes)",
                limits.max_total_uncompressed
            ));
        }
        skip_tar_data(&mut reader, header.size, cancel)?;
    }
    Ok(entries)
}

fn read_tar_entry(
    path: &Path,
    gzip: bool,
    entry_index: usize,
    limits: &ArchiveLimits,
    cancel: &dyn Fn() -> bool,
) -> Result<Vec<u8>, String> {
    let mut reader = open_tar_reader(path, gzip, limits)?;
    let mut current_index = 0usize;
    let mut pending_name: Option<Vec<u8>> = None;
    let mut pending_link: Option<Vec<u8>> = None;
    let mut pending_size: Option<u64> = None;
    let mut raw = [0u8; 512];
    loop {
        if cancel() {
            return Err("cancelled".to_string());
        }
        let got = read_exact_or_eof(&mut reader, &mut raw).map_err(|err| err.to_string())?;
        if !got {
            return Err("archive entry no longer exists".to_string());
        }
        let Some(mut header) = parse_tar_header(&raw)? else {
            return Err("archive entry no longer exists".to_string());
        };
        if let Some(size) = pending_size.take() {
            header.size = size;
        }
        match header.typeflag {
            b'L' | b'K' | b'x' | b'g' => {
                if header.size > 1024 * 1024 {
                    return Err("TAR metadata header exceeds limit".to_string());
                }
                let mut data = vec![0u8; header.size as usize];
                reader
                    .read_exact(&mut data)
                    .map_err(|err| format!("read TAR metadata: {err}"))?;
                if header.typeflag == b'L' {
                    if let Some(end) = data.iter().position(|&b| b == 0) {
                        data.truncate(end);
                    }
                    pending_name = Some(data);
                } else if header.typeflag == b'K' {
                    if let Some(end) = data.iter().position(|&b| b == 0) {
                        data.truncate(end);
                    }
                    pending_link = Some(data);
                } else if header.typeflag == b'x' {
                    parse_pax(
                        &data,
                        &mut pending_name,
                        &mut pending_link,
                        &mut pending_size,
                    );
                }
                skip_tar_padding(&mut reader, header.size, cancel)?;
                continue;
            }
            _ => {}
        }
        if let Some(name) = pending_name.take() {
            header.name = name;
        }
        if let Some(link) = pending_link.take() {
            header.linkname = link;
        }
        let kind = match header.typeflag {
            b'0' | 0 => ArchiveEntryKind::File,
            b'5' => ArchiveEntryKind::Directory,
            b'2' => ArchiveEntryKind::Symlink,
            b'1' => ArchiveEntryKind::Hardlink,
            _ => ArchiveEntryKind::Other,
        };
        if current_index == entry_index {
            if header.size > limits.max_entry_size {
                return Err("archive entry exceeds size limit".to_string());
            }
            if kind != ArchiveEntryKind::File {
                return Ok(Vec::new());
            }
            let mut data = vec![0u8; header.size as usize];
            let mut read = 0usize;
            while read < data.len() {
                if cancel() {
                    return Err("cancelled".to_string());
                }
                let want = (data.len() - read).min(64 * 1024);
                match reader.read(&mut data[read..read + want]) {
                    Ok(0) => return Err("truncated TAR entry".to_string()),
                    Ok(n) => read += n,
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(err) => return Err(format!("read TAR entry: {err}")),
                }
                if let Some(delay) = limits.chunk_delay {
                    std::thread::sleep(delay);
                }
            }
            return Ok(data);
        }
        skip_tar_data(&mut reader, header.size, cancel)?;
        current_index += 1;
    }
}

// ---------------------------------------------------------------------------
// ZIP
// ---------------------------------------------------------------------------

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

#[derive(Debug, Clone)]
struct ZipRawEntry {
    index: usize,
    name: Vec<u8>,
    kind: ArchiveEntryKind,
    flags: u16,
    method: u16,
    crc: u32,
    compressed_size: u64,
    uncompressed_size: u64,
    mode: u32,
    mtime: Option<i64>,
    local_header_offset: u64,
}

fn zip_u16(bytes: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([bytes[off], bytes[off + 1]])
}
fn zip_u32(bytes: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
}

fn parse_zip_raw(path: &Path, limits: &ArchiveLimits) -> Result<Vec<ZipRawEntry>, String> {
    let mut file = File::open(path).map_err(|err| format!("open archive: {err}"))?;
    let len = file
        .metadata()
        .map_err(|err| format!("stat archive: {err}"))?
        .len();
    if len < 22 {
        return Err("invalid ZIP archive (too short)".to_string());
    }
    let tail_len = len.min(65_557) as usize;
    file.seek(SeekFrom::Start(len - tail_len as u64))
        .map_err(|err| format!("seek ZIP archive: {err}"))?;
    let mut tail = vec![0u8; tail_len];
    file.read_exact(&mut tail)
        .map_err(|err| format!("read ZIP archive tail: {err}"))?;
    let mut eocd = None;
    for pos in (0..tail.len().saturating_sub(21)).rev() {
        if &tail[pos..pos + 4] == b"PK\x05\x06" {
            eocd = Some(pos);
            break;
        }
    }
    let pos = eocd.ok_or_else(|| "invalid ZIP archive (missing end record)".to_string())?;
    let eocd_offset = len - tail_len as u64 + pos as u64;
    let disk = zip_u16(&tail, pos + 4);
    let cd_disk = zip_u16(&tail, pos + 6);
    let entries_disk = zip_u16(&tail, pos + 8);
    let entries_total = zip_u16(&tail, pos + 10);
    let cd_size = zip_u32(&tail, pos + 12);
    let cd_offset = zip_u32(&tail, pos + 16);
    if disk != 0 || cd_disk != 0 || entries_disk != entries_total {
        return Err("multi-disk ZIP archives are not supported".to_string());
    }
    if entries_total == 0xffff || cd_size == 0xffff_ffff || cd_offset == 0xffff_ffff {
        return Err("ZIP64 archives are not supported".to_string());
    }
    let entries_total = entries_total as usize;
    if entries_total > limits.max_entries {
        return Err(format!(
            "archive has more than {} entries (limit reached)",
            limits.max_entries
        ));
    }
    let cd_offset = cd_offset as u64;
    let cd_size = cd_size as u64;
    if cd_size > MAX_ZIP_CENTRAL_DIRECTORY_SIZE {
        return Err(format!(
            "ZIP central directory exceeds memory limit ({} bytes declared; limit {} bytes)",
            cd_size, MAX_ZIP_CENTRAL_DIRECTORY_SIZE
        ));
    }
    let min_cd_size = (entries_total as u64)
        .checked_mul(46)
        .ok_or_else(|| "invalid ZIP central directory size".to_string())?;
    if cd_size < min_cd_size {
        return Err("invalid ZIP central directory size".to_string());
    }
    let cd_end = cd_offset
        .checked_add(cd_size)
        .ok_or_else(|| "invalid ZIP central directory bounds".to_string())?;
    if cd_end > eocd_offset {
        return Err("invalid ZIP central directory bounds".to_string());
    }
    file.seek(SeekFrom::Start(cd_offset))
        .map_err(|err| format!("seek ZIP central directory: {err}"))?;
    let mut cd = vec![0u8; cd_size as usize];
    file.read_exact(&mut cd)
        .map_err(|err| format!("read ZIP central directory: {err}"))?;
    let mut offset = 0usize;
    let mut out = Vec::with_capacity(entries_total);
    for index in 0..entries_total {
        if offset + 46 > cd.len() || &cd[offset..offset + 4] != b"PK\x01\x02" {
            return Err("invalid ZIP central directory entry".to_string());
        }
        let flags = zip_u16(&cd, offset + 8);
        let method = zip_u16(&cd, offset + 10);
        let crc = zip_u32(&cd, offset + 16);
        let compressed_size = zip_u32(&cd, offset + 20) as u64;
        let uncompressed_size = zip_u32(&cd, offset + 24) as u64;
        let name_len = zip_u16(&cd, offset + 28) as usize;
        let extra_len = zip_u16(&cd, offset + 30) as usize;
        let comment_len = zip_u16(&cd, offset + 32) as usize;
        let disk_start = zip_u16(&cd, offset + 34);
        let external_attrs = zip_u32(&cd, offset + 38);
        let local_header_offset = zip_u32(&cd, offset + 42) as u64;
        let record_len = 46 + name_len + extra_len + comment_len;
        if disk_start != 0 {
            return Err("multi-disk ZIP entries are not supported".to_string());
        }
        if offset + record_len > cd.len() {
            return Err("truncated ZIP central directory".to_string());
        }
        if compressed_size == u32::MAX as u64 || uncompressed_size == u32::MAX as u64 {
            return Err("ZIP64 entries are not supported".to_string());
        }
        let name = cd[offset + 46..offset + 46 + name_len].to_vec();
        offset += record_len;
        let unix_mode = (external_attrs >> 16) & 0o177777;
        let file_type = unix_mode & 0o170000;
        let kind = if name.ends_with(b"/") || file_type == 0o040000 {
            ArchiveEntryKind::Directory
        } else if file_type == 0o120000 {
            ArchiveEntryKind::Symlink
        } else if file_type == 0 || file_type == 0o100000 {
            ArchiveEntryKind::File
        } else {
            ArchiveEntryKind::Other
        };
        let mode = if unix_mode & 0o7777 != 0 {
            unix_mode & 0o7777
        } else if kind == ArchiveEntryKind::Directory {
            0o755
        } else {
            0o644
        };
        let dos_time = zip_u16(&cd, offset - record_len + 12);
        let dos_date = zip_u16(&cd, offset - record_len + 14);
        let year = 1980 + ((dos_date >> 9) & 0x7f) as i64;
        let month = ((dos_date >> 5) & 0x0f).max(1) as i64;
        let day = (dos_date & 0x1f).max(1) as i64;
        let hour = ((dos_time >> 11) & 0x1f) as i64;
        let minute = ((dos_time >> 5) & 0x3f) as i64;
        let second = ((dos_time & 0x1f) * 2) as i64;
        let mtime = Some(
            (year - 1970) * 31_556_952
                + (month - 1) * 2_629_746
                + (day - 1) * 86400
                + hour * 3600
                + minute * 60
                + second,
        );
        out.push(ZipRawEntry {
            index,
            name,
            kind,
            flags,
            method,
            crc,
            compressed_size,
            uncompressed_size,
            mode,
            mtime,
            local_header_offset,
        });
    }
    Ok(out)
}

fn zip_entry_issue(raw: &ZipRawEntry, limits: &ArchiveLimits) -> Option<String> {
    if raw.flags & 1 != 0 {
        return Some("encrypted ZIP entries are not extracted".to_string());
    }
    if !matches!(raw.method, 0 | 8) {
        return Some(format!(
            "unsupported ZIP compression method {} (supported: store, deflate)",
            raw.method
        ));
    }
    if raw.kind == ArchiveEntryKind::File && raw.uncompressed_size > limits.max_entry_size {
        return Some("ZIP entry exceeds per-entry size limit".to_string());
    }
    if raw.kind == ArchiveEntryKind::File
        && ratio_suspicious(raw.uncompressed_size, Some(raw.compressed_size), limits)
    {
        return Some("suspicious compression ratio (possible decompression bomb)".to_string());
    }
    None
}

fn list_zip(
    path: &Path,
    limits: &ArchiveLimits,
    cancel: &dyn Fn() -> bool,
) -> Result<Vec<ArchiveEntry>, String> {
    let raw_entries = parse_zip_raw(path, limits)?;
    let mut out = Vec::with_capacity(raw_entries.len());
    for raw in raw_entries {
        if cancel() {
            return Err("cancelled".to_string());
        }
        let issue = zip_entry_issue(&raw, limits);
        if raw.kind == ArchiveEntryKind::File && raw.uncompressed_size > limits.max_entry_size {
            return Err(format!(
                "archive entry exceeds per-entry size limit ({} bytes)",
                limits.max_entry_size
            ));
        }
        let entry = entry_from_raw(
            raw.index,
            raw.name,
            raw.kind,
            raw.uncompressed_size,
            Some(raw.compressed_size),
            raw.mode,
            raw.mtime,
            None,
            issue,
            limits,
        )?;
        out.push(entry);
    }
    Ok(out)
}

fn read_zip_entry(
    path: &Path,
    entry_index: usize,
    limits: &ArchiveLimits,
    cancel: &dyn Fn() -> bool,
) -> Result<Vec<u8>, String> {
    let raw_entries = parse_zip_raw(path, limits)?;
    let raw = raw_entries
        .into_iter()
        .find(|entry| entry.index == entry_index)
        .ok_or_else(|| "archive entry no longer exists".to_string())?;
    if let Some(issue) = zip_entry_issue(&raw, limits) {
        return Err(issue);
    }
    validate_entry_path(&raw.name)?;
    if raw.kind == ArchiveEntryKind::Directory {
        return Ok(Vec::new());
    }
    if raw.kind != ArchiveEntryKind::File {
        return Err("only regular files and folders can be extracted".to_string());
    }
    if raw.uncompressed_size > limits.max_entry_size {
        return Err(format!(
            "archive entry exceeds per-entry size limit ({} bytes)",
            limits.max_entry_size
        ));
    }
    let mut file = File::open(path).map_err(|err| format!("open archive: {err}"))?;
    file.seek(SeekFrom::Start(raw.local_header_offset))
        .map_err(|err| format!("seek ZIP local header: {err}"))?;
    let mut local = [0u8; 30];
    file.read_exact(&mut local)
        .map_err(|err| format!("read ZIP local header: {err}"))?;
    if &local[..4] != b"PK\x03\x04" {
        return Err("invalid ZIP local header".to_string());
    }
    let name_len = zip_u16(&local, 26) as u64;
    let extra_len = zip_u16(&local, 28) as u64;
    let data_offset = raw
        .local_header_offset
        .saturating_add(30)
        .saturating_add(name_len)
        .saturating_add(extra_len);
    let file_len = file
        .metadata()
        .map_err(|err| format!("stat archive: {err}"))?
        .len();
    if data_offset.saturating_add(raw.compressed_size) > file_len {
        return Err("ZIP entry data exceeds archive bounds".to_string());
    }
    file.seek(SeekFrom::Start(data_offset))
        .map_err(|err| format!("seek ZIP entry data: {err}"))?;
    let mut data = Vec::with_capacity(raw.uncompressed_size as usize);
    let max_read = raw.uncompressed_size.min(limits.max_entry_size);
    match raw.method {
        0 => {
            if raw.compressed_size > limits.max_entry_size {
                return Err("ZIP stored entry exceeds size limit".to_string());
            }
            let mut remaining = raw.compressed_size as usize;
            let mut chunk = vec![0u8; 64 * 1024];
            while remaining > 0 {
                if cancel() {
                    return Err("cancelled".to_string());
                }
                let want = remaining.min(chunk.len());
                let n = file
                    .read(&mut chunk[..want])
                    .map_err(|err| format!("read ZIP stored data: {err}"))?;
                if n == 0 {
                    return Err("truncated ZIP stored data".to_string());
                }
                data.extend_from_slice(&chunk[..n]);
                remaining -= n;
                if let Some(delay) = limits.chunk_delay {
                    std::thread::sleep(delay);
                }
            }
        }
        8 => {
            let mut decoder = DeflateDecoder::new(file.take(raw.compressed_size));
            let mut buf = [0u8; 64 * 1024];
            loop {
                if cancel() {
                    return Err("cancelled".to_string());
                }
                let want = ((max_read.saturating_sub(data.len() as u64)).min(buf.len() as u64) + 1)
                    .min(buf.len() as u64) as usize;
                if want == 0 {
                    break;
                }
                let n = decoder
                    .read(&mut buf[..want])
                    .map_err(|err| format!("inflate ZIP entry: {err}"))?;
                if n == 0 {
                    break;
                }
                if data.len() as u64 + n as u64 > max_read {
                    return Err(format!(
                        "ZIP entry exceeds per-entry size limit ({} bytes)",
                        limits.max_entry_size
                    ));
                }
                data.extend_from_slice(&buf[..n]);
                if let Some(delay) = limits.chunk_delay {
                    std::thread::sleep(delay);
                }
            }
        }
        other => {
            return Err(format!("unsupported ZIP compression method {other}"));
        }
    }
    if data.len() as u64 != raw.uncompressed_size {
        return Err("ZIP entry size mismatch (possible malformed archive)".to_string());
    }
    if crc32(&data) != raw.crc {
        return Err("ZIP entry checksum mismatch".to_string());
    }
    Ok(data)
}

pub const ARCHIVE_COMMAND_QUEUE_CAPACITY: usize = 8;
pub const ARCHIVE_RESULT_QUEUE_CAPACITY: usize = 32;

enum ArchiveCommand {
    List {
        request_id: u64,
        path: PathBuf,
        destination: PathBuf,
    },
}

#[derive(Debug)]
pub enum ArchiveClientEvent {
    Listed {
        request_id: u64,
        path: PathBuf,
        destination: PathBuf,
        result: Result<(ArchiveKind, Vec<ArchiveEntry>), String>,
    },
}

pub struct ArchiveClient {
    commands: SyncSender<ArchiveCommand>,
    results: Receiver<ArchiveClientEvent>,
    latest_request: Arc<AtomicU64>,
    wake_pending: Arc<AtomicBool>,
    _worker: JoinHandle<()>,
}

impl ArchiveClient {
    pub fn spawn(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (cmd_tx, cmd_rx) = sync_channel::<ArchiveCommand>(ARCHIVE_COMMAND_QUEUE_CAPACITY);
        let (res_tx, res_rx) = sync_channel::<ArchiveClientEvent>(ARCHIVE_RESULT_QUEUE_CAPACITY);
        let latest_request = Arc::new(AtomicU64::new(0));
        let wake_pending = Arc::new(AtomicBool::new(false));
        let worker_latest = Arc::clone(&latest_request);
        let worker_wake_pending = Arc::clone(&wake_pending);
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let worker = thread::Builder::new()
            .name("zet-files-archive".to_string())
            .spawn(move || {
                let send = |event: ArchiveClientEvent| {
                    if res_tx.send(event).is_ok()
                        && !worker_wake_pending.swap(true, Ordering::AcqRel)
                    {
                        wake();
                    }
                };
                while let Ok(ArchiveCommand::List {
                    request_id,
                    path,
                    destination,
                }) = cmd_rx.recv()
                {
                    let is_current = || worker_latest.load(Ordering::Acquire) == request_id;
                    if !is_current() {
                        continue;
                    }
                    let cancelled = || !is_current();
                    let result = list_archive(&path, &ArchiveLimits::default(), &cancelled);
                    if is_current() {
                        send(ArchiveClientEvent::Listed {
                            request_id,
                            path,
                            destination,
                            result,
                        });
                    }
                }
            })
            .expect("spawn archive worker");
        Self {
            commands: cmd_tx,
            results: res_rx,
            latest_request,
            wake_pending,
            _worker: worker,
        }
    }

    pub fn list(&self, request_id: u64, path: PathBuf, destination: PathBuf) -> Result<(), String> {
        self.latest_request.store(request_id, Ordering::Release);
        match self.commands.try_send(ArchiveCommand::List {
            request_id,
            path,
            destination,
        }) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => Err("Archive worker is busy; try again".to_string()),
            Err(TrySendError::Disconnected(_)) => Err("Archive worker is unavailable".to_string()),
        }
    }

    pub fn cancel(&self) {
        self.latest_request.store(u64::MAX, Ordering::Release);
    }

    pub fn begin_drain(&self) {
        self.wake_pending.store(false, Ordering::Release);
    }

    pub fn try_recv(&self) -> Option<ArchiveClientEvent> {
        self.results.try_recv().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write;

    fn make_tar(entries: &[(&str, u8, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        for (name, typeflag, data) in entries {
            let mut header = [0u8; 512];
            let name_bytes = name.as_bytes();
            header[..name_bytes.len()].copy_from_slice(name_bytes);
            header[100..107].copy_from_slice(b"0000644");
            header[108..115].copy_from_slice(b"0000000");
            header[116..123].copy_from_slice(b"0000000");
            let payload_len = if *typeflag == b'2' || *typeflag == b'1' {
                0
            } else {
                data.len()
            };
            let size = format!("{:011o}\0", payload_len);
            header[124..136].copy_from_slice(size.as_bytes());
            header[136..147].copy_from_slice(b"00000000000");
            header[148..156].copy_from_slice(b"        ");
            header[156] = *typeflag;
            if *typeflag == b'2' || *typeflag == b'1' {
                header[157..157 + data.len()].copy_from_slice(data);
            }
            let sum: u32 = header.iter().map(|&b| b as u32).sum();
            let cs = format!("{sum:06o}\0 ");
            header[148..156].copy_from_slice(cs.as_bytes());
            out.extend_from_slice(&header);
            if *typeflag != b'2' && *typeflag != b'1' && !data.is_empty() {
                out.extend_from_slice(data);
                let pad = (512 - (data.len() % 512)) % 512;
                out.extend(std::iter::repeat_n(0u8, pad));
            }
        }
        out.extend(std::iter::repeat_n(0u8, 1024));
        out
    }

    fn make_zip_stored(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data) in entries {
            let offset = out.len() as u32;
            let name_b = name.as_bytes();
            let crc = crc32(data);
            let mut local = Vec::new();
            local.extend_from_slice(b"PK\x03\x04");
            local.extend_from_slice(&20u16.to_le_bytes());
            local.extend_from_slice(&0u16.to_le_bytes());
            local.extend_from_slice(&0u16.to_le_bytes()); // stored
            local.extend_from_slice(&0u16.to_le_bytes());
            local.extend_from_slice(&0u16.to_le_bytes());
            local.extend_from_slice(&crc.to_le_bytes());
            local.extend_from_slice(&(data.len() as u32).to_le_bytes());
            local.extend_from_slice(&(data.len() as u32).to_le_bytes());
            local.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
            local.extend_from_slice(&0u16.to_le_bytes());
            local.extend_from_slice(name_b);
            local.extend_from_slice(data);
            out.extend_from_slice(&local);
            central.extend_from_slice(b"PK\x01\x02");
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name_b);
        }
        let cd_offset = out.len() as u32;
        let cd_size = central.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(b"PK\x05\x06");
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn safe_paths_and_escape_rejection() {
        let dest = Path::new("/tmp/dest");
        assert_eq!(
            safe_join(dest, b"a/b.txt").unwrap(),
            PathBuf::from("/tmp/dest/a/b.txt")
        );
        assert_eq!(
            safe_join(dest, b"folder/").unwrap(),
            PathBuf::from("/tmp/dest/folder")
        );
        for bad in [
            &b"/etc/passwd"[..],
            b"../escape",
            b"a/../../escape",
            b"a//b",
            b"./a",
            b"a/./b",
            b"a\0b",
            b"",
        ] {
            assert!(safe_join(dest, bad).is_err(), "expected reject {bad:?}");
        }
    }

    #[test]
    fn tar_and_zip_listing_and_safe_extraction() {
        let tmp = tempfile::tempdir().unwrap();
        let tar_path = tmp.path().join("ok.tar");
        let tar = make_tar(&[("folder/", b'5', b""), ("folder/a.txt", b'0', b"hello tar")]);
        fs::write(&tar_path, tar).unwrap();
        let (kind, entries) =
            list_archive(&tar_path, &ArchiveLimits::default(), &|| false).unwrap();
        assert_eq!(kind, ArchiveKind::Tar);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[1].display_name(), "folder/a.txt");
        assert!(entries[0].is_extractable());
        assert_eq!(
            extract_entry_bytes(&tar_path, kind, 1, &ArchiveLimits::default(), &|| false).unwrap(),
            b"hello tar"
        );

        let zip_path = tmp.path().join("ok.zip");
        fs::write(
            &zip_path,
            make_zip_stored(&[("z/a.txt", b"hello zip"), ("z/", b"")]),
        )
        .unwrap();
        let (kind, entries) =
            list_archive(&zip_path, &ArchiveLimits::default(), &|| false).unwrap();
        assert_eq!(kind, ArchiveKind::Zip);
        assert_eq!(entries.len(), 2);
        assert_eq!(
            extract_entry_bytes(&zip_path, kind, 0, &ArchiveLimits::default(), &|| false).unwrap(),
            b"hello zip"
        );
    }

    #[test]
    fn tar_gz_and_unsafe_entries_and_checksum_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let gz_path = tmp.path().join("ok.tgz");
        let tar = make_tar(&[("a.txt", b'0', b"gzip data")]);
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(&tar).unwrap();
        fs::write(&gz_path, enc.finish().unwrap()).unwrap();
        let (kind, entries) = list_archive(&gz_path, &ArchiveLimits::default(), &|| false).unwrap();
        assert_eq!(kind, ArchiveKind::TarGz);
        assert_eq!(entries.len(), 1);
        assert_eq!(
            extract_entry_bytes(&gz_path, kind, 0, &ArchiveLimits::default(), &|| false).unwrap(),
            b"gzip data"
        );

        let unsafe_tar = tmp.path().join("unsafe.tar");
        fs::write(
            &unsafe_tar,
            make_tar(&[
                ("../escape.txt", b'0', b"bad"),
                ("link", b'2', b"/etc/passwd"),
                ("fifo", b'6', b""),
            ]),
        )
        .unwrap();
        let (_, entries) = list_archive(&unsafe_tar, &ArchiveLimits::default(), &|| false).unwrap();
        assert!(!entries[0].is_extractable());
        assert!(
            entries[0]
                .unsafe_reason
                .as_deref()
                .unwrap()
                .contains("traversal")
        );
        assert!(!entries[1].is_extractable());
        assert!(
            entries[1]
                .unsafe_reason
                .as_deref()
                .unwrap()
                .contains("symbolic link")
        );
        assert!(!entries[2].is_extractable());
        assert!(
            entries[2]
                .unsafe_reason
                .as_deref()
                .unwrap()
                .contains("special")
        );

        let mut corrupt = make_tar(&[("a.txt", b'0', b"data")]);
        corrupt[0] ^= 1;
        let bad_path = tmp.path().join("bad.tar");
        fs::write(&bad_path, corrupt).unwrap();
        assert!(
            list_archive(&bad_path, &ArchiveLimits::default(), &|| false)
                .unwrap_err()
                .contains("checksum")
        );
    }

    #[test]
    fn archive_client_reports_listing_events() {
        let tmp = tempfile::tempdir().unwrap();
        let zip_path = tmp.path().join("ok.zip");
        fs::write(&zip_path, make_zip_stored(&[("a.txt", b"hello")])).unwrap();
        let client = ArchiveClient::spawn(|| {});
        client
            .list(1, zip_path.clone(), tmp.path().to_path_buf())
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            assert!(
                std::time::Instant::now() < deadline,
                "archive client timeout"
            );
            client.begin_drain();
            if let Some(ArchiveClientEvent::Listed {
                request_id, result, ..
            }) = client.try_recv()
            {
                assert_eq!(request_id, 1);
                let (kind, entries) = result.unwrap();
                assert_eq!(kind, ArchiveKind::Zip);
                assert_eq!(entries.len(), 1);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    #[test]
    fn zip_symlink_traversal_and_bomb_limits_are_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let unsafe_zip = tmp.path().join("unsafe.zip");
        fs::write(
            &unsafe_zip,
            make_zip_stored(&[("../escape.txt", b"bad"), ("/abs.txt", b"bad")]),
        )
        .unwrap();
        let (_, entries) = list_archive(&unsafe_zip, &ArchiveLimits::default(), &|| false).unwrap();
        assert!(!entries[0].is_extractable());
        assert!(!entries[1].is_extractable());
        // Wrong CRC -> extraction error.
        let bad_crc_zip = tmp.path().join("badcrc.zip");
        fs::write(&bad_crc_zip, make_zip_stored(&[("a.txt", b"good")])).unwrap();
        let mut raw = fs::read(&bad_crc_zip).unwrap();
        let cd = raw.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
        raw[cd + 16] ^= 0xff;
        // Update both local and central CRC to wrong value so both agree but content mismatch.
        raw[14] ^= 0xff;
        fs::write(&bad_crc_zip, &raw).unwrap();
        assert!(
            extract_entry_bytes(
                &bad_crc_zip,
                ArchiveKind::Zip,
                0,
                &ArchiveLimits::default(),
                &|| false
            )
            .unwrap_err()
            .contains("checksum")
        );
        // Compression-ratio / size limit rejects a bomb header before inflate.
        let mut bomb = make_zip_stored(&[("bomb.bin", b"")]);
        let cd = bomb.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
        let lh = bomb.windows(4).position(|w| w == b"PK\x03\x04").unwrap();
        let huge = 100u32 * 1024 * 1024;
        bomb[lh + 22..lh + 26].copy_from_slice(&huge.to_le_bytes());
        bomb[cd + 24..cd + 28].copy_from_slice(&huge.to_le_bytes());
        bomb[cd + 20..cd + 24].copy_from_slice(&10u32.to_le_bytes());
        let bomb_path = tmp.path().join("bomb.zip");
        fs::write(&bomb_path, bomb).unwrap();
        let err = list_archive(&bomb_path, &ArchiveLimits::default(), &|| false).unwrap_err();
        assert!(err.contains("limit") || err.contains("ratio"), "{err}");
    }

    #[test]
    fn zip_oversized_and_malformed_central_directory_are_rejected_before_allocation() {
        let tmp = tempfile::tempdir().unwrap();
        // Sparse file whose EOCD declares a central directory one byte above
        // the explicit memory cap. The parser must reject from the declared
        // size without allocating a central-directory buffer.
        let oversized = tmp.path().join("oversized-cd.zip");
        let cd_size = MAX_ZIP_CENTRAL_DIRECTORY_SIZE + 1;
        let mut f = fs::File::create(&oversized).unwrap();
        f.set_len(cd_size + 22).unwrap();
        f.seek(SeekFrom::Start(cd_size)).unwrap();
        let mut eocd = [0u8; 22];
        eocd[..4].copy_from_slice(b"PK\x05\x06");
        eocd[12..16].copy_from_slice(&(cd_size as u32).to_le_bytes());
        f.write_all(&eocd).unwrap();
        drop(f);
        let err = list_archive(&oversized, &ArchiveLimits::default(), &|| false).unwrap_err();
        assert!(err.contains("central directory"), "{err}");
        assert!(err.contains("memory limit"), "{err}");

        // EOCD declares one entry and a 46-byte central directory, but the
        // directory would overlap the EOCD itself (bounds malformed).
        let malformed = tmp.path().join("malformed-cd.zip");
        let mut bad = [0u8; 22];
        bad[..4].copy_from_slice(b"PK\x05\x06");
        bad[8..10].copy_from_slice(&1u16.to_le_bytes());
        bad[10..12].copy_from_slice(&1u16.to_le_bytes());
        bad[12..16].copy_from_slice(&46u32.to_le_bytes());
        fs::write(&malformed, bad).unwrap();
        let err = list_archive(&malformed, &ArchiveLimits::default(), &|| false).unwrap_err();
        assert!(err.contains("central directory"), "{err}");
        assert!(err.contains("bounds"), "{err}");

        // Central directory shorter than the declared entry records.
        let truncated = tmp.path().join("short-cd.zip");
        fs::write(&truncated, make_zip_stored(&[("a.txt", b"ok")])).unwrap();
        let mut raw = fs::read(&truncated).unwrap();
        let eocd = raw.windows(4).rposition(|w| w == b"PK\x05\x06").unwrap();
        raw[eocd + 12..eocd + 16].copy_from_slice(&4u32.to_le_bytes());
        fs::write(&truncated, raw).unwrap();
        let err = list_archive(&truncated, &ArchiveLimits::default(), &|| false).unwrap_err();
        assert!(err.contains("central directory"), "{err}");
    }
}
