//! Byte-safe file URI and clipboard/drag payload helpers.
//!
//! `text/uri-list` percent-encodes arbitrary path bytes, so non-UTF-8 Linux
//! filenames round-trip through the clipboard and drag-and-drop without lossy
//! conversion. Plain-text clipboard output is only advertised when the path is
//! valid UTF-8, so raw identity is never silently altered.

use std::ffi::OsString;
use std::fmt;
use std::io::{self, Read};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use percent_encoding::percent_decode;
use winit::data_transfer::{DataTransferSend, DataTransferSendBuilder, TypeHint};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardPayload {
    /// RFC 8089 `file://` URI list (CRLF terminated), preserving raw bytes.
    pub uri_list: String,
    /// Raw path as text only when it is valid UTF-8.
    pub plain: Option<String>,
}

fn is_unreserved_uri_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~')
}

/// Encode an absolute path as a `file://` URI, percent-encoding every byte
/// outside the RFC 3986 unreserved set (and `/`). Invalid UTF-8 bytes are
/// encoded individually so the exact path bytes can be recovered.
pub fn file_uri(path: &Path) -> String {
    let bytes = path.as_os_str().as_bytes();
    let mut out = String::with_capacity(bytes.len() + 16);
    out.push_str("file://");
    if !bytes.starts_with(b"/") {
        out.push('/');
    }
    for &b in bytes {
        if b == b'/' || is_unreserved_uri_byte(b) {
            out.push(b as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// Parse a local `file://` URI back into raw path bytes. Remote hosts,
/// non-file schemes and NUL bytes are rejected.
pub fn path_from_file_uri(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let path_part = rest.split(['?', '#']).next().unwrap_or(rest);
    if !path_part.starts_with('/') {
        return None;
    }
    let bytes: Vec<u8> = percent_decode(path_part.as_bytes()).collect();
    if bytes.is_empty() || bytes.contains(&0) {
        return None;
    }
    Some(PathBuf::from(OsString::from_vec(bytes)))
}

/// Format paths as an RFC 2483 `text/uri-list` payload (CRLF separated).
pub fn uri_list(paths: &[PathBuf]) -> String {
    let mut out = String::new();
    for path in paths {
        out.push_str(&file_uri(path));
        out.push_str("\r\n");
    }
    out
}

/// Hard cap for any incoming clipboard or drag-and-drop payload read from
/// another client. Bounds memory and UI stalls regardless of what the source
/// advertises or streams.
pub const MAX_PAYLOAD_BYTES: usize = 64 * 1024;
/// Maximum URI entries accepted in one `text/uri-list` payload.
pub const MAX_URI_ENTRIES: usize = 256;
/// Maximum clipboard text pasted into the editable path field.
pub const MAX_PATH_PASTE_BYTES: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PayloadError {
    TooLarge,
    Io(String),
    Utf8,
    TooManyEntries,
}

impl fmt::Display for PayloadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PayloadError::TooLarge => {
                write!(f, "payload exceeds the allowed size limit")
            }
            PayloadError::Io(err) => write!(f, "payload read failed: {err}"),
            PayloadError::Utf8 => write!(f, "payload is not valid UTF-8 text"),
            PayloadError::TooManyEntries => {
                write!(f, "payload has more than {MAX_URI_ENTRIES} entries")
            }
        }
    }
}

/// Read at most `limit` bytes from a stream, failing with `PayloadError::TooLarge`
/// if the source provides even one byte more. Never trusts the source's size.
pub fn read_bounded<R: Read>(reader: R, limit: usize) -> Result<Vec<u8>, PayloadError> {
    let mut out = Vec::with_capacity(limit.min(8192));
    let mut limited = reader.take(limit as u64 + 1);
    limited
        .read_to_end(&mut out)
        .map_err(|err| PayloadError::Io(err.to_string()))?;
    if out.len() > limit {
        return Err(PayloadError::TooLarge);
    }
    Ok(out)
}

/// Bound an OS reader created by winit's `TypedData::try_read`.
pub fn read_bounded_io(
    reader: Box<dyn io::BufRead>,
    limit: usize,
) -> Result<Vec<u8>, PayloadError> {
    read_bounded(reader, limit)
}

fn utf8_payload(bytes: &[u8]) -> Result<&str, PayloadError> {
    std::str::from_utf8(bytes).map_err(|_| PayloadError::Utf8)
}

/// Parse a bounded `text/uri-list` byte payload, skipping comments and
/// non-file URIs. Enforces the entry-count limit.
pub fn parse_uri_list_bytes(bytes: &[u8]) -> Result<Vec<PathBuf>, PayloadError> {
    let text = utf8_payload(bytes)?;
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with("file://") {
            if out.len() >= MAX_URI_ENTRIES {
                return Err(PayloadError::TooManyEntries);
            }
            if let Some(path) = path_from_file_uri(line) {
                out.push(path);
            }
        }
    }
    Ok(out)
}

/// Parse a `text/uri-list` payload, skipping comments and non-file URIs.
pub fn parse_uri_list(text: &str) -> Vec<PathBuf> {
    parse_uri_list_bytes(text.as_bytes()).unwrap_or_default()
}

/// Parse bounded plain-text path lines (`file://` URIs or absolute UTF-8
/// paths), rejecting oversized entry counts and invalid UTF-8.
pub fn parse_plain_paths_bytes(bytes: &[u8]) -> Result<Vec<PathBuf>, PayloadError> {
    let text = utf8_payload(bytes)?;
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(path) = path_from_file_uri(line) {
            if out.len() >= MAX_URI_ENTRIES {
                return Err(PayloadError::TooManyEntries);
            }
            out.push(path);
        } else if line.starts_with('/') {
            if out.len() >= MAX_URI_ENTRIES {
                return Err(PayloadError::TooManyEntries);
            }
            out.push(PathBuf::from(line));
        }
    }
    Ok(out)
}

/// Plain-text fallback: accepts `file://` URIs or absolute UTF-8 paths, one
/// per line.
pub fn parse_plain_paths(text: &str) -> Vec<PathBuf> {
    parse_plain_paths_bytes(text.as_bytes()).unwrap_or_default()
}

pub fn clipboard_payload(path: &Path) -> ClipboardPayload {
    ClipboardPayload {
        uri_list: uri_list(std::slice::from_ref(&path.to_path_buf())),
        plain: path.to_str().map(|s| s.to_string()),
    }
}

/// Build the lazy winit clipboard/drag source data. Advertises `text/uri-list`
/// always and `text/plain` only when the path is valid UTF-8.
pub fn send_data_for_paths(paths: Vec<PathBuf>) -> Box<dyn DataTransferSend> {
    let payload = if paths.len() == 1 {
        clipboard_payload(&paths[0])
    } else {
        ClipboardPayload {
            uri_list: uri_list(&paths),
            plain: None,
        }
    };
    let has_plain = payload.plain.is_some();
    let mut builder = DataTransferSendBuilder::new(payload)
        .with_type(TypeHint::UriList, |payload: &ClipboardPayload, _| {
            Some(payload.uri_list.clone())
        });
    if has_plain {
        builder = builder.with_type(TypeHint::Plaintext, |payload: &ClipboardPayload, _| {
            payload.plain.clone()
        });
    }
    builder.build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_uri_round_trips_spaces_unicode_and_non_utf8_bytes() {
        let plain = PathBuf::from("/home/tester/My Documents/日本語 file.txt");
        let uri = file_uri(&plain);
        assert!(
            uri.starts_with("file:///home/tester/My%20Documents/"),
            "{uri}"
        );
        assert_eq!(path_from_file_uri(&uri).as_deref(), Some(plain.as_path()));

        let raw = PathBuf::from(OsString::from_vec(
            b"/tmp/bad\xffname\xfe \n#?.txt".to_vec(),
        ));
        let uri = file_uri(&raw);
        assert!(
            uri.starts_with("file:///tmp/bad%FFname%FE%20%0A%23%3F.txt"),
            "{uri}"
        );
        let back = path_from_file_uri(&uri).expect("raw path");
        assert_eq!(back.as_os_str().as_bytes(), raw.as_os_str().as_bytes());
    }

    #[test]
    fn rejects_remote_hosts_and_non_file_uris() {
        assert_eq!(path_from_file_uri("https://example.com/x"), None);
        assert_eq!(path_from_file_uri("file://example.com/share/x"), None);
        assert_eq!(path_from_file_uri("file:///tmp/a%00b"), None);
        assert_eq!(
            path_from_file_uri("file://localhost/tmp/ok"),
            Some(PathBuf::from("/tmp/ok"))
        );
    }

    #[test]
    fn uri_list_parses_crlf_comments_and_ignores_remote_entries() {
        let paths = vec![
            PathBuf::from("/tmp/a b"),
            PathBuf::from("/tmp/日本語"),
            PathBuf::from(OsString::from_vec(b"/tmp/x\xff".to_vec())),
        ];
        let payload = uri_list(&paths);
        assert!(payload.contains("\r\n"));
        let parsed = parse_uri_list(&format!("# comment\r\n{payload}https://example.com/\r\n"));
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0], paths[0]);
        assert_eq!(parsed[1], paths[1]);
        assert_eq!(
            parsed[2].as_os_str().as_bytes(),
            paths[2].as_os_str().as_bytes()
        );
    }

    #[test]
    fn plain_uri_paths_are_accepted_for_drops() {
        let parsed = parse_plain_paths("/tmp/one\nfile:///tmp/two%20words\nrelative/ignored\n");
        assert_eq!(
            parsed,
            vec![PathBuf::from("/tmp/one"), PathBuf::from("/tmp/two words")]
        );
    }

    #[test]
    fn clipboard_payload_only_advertises_plaintext_for_utf8_paths() {
        let good = clipboard_payload(Path::new("/tmp/hello world.txt"));
        assert_eq!(good.uri_list, "file:///tmp/hello%20world.txt\r\n");
        assert_eq!(good.plain.as_deref(), Some("/tmp/hello world.txt"));
        let raw = PathBuf::from(OsString::from_vec(b"/tmp/bad\xff".to_vec()));
        let payload = clipboard_payload(&raw);
        assert!(payload.plain.is_none());
        assert_eq!(
            path_from_file_uri(payload.uri_list.trim())
                .unwrap()
                .as_os_str()
                .as_bytes(),
            b"/tmp/bad\xff"
        );
    }

    #[test]
    fn bounded_reader_rejects_oversized_and_truncated_streams() {
        use std::io::Cursor;
        let small = read_bounded(Cursor::new(vec![b'a'; 16]), 16).unwrap();
        assert_eq!(small.len(), 16);
        assert_eq!(
            read_bounded(Cursor::new(vec![b'a'; 17]), 16),
            Err(PayloadError::TooLarge)
        );
        let huge = vec![b'x'; MAX_PAYLOAD_BYTES + 1024];
        assert_eq!(
            read_bounded(Cursor::new(huge), MAX_PAYLOAD_BYTES),
            Err(PayloadError::TooLarge)
        );
    }

    #[test]
    fn uri_and_plain_parsers_bound_entries_and_bytes() {
        let ok = parse_uri_list_bytes(b"file:///tmp/a\r\nfile:///tmp/b\r\n").unwrap();
        assert_eq!(ok, vec![PathBuf::from("/tmp/a"), PathBuf::from("/tmp/b")]);
        let mut many = String::new();
        for i in 0..=MAX_URI_ENTRIES {
            many.push_str(&format!("file:///tmp/{i}\r\n"));
        }
        assert_eq!(
            parse_uri_list_bytes(many.as_bytes()),
            Err(PayloadError::TooManyEntries)
        );
        assert_eq!(
            parse_plain_paths_bytes(&[0xff, 0xfe]),
            Err(PayloadError::Utf8)
        );
        // Oversized single line is rejected by the byte cap before parsing.
        let oversized = vec![b'/'; MAX_PAYLOAD_BYTES + 1];
        assert_eq!(
            read_bounded(std::io::Cursor::new(oversized), MAX_PAYLOAD_BYTES),
            Err(PayloadError::TooLarge)
        );
    }
}
