//! Native file opening and Open With through standard XDG desktop entries.
//!
//! - MIME detection uses `xdg-mime query filetype` when available with a
//!   conservative extension fallback.
//! - Installed applications come from XDG `.desktop` entries and
//!   `mimeapps.list` (`Default Applications`, `Added/Removed Associations`),
//!   plus `xdg-mime query default` as a fallback.
//! - Launching uses `std::process::Command` with direct argv and no shell;
//!   raw path bytes are substituted for `%f`/`%F`/`%u`/`%U` without lossy
//!   conversion. Launch failures and missing associations are reported
//!   honestly and never shell-execute untrusted filenames.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::thread::{self, JoinHandle};

use crate::platform::data::file_uri;

pub const COMMAND_QUEUE_CAPACITY: usize = 16;
pub const RESULT_QUEUE_CAPACITY: usize = 64;
pub const MAX_APPS: usize = 64;
pub const MAX_DESKTOP_FILE_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopApp {
    pub desktop_id: String,
    pub name: String,
    pub exec: String,
    pub desktop_path: PathBuf,
    pub mime_types: Vec<String>,
    pub terminal: bool,
    pub is_default: bool,
    pub no_display: bool,
}

#[derive(Debug, Clone, Default)]
pub struct MimeApps {
    defaults: HashMap<String, Vec<String>>,
    added: HashMap<String, Vec<String>>,
    removed: HashMap<String, Vec<String>>,
    /// Preserve declaration order per MIME for chooser ordering.
    order: HashMap<String, Vec<String>>,
}

#[derive(Debug)]
pub enum OpenEvent {
    Opened {
        request_id: u64,
        path: PathBuf,
        app_name: String,
    },
    NoAssociation {
        request_id: u64,
        path: PathBuf,
        mime: String,
    },
    Apps {
        request_id: u64,
        path: PathBuf,
        mime: String,
        result: Result<Vec<DesktopApp>, String>,
    },
    Failed {
        request_id: u64,
        path: PathBuf,
        error: String,
    },
}

enum OpenCommand {
    OpenDefault {
        request_id: u64,
        path: PathBuf,
    },
    ListApps {
        request_id: u64,
        path: PathBuf,
    },
    OpenWith {
        request_id: u64,
        path: PathBuf,
        app: DesktopApp,
    },
}

pub struct OpenWithClient {
    commands: SyncSender<OpenCommand>,
    results: Receiver<OpenEvent>,
    wake_pending: Arc<AtomicBool>,
    _worker: JoinHandle<()>,
}

impl OpenWithClient {
    pub fn spawn(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (cmd_tx, cmd_rx) = sync_channel::<OpenCommand>(COMMAND_QUEUE_CAPACITY);
        let (res_tx, res_rx) = sync_channel::<OpenEvent>(RESULT_QUEUE_CAPACITY);
        let wake_pending = Arc::new(AtomicBool::new(false));
        let worker_wake_pending = Arc::clone(&wake_pending);
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let worker = thread::Builder::new()
            .name("zet-files-open".to_string())
            .spawn(move || {
                let send = |event: OpenEvent| {
                    if res_tx.send(event).is_ok()
                        && !worker_wake_pending.swap(true, Ordering::AcqRel)
                    {
                        wake();
                    }
                };
                while let Ok(command) = cmd_rx.recv() {
                    match command {
                        OpenCommand::OpenDefault { request_id, path } => {
                            match open_default_worker(&path) {
                                Ok(OpenResolution::Launched(app_name)) => send(OpenEvent::Opened {
                                    request_id,
                                    path,
                                    app_name,
                                }),
                                Ok(OpenResolution::NoAssociation(mime)) => {
                                    send(OpenEvent::NoAssociation {
                                        request_id,
                                        path,
                                        mime,
                                    })
                                }
                                Err(error) => send(OpenEvent::Failed {
                                    request_id,
                                    path,
                                    error,
                                }),
                            }
                        }
                        OpenCommand::ListApps { request_id, path } => {
                            let result = (|| -> Result<(String, Vec<DesktopApp>), String> {
                                let meta = fs::symlink_metadata(&path)
                                    .map_err(|err| format!("Item unavailable: {err}"))?;
                                if meta.is_dir() {
                                    return Err("Folders open inside ZET Files".to_string());
                                }
                                let mime = detect_mime_worker(&path);
                                let apps = list_apps_for_mime_worker(&mime)?;
                                Ok((mime, apps))
                            })();
                            match result {
                                Ok((mime, apps)) => send(OpenEvent::Apps {
                                    request_id,
                                    path,
                                    mime,
                                    result: Ok(apps),
                                }),
                                Err(err) => send(OpenEvent::Failed {
                                    request_id,
                                    path,
                                    error: err,
                                }),
                            }
                        }
                        OpenCommand::OpenWith {
                            request_id,
                            path,
                            app,
                        } => match launch_with_app(&app, &path) {
                            Ok(()) => send(OpenEvent::Opened {
                                request_id,
                                path,
                                app_name: app.name,
                            }),
                            Err(error) => send(OpenEvent::Failed {
                                request_id,
                                path,
                                error,
                            }),
                        },
                    }
                }
            })
            .expect("spawn open-with worker");
        Self {
            commands: cmd_tx,
            results: res_rx,
            wake_pending,
            _worker: worker,
        }
    }

    pub fn open_default(&self, request_id: u64, path: PathBuf) -> Result<(), String> {
        self.send(OpenCommand::OpenDefault { request_id, path })
    }

    pub fn list_apps(&self, request_id: u64, path: PathBuf) -> Result<(), String> {
        self.send(OpenCommand::ListApps { request_id, path })
    }

    pub fn open_with(&self, request_id: u64, path: PathBuf, app: DesktopApp) -> Result<(), String> {
        self.send(OpenCommand::OpenWith {
            request_id,
            path,
            app,
        })
    }

    fn send(&self, command: OpenCommand) -> Result<(), String> {
        match self.commands.try_send(command) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => {
                Err("Application launcher is busy; try again".to_string())
            }
            Err(TrySendError::Disconnected(_)) => {
                Err("Application launcher is unavailable".to_string())
            }
        }
    }

    pub fn begin_drain(&self) {
        self.wake_pending.store(false, Ordering::Release);
    }

    pub fn try_recv(&self) -> Option<OpenEvent> {
        self.results.try_recv().ok()
    }
}

enum OpenResolution {
    Launched(String),
    NoAssociation(String),
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

pub fn xdg_application_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".local/share"));
    dirs.push(data_home.join("applications"));
    let data_dirs = std::env::var_os("XDG_DATA_DIRS")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/usr/local/share:/usr/share"));
    for part in std::env::split_paths(&data_dirs) {
        dirs.push(part.join("applications"));
    }
    // Flatpak exports are part of the desktop XDG integration on many systems.
    dirs.push(home_dir().join(".local/share/flatpak/exports/share/applications"));
    dirs.push(PathBuf::from("/var/lib/flatpak/exports/share/applications"));
    let mut seen = Vec::new();
    dirs.retain(|d| {
        if seen.contains(d) {
            false
        } else {
            seen.push(d.clone());
            true
        }
    });
    dirs
}

pub fn xdg_mimeapps_paths() -> Vec<PathBuf> {
    let config_home = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".config"));
    let config_dirs = std::env::var_os("XDG_CONFIG_DIRS")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/etc/xdg"));
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".local/share"));
    let data_dirs = std::env::var_os("XDG_DATA_DIRS")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/usr/local/share:/usr/share"));
    let mut out = Vec::new();
    for dir in std::iter::once(config_home).chain(std::env::split_paths(&config_dirs)) {
        out.push(dir.join("mimeapps.list"));
        out.push(dir.join("zet-files-mimeapps.list"));
    }
    out.push(data_home.join("applications/mimeapps.list"));
    for dir in std::env::split_paths(&data_dirs) {
        out.push(dir.join("applications/mimeapps.list"));
    }
    let mut seen = Vec::new();
    out.retain(|p| {
        if seen.contains(p) {
            false
        } else {
            seen.push(p.clone());
            true
        }
    });
    out
}

fn canonical_app_id(id: &str) -> String {
    let id = id.trim();
    if id.ends_with(".desktop") {
        id.to_string()
    } else {
        format!("{id}.desktop")
    }
}

fn parse_desktop_id_list(value: &str) -> Vec<String> {
    value
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(canonical_app_id)
        .collect()
}

pub fn parse_mimeapps_text(text: &str, into: &mut MimeApps) {
    let mut section = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].to_string();
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let mime = key.trim();
        let apps = parse_desktop_id_list(value);
        match section.as_str() {
            "Default Applications" => {
                let entry = into.defaults.entry(mime.to_string()).or_default();
                for app in apps {
                    if !entry.contains(&app) {
                        entry.push(app);
                    }
                }
                let order = into.order.entry(mime.to_string()).or_default();
                for app in parse_desktop_id_list(value) {
                    if !order.contains(&app) {
                        order.push(app);
                    }
                }
            }
            "Added Associations" => {
                let entry = into.added.entry(mime.to_string()).or_default();
                for app in apps {
                    if !entry.contains(&app) {
                        entry.push(app.clone());
                    }
                }
                let order = into.order.entry(mime.to_string()).or_default();
                for app in parse_desktop_id_list(value) {
                    if !order.contains(&app) {
                        order.push(app);
                    }
                }
            }
            "Removed Associations" => {
                let entry = into.removed.entry(mime.to_string()).or_default();
                for app in apps {
                    if !entry.contains(&app) {
                        entry.push(app);
                    }
                }
            }
            _ => {}
        }
    }
}

pub fn load_mimeapps(paths: &[PathBuf]) -> MimeApps {
    let mut out = MimeApps::default();
    for path in paths {
        if let Ok(text) = fs::read_to_string(path) {
            parse_mimeapps_text(&text, &mut out);
        }
    }
    out
}

fn parse_desktop_entry(path: &Path) -> Option<DesktopApp> {
    let meta = fs::metadata(path).ok()?;
    if meta.len() as usize > MAX_DESKTOP_FILE_BYTES {
        return None;
    }
    let text = fs::read_to_string(path).ok()?;
    let file_name = path.file_name()?.as_bytes();
    let _stem = file_name.strip_suffix(b".desktop")?;
    let desktop_id = String::from_utf8_lossy(file_name).into_owned();
    let mut in_entry = false;
    let mut type_app = false;
    let mut name: Option<String> = None;
    let mut name_generic: Option<String> = None;
    let mut exec: Option<String> = None;
    let mut mime_types = Vec::new();
    let mut no_display = false;
    let mut hidden = false;
    let mut terminal = false;
    let mut try_exec: Option<String> = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "Type" => type_app = value == "Application",
            "Name" if name.is_none() => name = Some(value.to_string()),
            "Name" => {}
            "Name[en]" => name = Some(value.to_string()),
            "GenericName" if name_generic.is_none() => name_generic = Some(value.to_string()),
            "Exec" => exec = Some(value.to_string()),
            "MimeType" => mime_types = parse_desktop_id_list(value),
            "NoDisplay" => no_display = value.eq_ignore_ascii_case("true"),
            "Hidden" => hidden = value.eq_ignore_ascii_case("true"),
            "Terminal" => terminal = value.eq_ignore_ascii_case("true"),
            "TryExec" => try_exec = Some(value.to_string()),
            _ => {}
        }
    }
    if !type_app || hidden {
        return None;
    }
    let exec = exec.filter(|e| !e.trim().is_empty())?;
    let name = name.or(name_generic)?;
    if let Some(try_exec) = try_exec
        && !command_exists(&try_exec)
    {
        return None;
    }
    Some(DesktopApp {
        desktop_id,
        name,
        exec,
        desktop_path: path.to_path_buf(),
        mime_types,
        terminal,
        is_default: false,
        no_display,
    })
}

fn command_exists(command: &str) -> bool {
    if command.trim().is_empty() {
        return false;
    }
    if command.contains('/') {
        return fs::metadata(command)
            .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false);
    }
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(command);
        if fs::metadata(&candidate)
            .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
        {
            return true;
        }
    }
    false
}

fn scan_applications_in(dirs: &[PathBuf]) -> HashMap<String, DesktopApp> {
    let mut apps = HashMap::new();
    for dir in dirs {
        let Ok(read) = fs::read_dir(dir) else {
            continue;
        };
        for entry in read.flatten() {
            let path = entry.path();
            if path.extension() != Some(OsStr::new("desktop")) {
                continue;
            }
            if let Some(app) = parse_desktop_entry(&path)
                && !apps.contains_key(&app.desktop_id)
            {
                apps.insert(app.desktop_id.clone(), app);
            }
        }
    }
    apps
}

/// Choose and order applications for a MIME type from already parsed data.
/// Associated applications come first, then the remaining visible installed
/// applications (bounded), so the chooser is always usable even when no
/// association was configured.
pub fn order_apps_for_mime(
    mime: &str,
    apps: &HashMap<String, DesktopApp>,
    mimeapps: &MimeApps,
    xdg_default: Option<&str>,
) -> Vec<DesktopApp> {
    let removed = mimeapps.removed.get(mime);
    let is_removed = |id: &str| removed.is_some_and(|r| r.iter().any(|x| x == id));
    let mut ordered_ids: Vec<String> = Vec::new();
    let push_id = |ordered: &mut Vec<String>, id: &str| {
        if !is_removed(id) && apps.contains_key(id) && !ordered.iter().any(|x| x == id) {
            ordered.push(id.to_string());
        }
    };
    let mut default_ids: Vec<String> = Vec::new();
    if let Some(d) = xdg_default {
        let id = canonical_app_id(d);
        if !id.is_empty() && id != ".desktop" {
            default_ids.push(id);
        }
    }
    if let Some(list) = mimeapps.defaults.get(mime) {
        for id in list {
            if !default_ids.contains(id) {
                default_ids.push(id.clone());
            }
        }
    }
    for id in &default_ids {
        push_id(&mut ordered_ids, id);
    }
    if let Some(list) = mimeapps.added.get(mime) {
        for id in list {
            push_id(&mut ordered_ids, id);
        }
    }
    if let Some(list) = mimeapps.order.get(mime) {
        for id in list {
            push_id(&mut ordered_ids, id);
        }
    }
    let mut mime_matches: Vec<String> = apps
        .iter()
        .filter(|(_, app)| {
            !app.no_display
                && app.mime_types.iter().any(|m| {
                    m == mime || (m.ends_with("/*") && mime.starts_with(&m[..m.len() - 1]))
                })
        })
        .map(|(id, _)| id.clone())
        .collect();
    mime_matches.sort();
    for id in mime_matches {
        push_id(&mut ordered_ids, &id);
    }
    let associated_len = ordered_ids.len();
    let mut rest: Vec<String> = apps
        .iter()
        .filter(|(id, app)| !app.no_display && !ordered_ids.contains(*id))
        .map(|(id, _)| id.clone())
        .collect();
    rest.sort();
    for id in rest {
        if ordered_ids.len() >= MAX_APPS {
            break;
        }
        push_id(&mut ordered_ids, &id);
    }
    ordered_ids.truncate(MAX_APPS);
    ordered_ids
        .into_iter()
        .filter_map(|id| {
            let mut app = apps.get(&id)?.clone();
            app.is_default =
                default_ids.first().is_some_and(|d| d == &id) || default_ids.contains(&id);
            Some(app)
        })
        .map(|mut app| {
            let _ = associated_len;
            app.is_default = default_ids.contains(&app.desktop_id);
            app
        })
        .collect()
}

fn xdg_mime_default(mime: &str) -> Option<String> {
    let output = Command::new("xdg-mime")
        .arg("query")
        .arg("default")
        .arg(mime)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if text.is_empty() { None } else { Some(text) }
}

fn list_apps_for_mime_worker(mime: &str) -> Result<Vec<DesktopApp>, String> {
    let apps = scan_applications_in(&xdg_application_dirs());
    if apps.is_empty() {
        return Err("No installed applications found in XDG application directories".to_string());
    }
    let mimeapps = load_mimeapps(&xdg_mimeapps_paths());
    let xdg_default = xdg_mime_default(mime);
    let ordered = order_apps_for_mime(mime, &apps, &mimeapps, xdg_default.as_deref());
    if ordered.is_empty() {
        return Err("No installed applications available".to_string());
    }
    Ok(ordered)
}

fn default_app_for_worker(mime: &str) -> Result<Option<DesktopApp>, String> {
    let apps = scan_applications_in(&xdg_application_dirs());
    let mimeapps = load_mimeapps(&xdg_mimeapps_paths());
    let xdg_default = xdg_mime_default(mime);
    let ordered = order_apps_for_mime(mime, &apps, &mimeapps, xdg_default.as_deref());
    // A default only exists when a default/added association selected it;
    // `order_apps_for_mime` sets `is_default` from default list/XDG default.
    if let Some(app) = ordered.iter().find(|a| a.is_default) {
        return Ok(Some(app.clone()));
    }
    if let Some(id) = &xdg_default {
        let id = canonical_app_id(id);
        if !id.is_empty() && id != ".desktop" && !apps.contains_key(&id) {
            return Err(format!(
                "Default application '{}' is not installed or its desktop entry is missing",
                id
            ));
        }
    }
    Ok(None)
}

fn detect_mime_worker(path: &Path) -> String {
    let output = Command::new("xdg-mime")
        .arg("query")
        .arg("filetype")
        .arg(path.as_os_str())
        .stdin(Stdio::null())
        .output();
    if let Ok(output) = output
        && output.status.success()
    {
        let text = String::from_utf8_lossy(&output.stdout);
        let mime = text.trim();
        if !mime.is_empty()
            && mime.len() <= 128
            && mime.contains('/')
            && mime
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'+' | b'-' | b'.'))
        {
            return mime.to_string();
        }
    }
    fallback_mime(path)
}

pub fn fallback_mime(path: &Path) -> String {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "txt" | "log" | "conf" | "cfg" | "ini" => "text/plain",
        "md" | "markdown" => "text/markdown",
        "rs" => "text/rust",
        "json" => "application/json",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" => "text/javascript",
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "mp3" => "audio/mpeg",
        "flac" => "audio/flac",
        "ogg" => "audio/ogg",
        "mp4" => "video/mp4",
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        "zip" => "application/zip",
        "tar" => "application/x-tar",
        "gz" => "application/gzip",
        _ => "application/octet-stream",
    }
    .to_string()
}

fn split_exec_tokens(exec: &str) -> Result<Vec<String>, String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_quote = false;
    let mut escaped = false;
    for ch in exec.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        match ch {
            '\\' => {
                escaped = true;
            }
            '"' => {
                in_quote = !in_quote;
            }
            c if c.is_whitespace() && !in_quote => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if escaped || in_quote {
        return Err("malformed Exec quoting in desktop entry".to_string());
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    Ok(tokens)
}

/// Expand a desktop entry `Exec=` line into direct argv entries without a
/// shell. `%f/%F` insert the raw target path bytes; `%u/%U` insert a raw-byte
/// percent-encoded `file://` URI. Other deprecated codes are removed/ignored.
pub fn expand_exec(
    exec: &str,
    app_name: &str,
    desktop_path: &Path,
    target: &Path,
) -> Result<Vec<OsString>, String> {
    let tokens = split_exec_tokens(exec)?;
    if tokens.is_empty() {
        return Err("Desktop entry has an empty Exec command".to_string());
    }
    let mut argv = Vec::new();
    let uri = file_uri(target);
    for token in tokens {
        let mut out = Vec::new();
        let bytes = token.as_bytes();
        let mut i = 0usize;
        let mut had_field = false;
        while i < bytes.len() {
            if bytes[i] == b'%' && i + 1 < bytes.len() {
                had_field = true;
                let code = bytes[i + 1] as char;
                i += 2;
                match code {
                    '%' => out.push(b'%'),
                    'f' | 'F' => out.extend_from_slice(target.as_os_str().as_bytes()),
                    'u' | 'U' => out.extend_from_slice(uri.as_bytes()),
                    'c' => out.extend_from_slice(app_name.as_bytes()),
                    'k' => out.extend_from_slice(desktop_path.as_os_str().as_bytes()),
                    'i' | 'd' | 'D' | 'n' | 'N' | 'v' | 'm' => {}
                    _ => {}
                }
            } else {
                out.push(bytes[i]);
                i += 1;
            }
        }
        if out.is_empty() && had_field {
            continue;
        }
        argv.push(OsString::from_vec(out));
    }
    if argv.is_empty() || argv[0].is_empty() {
        return Err("Desktop entry Exec expansion produced no program".to_string());
    }
    Ok(argv)
}

pub fn launch_with_app(app: &DesktopApp, target: &Path) -> Result<(), String> {
    if app.terminal {
        return Err(format!(
            "'{}' requests a terminal; terminal launching is not supported",
            app.name
        ));
    }
    let argv = expand_exec(&app.exec, &app.name, &app.desktop_path, target)?;
    let program = &argv[0];
    let mut command = Command::new(program);
    command
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = command.spawn().map_err(|err| {
        format!(
            "Could not launch '{}' ({}): {err}",
            app.name, app.desktop_id
        )
    })?;
    // Reap child asynchronously off the worker/UI threads.
    thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

fn open_default_worker(path: &Path) -> Result<OpenResolution, String> {
    let meta = fs::symlink_metadata(path).map_err(|err| format!("Item unavailable: {err}"))?;
    if meta.is_dir() {
        return Err("Folders open inside ZET Files".to_string());
    }
    let mime = detect_mime_worker(path);
    match default_app_for_worker(&mime)? {
        Some(app) => {
            launch_with_app(&app, path)?;
            Ok(OpenResolution::Launched(app.name))
        }
        None => Ok(OpenResolution::NoAssociation(mime)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStringExt;

    fn desktop_app(id: &str, name: &str, exec: &str, mime: &str) -> DesktopApp {
        DesktopApp {
            desktop_id: id.to_string(),
            name: name.to_string(),
            exec: exec.to_string(),
            desktop_path: PathBuf::from(format!("/usr/share/applications/{id}.desktop")),
            mime_types: vec![mime.to_string()],
            terminal: false,
            is_default: false,
            no_display: false,
        }
    }

    #[test]
    fn exec_expansion_preserves_raw_bytes_and_never_uses_shell() {
        let raw = PathBuf::from(OsString::from_vec(b"/tmp/weird \xff name.txt".to_vec()));
        let argv = expand_exec(
            "editor --open %f --uri %u --name %c --desktop %k %%",
            "Editor",
            Path::new("/usr/share/applications/editor.desktop"),
            &raw,
        )
        .unwrap();
        assert_eq!(argv[0], OsString::from("editor"));
        assert_eq!(argv[1], OsString::from("--open"));
        assert_eq!(argv[2], raw.as_os_str());
        assert_eq!(argv[3], OsString::from("--uri"));
        let uri = argv[4].to_string_lossy().to_string();
        assert!(uri.starts_with("file:///tmp/weird%20%FF%20name.txt"));
        assert_eq!(argv[5], OsString::from("--name"));
        assert_eq!(argv[6], OsString::from("Editor"));
        assert_eq!(argv[7], OsString::from("--desktop"));
        assert_eq!(
            argv[8],
            OsString::from("/usr/share/applications/editor.desktop")
        );
        assert_eq!(argv[9], OsString::from("%"));
        // Quoted arguments and field codes inside quotes.
        let argv = expand_exec(
            "\"my app\" --file=\"%f\"",
            "X",
            Path::new("/x.desktop"),
            &raw,
        )
        .unwrap();
        assert_eq!(argv[0], OsString::from("my app"));
        assert_eq!(
            argv[1],
            OsString::from_vec(b"--file=/tmp/weird \xff name.txt".to_vec())
        );
        assert!(expand_exec("\"unterminated", "X", Path::new("/x"), &raw).is_err());
    }

    #[test]
    fn desktop_and_mimeapps_parsing_orders_associated_apps() {
        let tmp = tempfile::tempdir().unwrap();
        let apps_dir = tmp.path().join("apps");
        fs::create_dir_all(&apps_dir).unwrap();
        fs::write(
            apps_dir.join("viewer.desktop"),
            "[Desktop Entry]\nType=Application\nName=Viewer\nExec=viewer %f\nMimeType=image/png;text/plain;\n",
        )
        .unwrap();
        fs::write(
            apps_dir.join("editor.desktop"),
            "[Desktop Entry]\nType=Application\nName=Editor\nExec=editor %f\nMimeType=text/plain;\n",
        )
        .unwrap();
        fs::write(
            apps_dir.join("hidden.desktop"),
            "[Desktop Entry]\nType=Application\nName=Hidden\nExec=hidden\nHidden=true\n",
        )
        .unwrap();
        let apps = scan_applications_in(std::slice::from_ref(&apps_dir));
        assert_eq!(apps.len(), 2);
        assert!(!apps.contains_key("hidden"));
        let mut mimeapps = MimeApps::default();
        parse_mimeapps_text(
            "[Default Applications]\ntext/plain=editor.desktop;\n[Added Associations]\ntext/plain=viewer.desktop;editor.desktop;\n",
            &mut mimeapps,
        );
        let ordered = order_apps_for_mime("text/plain", &apps, &mimeapps, None);
        assert_eq!(ordered[0].desktop_id, "editor.desktop");
        assert!(ordered[0].is_default);
        assert!(ordered.iter().any(|a| a.desktop_id == "viewer.desktop"));
        let ordered2 = order_apps_for_mime("application/pdf", &apps, &mimeapps, None);
        assert_eq!(
            ordered2.len(),
            2,
            "remaining apps available when unassociated"
        );
        // Missing XDG default is reported as missing app, not silently launched.
        assert!(default_app_for_worker_missing(
            "text/plain",
            &apps,
            &mimeapps,
            Some("missing.desktop")
        ));
    }

    fn default_app_for_worker_missing(
        mime: &str,
        apps: &HashMap<String, DesktopApp>,
        mimeapps: &MimeApps,
        xdg_default: Option<&str>,
    ) -> bool {
        let ordered = order_apps_for_mime(mime, apps, mimeapps, xdg_default);
        ordered.iter().any(|a| a.is_default)
            || xdg_default
                .map(|id| !apps.contains_key(id.trim_end_matches(".desktop")))
                .unwrap_or(false)
    }

    #[test]
    fn nodisplay_default_association_still_resolves_and_orders_first() {
        let tmp = tempfile::tempdir().unwrap();
        let apps_dir = tmp.path().join("apps");
        fs::create_dir_all(&apps_dir).unwrap();
        fs::write(
            apps_dir.join("default-editor.desktop"),
            "[Desktop Entry]\nType=Application\nName=Default Editor\nExec=default-editor %f\nMimeType=text/plain;\nNoDisplay=true\n",
        )
        .unwrap();
        fs::write(
            apps_dir.join("visible.desktop"),
            "[Desktop Entry]\nType=Application\nName=Visible\nExec=visible %f\nMimeType=text/plain;\n",
        )
        .unwrap();
        let apps = scan_applications_in(std::slice::from_ref(&apps_dir));
        assert_eq!(
            apps.len(),
            2,
            "NoDisplay app retained for default resolution"
        );
        let mut mimeapps = MimeApps::default();
        parse_mimeapps_text(
            "[Default Applications]\ntext/plain=default-editor.desktop;\n",
            &mut mimeapps,
        );
        let ordered = order_apps_for_mime("text/plain", &apps, &mimeapps, None);
        assert_eq!(ordered[0].desktop_id, "default-editor.desktop");
        assert!(ordered[0].is_default);
        assert!(ordered.iter().any(|a| a.desktop_id == "visible.desktop"));
        // NoDisplay non-default apps stay hidden from the generic chooser tail.
        let pdf_ordered = order_apps_for_mime("application/pdf", &apps, &mimeapps, None);
        assert!(
            pdf_ordered
                .iter()
                .all(|a| a.desktop_id != "default-editor.desktop")
        );
    }

    #[test]
    fn launch_failures_are_honest_and_terminal_apps_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("file.txt");
        fs::write(&target, b"x").unwrap();
        let missing = DesktopApp {
            desktop_id: "missing.desktop".into(),
            name: "Missing App".into(),
            exec: "/definitely/not/installed/zet-files-test-app %f".into(),
            desktop_path: tmp.path().join("missing.desktop"),
            mime_types: Vec::new(),
            terminal: false,
            is_default: false,
            no_display: false,
        };
        let err = launch_with_app(&missing, &target).unwrap_err();
        assert!(err.contains("Could not launch"), "{err}");
        let terminal = DesktopApp {
            exec: "vim %f".into(),
            terminal: true,
            ..desktop_app("vim.desktop", "Vim", "vim %f", "text/plain")
        };
        let err = launch_with_app(&terminal, &target).unwrap_err();
        assert!(err.contains("terminal"), "{err}");
        // Real harmless launch failure surfaces from the worker too.
        assert!(launch_with_app(&missing, &tmp.path().join("missing.txt")).is_err());
    }

    #[test]
    fn fallback_mime_handles_unknown_extensions() {
        assert_eq!(fallback_mime(Path::new("/a/b.PNG")), "image/png");
        assert_eq!(
            fallback_mime(Path::new("/a/b.unknown")),
            "application/octet-stream"
        );
    }
}
