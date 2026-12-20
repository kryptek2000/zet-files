//! Byte-safe file URI and clipboard/drag payload helpers.
//!
//! `text/uri-list` percent-encodes arbitrary path bytes, so non-UTF-8 Linux
//! filenames round-trip through the clipboard and drag-and-drop without lossy
//! conversion. Plain-text clipboard output is only advertised when the path is
//! valid UTF-8, so raw identity is never silently altered.

use std::ffi::OsString;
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

/// Parse a `text/uri-list` payload, skipping comments and non-file URIs.
pub fn parse_uri_list(text: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(path) = path_from_file_uri(line) {
            out.push(path);
        }
    }
    out
}

/// Plain-text fallback used only by tests and diagnostics: accepts `file://`
/// URIs or absolute UTF-8 paths, one per line.
pub fn parse_plain_paths(text: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(path) = path_from_file_uri(line) {
            out.push(path);
        } else if line.starts_with('/') {
            out.push(PathBuf::from(line));
        }
    }
    out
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
}
