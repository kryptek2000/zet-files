//! Read-only filesystem model for ZET Files.
//!
//! Identity is always carried as raw `OsString`/`PathBuf` bytes. A separate
//! escaped display string is produced only for rendering, so invalid UTF-8,
//! control characters and bidi overrides can never change which file an
//! operation refers to, or spoof what the interface shows.

pub mod places;
pub mod properties;
pub mod scan;
pub mod search;

use std::cmp::Ordering;
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs::Metadata;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Filesystem entry kind derived from `lstat`/`d_type` semantics.
///
/// Symlinks are never classified as directories here and are never followed
/// while enumerating a directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EntryKind {
    Directory,
    File,
    Symlink,
    Other,
    Unknown,
}

/// Metadata captured for one entry. `None` on [`Entry::meta`] means the
/// metadata could not be read (for example the entry vanished mid-scan);
/// the interface reports that as unknown instead of guessing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntryMeta {
    pub len: u64,
    pub modified: Option<SystemTime>,
    /// Permission and special bits (`st_mode & 0o7777`).
    pub mode: u32,
}

impl EntryMeta {
    pub fn from_metadata(meta: &Metadata) -> Self {
        Self {
            len: meta.len(),
            modified: meta.modified().ok(),
            mode: meta.mode() & 0o7777,
        }
    }

    pub fn is_dir(&self) -> bool {
        self.mode & libc::S_IFMT == libc::S_IFDIR
    }
}

/// One directory entry. No full path is stored per entry; the directory path
/// is held once by the view and [`Entry::path_in`] joins raw bytes on demand.
#[derive(Debug, Clone)]
pub struct Entry {
    pub name: OsString,
    pub kind: EntryKind,
    pub meta: Option<EntryMeta>,
    pub kind_label: &'static str,
    /// Raw `readlink` bytes for symlinks, captured with `read_link`.
    pub link_target: Option<OsString>,
}

impl Entry {
    pub fn path_in(&self, dir: &Path) -> PathBuf {
        dir.join(&self.name)
    }

    /// Escaped, display-safe filename. Never used as filesystem identity.
    pub fn display_name(&self) -> String {
        sanitize_os_str(&self.name)
    }

    pub fn is_dir(&self) -> bool {
        self.kind == EntryKind::Directory
    }
}

/// Escape arbitrary filename bytes into one line of trustworthy display text.
///
/// - Valid UTF-8 (including CJK, combining marks and emoji) is preserved.
/// - Invalid UTF-8 bytes become `\xNN` escapes.
/// - Backslash is doubled; newlines, tabs, carriage returns and other control
///   characters become visible escapes; bidi formatting controls are escaped
///   so a filename cannot visually reorder or spoof surrounding labels.
pub fn sanitize_os_str(value: &OsStr) -> String {
    let bytes = value.as_bytes();
    let mut out = String::with_capacity(bytes.len());
    let mut rest = bytes;
    while !rest.is_empty() {
        match std::str::from_utf8(rest) {
            Ok(valid) => {
                push_sanitized_chars(&mut out, valid);
                break;
            }
            Err(err) => {
                let valid_len = err.valid_up_to();
                if valid_len > 0 {
                    // SAFETY: `valid_up_to` guarantees this prefix is UTF-8.
                    push_sanitized_chars(
                        &mut out,
                        std::str::from_utf8(&rest[..valid_len]).unwrap_or(""),
                    );
                }
                let bad_len = err.error_len().unwrap_or(rest.len() - valid_len).max(1);
                for byte in &rest[valid_len..(valid_len + bad_len).min(rest.len())] {
                    use std::fmt::Write as _;
                    let _ = write!(out, "\\x{byte:02x}");
                }
                rest = &rest[(valid_len + bad_len).min(rest.len())..];
            }
        }
    }
    out
}

fn push_sanitized_chars(out: &mut String, text: &str) {
    use std::fmt::Write as _;
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{{{:x}}}", c as u32);
            }
            c if is_bidi_control(c) => {
                let _ = write!(out, "\\u{{{:x}}}", c as u32);
            }
            c => out.push(c),
        }
    }
}

fn is_bidi_control(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

/// Human kind label derived from the real file type and extension.
///
/// This is descriptive metadata only; it never triggers opening or decoding.
pub fn kind_label(kind: EntryKind, name: &OsStr, mode: Option<u32>) -> &'static str {
    match kind {
        EntryKind::Directory => return "Folder",
        EntryKind::Symlink => return "Symbolic link",
        EntryKind::Other => return "Special file",
        EntryKind::Unknown => return "Unknown",
        EntryKind::File => {}
    }
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase());
    if let Some(ext) = ext.as_deref()
        && let Some(label) = extension_label(ext)
    {
        return label;
    }
    if mode.is_some_and(|m| m & 0o111 != 0) {
        "Executable"
    } else {
        "File"
    }
}

fn extension_label(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "md" | "markdown" | "mdx" => "Markdown document",
        "toml" => "TOML document",
        "lock" => "Lockfile",
        "rs" => "Rust source",
        "json" => "JSON document",
        "jsonc" => "JSON with comments",
        "yaml" | "yml" => "YAML document",
        "txt" | "text" => "Text document",
        "pdf" => "PDF document",
        "png" => "PNG image",
        "jpg" | "jpeg" => "JPEG image",
        "gif" => "GIF image",
        "webp" => "WebP image",
        "svg" => "SVG image",
        "bmp" => "Bitmap image",
        "mp3" => "MP3 audio",
        "flac" => "FLAC audio",
        "wav" => "WAV audio",
        "ogg" | "oga" => "Ogg audio",
        "mp4" => "MP4 video",
        "mkv" => "Matroska video",
        "webm" => "WebM video",
        "mov" => "QuickTime video",
        "zip" => "ZIP archive",
        "tar" => "Tar archive",
        "gz" => "Gzip archive",
        "xz" => "XZ archive",
        "zst" => "Zstandard archive",
        "7z" => "7-Zip archive",
        "sh" | "bash" | "zsh" | "fish" => "Shell script",
        "py" => "Python source",
        "js" => "JavaScript source",
        "ts" => "TypeScript source",
        "tsx" => "TypeScript JSX source",
        "jsx" => "JavaScript JSX source",
        "c" => "C source",
        "h" => "C header",
        "cc" | "cpp" | "cxx" => "C++ source",
        "hpp" | "hh" => "C++ header",
        "html" | "htm" => "HTML document",
        "css" => "Stylesheet",
        "xml" => "XML document",
        "desktop" => "Desktop entry",
        "service" => "Systemd unit",
        "conf" | "cfg" | "ini" => "Configuration",
        "log" => "Log file",
        "csv" => "CSV data",
        _ => return None,
    })
}

/// Classify an I/O error into stable states the interface can present
/// distinctly from an empty directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanErrorKind {
    PermissionDenied,
    NotFound,
    NotADirectory,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanError {
    pub kind: ScanErrorKind,
    pub message: String,
}

impl ScanError {
    pub fn from_io(err: &std::io::Error) -> Self {
        let kind = match err.kind() {
            std::io::ErrorKind::PermissionDenied => ScanErrorKind::PermissionDenied,
            std::io::ErrorKind::NotFound => ScanErrorKind::NotFound,
            std::io::ErrorKind::NotADirectory => ScanErrorKind::NotADirectory,
            _ => match err.raw_os_error() {
                Some(libc::EACCES) | Some(libc::EPERM) => ScanErrorKind::PermissionDenied,
                Some(libc::ENOENT) => ScanErrorKind::NotFound,
                Some(libc::ENOTDIR) => ScanErrorKind::NotADirectory,
                _ => ScanErrorKind::Other,
            },
        };
        Self {
            kind,
            message: err.to_string(),
        }
    }

    pub fn title(&self) -> &'static str {
        match self.kind {
            ScanErrorKind::PermissionDenied => "Permission denied",
            ScanErrorKind::NotFound => "Folder not found",
            ScanErrorKind::NotADirectory => "Not a folder",
            ScanErrorKind::Other => "Can't read this folder",
        }
    }

    pub fn detail(&self) -> &str {
        match self.kind {
            ScanErrorKind::PermissionDenied => {
                "ZET Files does not have permission to list this folder."
            }
            ScanErrorKind::NotFound => "This path does not exist, or it was moved or removed.",
            ScanErrorKind::NotADirectory => "This path is not a directory.",
            ScanErrorKind::Other => "The folder could not be read.",
        }
    }
}

/// Build an [`Entry`] from a directory entry, tolerating disappearing files.
///
/// `DirEntry::metadata` does not follow symlinks (lstat semantics), so a
/// symlink's own metadata is reported and the target is never traversed.
pub fn build_entry(de: &std::fs::DirEntry) -> Entry {
    let name = de.file_name();
    let file_type = de.file_type().ok();
    let kind = match file_type {
        Some(ft) if ft.is_symlink() => EntryKind::Symlink,
        Some(ft) if ft.is_dir() => EntryKind::Directory,
        Some(ft) if ft.is_file() => EntryKind::File,
        Some(_) => EntryKind::Other,
        None => EntryKind::Unknown,
    };
    let meta = de.metadata().ok().map(|m| EntryMeta::from_metadata(&m));
    let link_target = if kind == EntryKind::Symlink {
        std::fs::read_link(de.path())
            .ok()
            .map(PathBuf::into_os_string)
    } else {
        None
    };
    let kind_label = kind_label(kind, &name, meta.map(|m| m.mode));
    Entry {
        name,
        kind,
        meta,
        kind_label,
        link_target,
    }
}

// ---------------------------------------------------------------------------
// Sorting
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortColumn {
    Name,
    Size,
    Modified,
    Type,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SortSpec {
    pub column: SortColumn,
    pub descending: bool,
}

impl Default for SortSpec {
    fn default() -> Self {
        Self {
            column: SortColumn::Name,
            descending: false,
        }
    }
}

impl SortSpec {
    /// Clicking the active column flips direction; a new column starts
    /// ascending.
    pub fn toggled(self, column: SortColumn) -> Self {
        if self.column == column {
            Self {
                column,
                descending: !self.descending,
            }
        } else {
            Self {
                column,
                descending: false,
            }
        }
    }
}

/// Case-insensitive ASCII comparison of raw filename bytes with a raw-byte
/// tiebreak. Non-ASCII UTF-8 compares by code point order (UTF-8 byte order),
/// which keeps ordering deterministic without allocating display strings.
pub fn compare_names(a: &[u8], b: &[u8]) -> Ordering {
    for (x, y) in a.iter().zip(b.iter()) {
        let fx = x.to_ascii_lowercase();
        let fy = y.to_ascii_lowercase();
        if fx != fy {
            return fx.cmp(&fy);
        }
    }
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

/// The parts of an entry that sorting depends on. Shared by the UI model and
/// the scan worker so both order directories identically.
#[derive(Debug, Clone)]
pub struct SortKey {
    pub name: OsString,
    pub is_dir: bool,
    pub size: Option<u64>,
    pub modified: Option<SystemTime>,
    pub kind_label: &'static str,
}

impl SortKey {
    pub fn from_entry(entry: &Entry) -> Self {
        Self {
            name: entry.name.clone(),
            is_dir: entry.is_dir(),
            size: entry.meta.map(|m| m.len),
            modified: entry.meta.and_then(|m| m.modified),
            kind_label: entry.kind_label,
        }
    }
}

impl From<&Entry> for SortKey {
    fn from(entry: &Entry) -> Self {
        Self::from_entry(entry)
    }
}

/// Compare two sort keys. Directories always sort before non-directories;
/// `descending` only reverses ordering within each group. Entries whose
/// metadata is unknown sort last for size/modified regardless of direction.
/// Ties fall back to ascending name order so results are deterministic.
pub fn compare_sort_keys(a: &SortKey, b: &SortKey, spec: SortSpec) -> Ordering {
    if a.is_dir != b.is_dir {
        return if a.is_dir {
            Ordering::Less
        } else {
            Ordering::Greater
        };
    }
    let primary = match spec.column {
        SortColumn::Name => {
            let ord = compare_names(a.name.as_bytes(), b.name.as_bytes());
            if spec.descending { ord.reverse() } else { ord }
        }
        SortColumn::Size => compare_optional(a.size, b.size, spec.descending),
        SortColumn::Modified => compare_optional(a.modified, b.modified, spec.descending),
        SortColumn::Type => {
            let al = a.kind_label.to_ascii_lowercase();
            let bl = b.kind_label.to_ascii_lowercase();
            let ord = al.cmp(&bl);
            if spec.descending { ord.reverse() } else { ord }
        }
    };
    primary.then_with(|| compare_names(a.name.as_bytes(), b.name.as_bytes()))
}

/// Compare optional metadata values; unknown (`None`) always sorts last.
fn compare_optional<T: Ord>(a: Option<T>, b: Option<T>, descending: bool) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) => {
            if descending {
                b.cmp(&a)
            } else {
                a.cmp(&b)
            }
        }
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

/// Compute the default name-ascending permutation of `keys` without moving
/// the entries themselves.
pub fn sorted_order(keys: &[SortKey], spec: SortSpec) -> Vec<u32> {
    let mut order: Vec<u32> = (0..keys.len() as u32).collect();
    order.sort_by(|&a, &b| compare_sort_keys(&keys[a as usize], &keys[b as usize], spec));
    order
}

// ---------------------------------------------------------------------------
// Formatting helpers (pure; unit-tested)
// ---------------------------------------------------------------------------

/// Group digits with commas: `8002` -> `8,002`.
pub fn group_digits(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    let first = digits.len() % 3;
    if first > 0 {
        out.push_str(&digits[..first]);
        if digits.len() > first {
            out.push(',');
        }
    }
    for (i, chunk) in digits.as_bytes()[first..].chunks(3).enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(std::str::from_utf8(chunk).unwrap_or(""));
    }
    out
}

/// Compact binary size for the list column: `0 B`, `512 B`, `7.8 KiB`,
/// `381 KiB`, `1.20 GiB`.
pub fn format_size_column(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let units = ["KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0usize;
    while value >= 1024.0 && unit + 1 < units.len() {
        value /= 1024.0;
        unit += 1;
    }
    if value < 100.0 {
        format!("{value:.1} {}", units[unit])
    } else {
        format!("{value:.0} {}", units[unit])
    }
}

/// Exact size for the Inspector: `7.8 KiB (8,002 bytes)` or `512 bytes`.
pub fn format_size_detail(bytes: u64) -> String {
    if bytes < 1024 {
        if bytes == 1 {
            "1 byte".to_string()
        } else {
            format!("{} bytes", group_digits(bytes))
        }
    } else {
        format!(
            "{} ({} bytes)",
            format_size_column(bytes),
            group_digits(bytes)
        )
    }
}

fn localtime(secs: i64) -> Option<libc::tm> {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let t = secs as libc::time_t;
    // SAFETY: `tm` is a valid, owned `libc::tm` and `t` points to a local.
    let result = unsafe { libc::localtime_r(&t, &mut tm) };
    if result.is_null() { None } else { Some(tm) }
}

/// Format a timestamp in local time as `Dec 19 2026, 10:24`.
pub fn format_modified(time: Option<SystemTime>) -> Option<String> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let time = time?;
    let secs = match time.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    };
    let tm = localtime(secs)?;
    let month = MONTHS.get(tm.tm_mon as usize)?;
    Some(format!(
        "{month} {} {}, {:02}:{:02}",
        tm.tm_mday,
        tm.tm_year + 1900,
        tm.tm_hour,
        tm.tm_min
    ))
}

/// Format permission bits as `rw-r--r-- (644)`.
pub fn format_permissions(mode: u32) -> String {
    let mut s = String::with_capacity(16);
    for shift in [6u32, 3, 0] {
        let bits = (mode >> shift) & 0o7;
        s.push(if bits & 0o4 != 0 { 'r' } else { '-' });
        s.push(if bits & 0o2 != 0 { 'w' } else { '-' });
        s.push(if bits & 0o1 != 0 { 'x' } else { '-' });
    }
    // Apply setuid/setgid/sticky presentation.
    let mut chars: Vec<char> = s.chars().collect();
    if mode & 0o4000 != 0 {
        chars[2] = if chars[2] == 'x' { 's' } else { 'S' };
    }
    if mode & 0o2000 != 0 {
        chars[5] = if chars[5] == 'x' { 's' } else { 'S' };
    }
    if mode & 0o1000 != 0 {
        chars[8] = if chars[8] == 'x' { 't' } else { 'T' };
    }
    let rwx: String = chars.into_iter().collect();
    if mode & 0o7000 != 0 {
        format!("{rwx} ({:04o})", mode & 0o7777)
    } else {
        format!("{rwx} ({:03o})", mode & 0o777)
    }
}

/// Compact path display with `~` for the user's home directory.
pub fn display_path(path: &Path, home: Option<&Path>) -> String {
    let sanitize_path = |p: &Path| -> String {
        let mut out = String::new();
        for component in p.components() {
            use std::path::Component;
            match component {
                Component::RootDir => out.push('/'),
                Component::Normal(name) => {
                    if !out.is_empty() && !out.ends_with('/') {
                        out.push('/');
                    }
                    out.push_str(&sanitize_os_str(name));
                }
                Component::ParentDir => {
                    if !out.ends_with('/') && !out.is_empty() {
                        out.push('/');
                    }
                    out.push_str("..");
                }
                Component::CurDir => {}
                Component::Prefix(_) => {}
            }
        }
        if out.is_empty() { "/".to_string() } else { out }
    };
    if let Some(home) = home {
        if path == home {
            return "~".to_string();
        }
        if let Ok(rest) = path.strip_prefix(home) {
            return format!("~/{}", sanitize_path(rest));
        }
    }
    sanitize_path(path)
}

/// Map of case-insensitive extension to kind label count, used only for tests.
pub fn extension_table_size() -> usize {
    let mut seen = HashMap::new();
    for ext in [
        "md", "toml", "rs", "json", "yaml", "txt", "pdf", "png", "jpg", "zip",
    ] {
        if let Some(label) = extension_label(ext) {
            seen.insert(ext, label);
        }
    }
    seen.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStringExt;

    fn os(bytes: &[u8]) -> OsString {
        OsString::from_vec(bytes.to_vec())
    }

    #[test]
    fn sanitize_preserves_unicode_and_escapes_hostile_bytes() {
        assert_eq!(
            sanitize_os_str(OsStr::new("日本語-é-😀.txt")),
            "日本語-é-😀.txt"
        );
        let raw = os(b"bad\xffname\xfe");
        assert_eq!(sanitize_os_str(&raw), "bad\\xffname\\xfe");
        // Raw identity is preserved separately from display.
        assert_eq!(raw.as_bytes(), b"bad\xffname\xfe");
        assert_eq!(sanitize_os_str(OsStr::new("a\nb\tc\\d")), "a\\nb\\tc\\\\d");
        assert_eq!(
            sanitize_os_str(OsStr::new("esc\u{1b}[31m")),
            "esc\\u{1b}[31m"
        );
        assert_eq!(
            sanitize_os_str(OsStr::new("rtl\u{202e}txt")),
            "rtl\\u{202e}txt"
        );
    }

    #[test]
    fn formats_sizes_and_groups_digits() {
        assert_eq!(group_digits(0), "0");
        assert_eq!(group_digits(999), "999");
        assert_eq!(group_digits(8002), "8,002");
        assert_eq!(group_digits(1234567890), "1,234,567,890");
        assert_eq!(format_size_column(0), "0 B");
        assert_eq!(format_size_column(1023), "1023 B");
        assert_eq!(format_size_column(1024), "1.0 KiB");
        assert_eq!(format_size_column(8002), "7.8 KiB");
        assert_eq!(format_size_column(381 * 1024), "381 KiB");
        assert_eq!(format_size_detail(8002), "7.8 KiB (8,002 bytes)");
        assert_eq!(format_size_detail(1), "1 byte");
        assert_eq!(format_size_detail(0), "0 bytes");
    }

    #[test]
    fn formats_permissions_with_special_bits() {
        assert_eq!(format_permissions(0o644), "rw-r--r-- (644)");
        assert_eq!(format_permissions(0o755), "rwxr-xr-x (755)");
        assert_eq!(format_permissions(0o4755), "rwsr-xr-x (4755)");
        assert_eq!(format_permissions(0o1777), "rwxrwxrwt (1777)");
        assert_eq!(format_permissions(0o000), "--------- (000)");
    }

    #[test]
    fn formats_epoch_and_local_dates() {
        let text = format_modified(Some(UNIX_EPOCH)).expect("epoch formats");
        // Format is locale/TZ-independent in shape: "Mon D YYYY, HH:MM".
        assert!(
            text.starts_with("Jan 1 1970, ") || text.starts_with("Dec 31 1969, "),
            "{text}"
        );
        assert!(text.len() == 17 || text.len() == 18, "{text}");
        assert!(text.contains(", "), "{text}");
        assert!(format_modified(None).is_none());
    }

    #[test]
    fn kind_labels_come_from_type_and_extension() {
        assert_eq!(
            kind_label(EntryKind::Directory, OsStr::new("x.md"), None),
            "Folder"
        );
        assert_eq!(
            kind_label(EntryKind::Symlink, OsStr::new("x.md"), None),
            "Symbolic link"
        );
        assert_eq!(
            kind_label(EntryKind::File, OsStr::new("README.md"), None),
            "Markdown document"
        );
        assert_eq!(
            kind_label(EntryKind::File, OsStr::new("archive.tar"), None),
            "Tar archive"
        );
        assert_eq!(
            kind_label(EntryKind::File, OsStr::new("run.sh"), Some(0o755)),
            "Shell script"
        );
        assert_eq!(
            kind_label(EntryKind::File, OsStr::new("plain"), Some(0o644)),
            "File"
        );
        assert_eq!(
            kind_label(EntryKind::File, OsStr::new("tool"), Some(0o755)),
            "Executable"
        );
        assert_eq!(extension_table_size(), 10);
    }

    #[test]
    fn sort_keeps_directories_first_and_is_deterministic() {
        let file = |name: &str, size: Option<u64>, kind: &'static str| SortKey {
            name: OsString::from(name),
            is_dir: false,
            size,
            modified: None,
            kind_label: kind,
        };
        let dir = |name: &str| SortKey {
            name: OsString::from(name),
            is_dir: true,
            size: None,
            modified: None,
            kind_label: "Folder",
        };
        let keys = vec![
            file("b.txt", Some(20), "Text document"),
            dir("zeta"),
            file("A.txt", Some(10), "Text document"),
            dir("alpha"),
            file("c.bin", None, "File"),
        ];
        let ordered_names = |spec: SortSpec| -> Vec<String> {
            sorted_order(&keys, spec)
                .into_iter()
                .map(|i| keys[i as usize].name.to_string_lossy().to_string())
                .collect()
        };
        assert_eq!(
            ordered_names(SortSpec::default()),
            vec!["alpha", "zeta", "A.txt", "b.txt", "c.bin"]
        );
        assert_eq!(
            ordered_names(SortSpec {
                column: SortColumn::Size,
                descending: true
            }),
            vec!["alpha", "zeta", "b.txt", "A.txt", "c.bin"],
            "unknown size stays last even descending"
        );
        assert_eq!(
            ordered_names(SortSpec {
                column: SortColumn::Name,
                descending: true
            }),
            vec!["zeta", "alpha", "c.bin", "b.txt", "A.txt"]
        );
    }

    #[test]
    fn compare_names_is_ascii_case_insensitive_with_byte_tiebreak() {
        assert_eq!(compare_names(b"alpha", b"Beta"), Ordering::Less);
        assert_eq!(compare_names(b"Alpha", b"alpha"), Ordering::Less);
        assert_eq!(compare_names(b"abc", b"abc"), Ordering::Equal);
    }
}
