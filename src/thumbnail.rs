//! Lazy bounded thumbnail worker and XDG disk cache.
//!
//! Decoding happens in the same constrained `zet-files --thumbnail-worker`
//! child process used by ZET Lens (resource limits, network-denying seccomp
//! and Landlock filesystem isolation: selected input only, trusted runtime
//! resources read/execute, private 0700 workspace writable).
//! The UI only receives decoded RGBA textures through a bounded channel.
//! Disk cache entries live under `$XDG_CACHE_HOME/zet-files/thumbnails` (or
//! `ZET_FILES_CACHE_DIR/thumbnails`) and are keyed by the source path plus
//! device/inode/size/mtime/ctime/mode metadata, so identity or metadata changes
//! automatically miss and regenerate instead of serving stale images.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Cursor, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::preview::{
    PrivateWorkDir, WorkerStageError, ensure_worker_sandbox, restrict_worker_filesystem,
    run_isolated_worker, terminate_worker_group, worker_image_pixels,
};
use crate::scene::ImageTexture;

pub const THUMBNAIL_MAX_DIM: u32 = 128;
pub const THUMBNAIL_MAX_FILES: usize = 512;
pub const THUMBNAIL_MAX_BYTES: u64 = 16 * 1024 * 1024;
pub const THUMBNAIL_COMMAND_QUEUE: usize = 32;
pub const THUMBNAIL_RESULT_QUEUE: usize = 64;
pub const THUMBNAIL_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Debug)]
pub struct ThumbnailReady {
    pub request_id: u64,
    pub dir_generation: u64,
    pub path: PathBuf,
    pub name: OsString,
    pub cache_key: String,
    pub image: Arc<ImageTexture>,
    pub from_cache: bool,
}

#[derive(Debug)]
pub enum ThumbnailEvent {
    Ready(ThumbnailReady),
    Failed {
        request_id: u64,
        dir_generation: u64,
        path: PathBuf,
        name: OsString,
        error: String,
    },
}

#[derive(Debug)]
enum ThumbnailCommand {
    Request {
        request_id: u64,
        dir_generation: u64,
        path: PathBuf,
        name: OsString,
        max_dim: u32,
        epoch: u64,
    },
}

pub struct ThumbnailClient {
    commands: SyncSender<ThumbnailCommand>,
    results: Receiver<ThumbnailEvent>,
    active_pid: Arc<AtomicU32>,
    cancel_epoch: Arc<AtomicU64>,
    wake_pending: Arc<AtomicBool>,
    _worker: JoinHandle<()>,
}

impl ThumbnailClient {
    pub fn spawn(wake: impl Fn() + Send + Sync + 'static, worker_bin: PathBuf) -> Self {
        let (cmd_tx, cmd_rx) = sync_channel::<ThumbnailCommand>(THUMBNAIL_COMMAND_QUEUE);
        let (res_tx, res_rx) = sync_channel::<ThumbnailEvent>(THUMBNAIL_RESULT_QUEUE);
        let active_pid = Arc::new(AtomicU32::new(0));
        let cancel_epoch = Arc::new(AtomicU64::new(0));
        let wake_pending = Arc::new(AtomicBool::new(false));
        let worker_pid = Arc::clone(&active_pid);
        let worker_epoch = Arc::clone(&cancel_epoch);
        let worker_wake = Arc::clone(&wake_pending);
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let worker_bin = worker_bin.clone();
        let worker = thread::Builder::new()
            .name("zet-files-thumbnails".to_string())
            .spawn(move || {
                while let Ok(ThumbnailCommand::Request {
                    request_id,
                    dir_generation,
                    path,
                    name,
                    max_dim,
                    epoch,
                }) = cmd_rx.recv()
                {
                    if worker_epoch.load(Ordering::Acquire) != epoch {
                        continue;
                    }
                    let result = generate_thumbnail(&worker_bin, &path, max_dim, &worker_pid);
                    if worker_epoch.load(Ordering::Acquire) != epoch {
                        continue;
                    }
                    let event = match result {
                        Ok((cache_key, image, from_cache)) => {
                            ThumbnailEvent::Ready(ThumbnailReady {
                                request_id,
                                dir_generation,
                                path,
                                name,
                                cache_key,
                                image,
                                from_cache,
                            })
                        }
                        Err(error) => ThumbnailEvent::Failed {
                            request_id,
                            dir_generation,
                            path,
                            name,
                            error,
                        },
                    };
                    if res_tx.send(event).is_ok() && !worker_wake.swap(true, Ordering::AcqRel) {
                        wake();
                    }
                }
            })
            .expect("spawn thumbnail worker");
        Self {
            commands: cmd_tx,
            results: res_rx,
            active_pid,
            cancel_epoch,
            wake_pending,
            _worker: worker,
        }
    }

    pub fn request(
        &self,
        request_id: u64,
        dir_generation: u64,
        path: PathBuf,
        name: OsString,
        max_dim: u32,
    ) -> Result<(), String> {
        let epoch = self.cancel_epoch.load(Ordering::Acquire);
        match self.commands.try_send(ThumbnailCommand::Request {
            request_id,
            dir_generation,
            path,
            name,
            max_dim: max_dim.clamp(32, 256),
            epoch,
        }) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => Err("Thumbnail queue is full".to_string()),
            Err(TrySendError::Disconnected(_)) => {
                Err("Thumbnail worker is unavailable".to_string())
            }
        }
    }

    /// Cancel queued/in-flight thumbnails (for example after navigation).
    pub fn cancel(&self) {
        self.cancel_epoch.fetch_add(1, Ordering::AcqRel);
        let pid = self.active_pid.swap(0, Ordering::AcqRel);
        terminate_worker_group(pid);
    }

    pub fn begin_drain(&self) {
        self.wake_pending.store(false, Ordering::Release);
    }

    pub fn try_recv(&self) -> Option<ThumbnailEvent> {
        self.results.try_recv().ok()
    }
}

impl Drop for ThumbnailClient {
    fn drop(&mut self) {
        self.cancel();
    }
}

pub fn thumbnail_cache_dir() -> PathBuf {
    let root = if let Some(dir) = std::env::var_os("ZET_FILES_CACHE_DIR")
        && !dir.is_empty()
    {
        PathBuf::from(dir)
    } else {
        let base = std::env::var_os("XDG_CACHE_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| crate::theme::home_dir().join(".cache"));
        base.join("zet-files")
    };
    root.join("thumbnails")
}

/// Deterministic content/metadata key for a source file. Includes raw path
/// bytes, file identity (device/inode), and content metadata (size, mtime,
/// ctime, mode) plus the requested size class.
pub fn thumbnail_cache_key(path: &Path, max_dim: u32) -> Result<String, String> {
    let meta =
        fs::symlink_metadata(path).map_err(|err| format!("Thumbnail source unavailable: {err}"))?;
    if !meta.file_type().is_file() {
        return Err("Only regular files have thumbnails".to_string());
    }
    let mut data = Vec::with_capacity(path.as_os_str().as_bytes().len() + 64);
    data.extend_from_slice(path.as_os_str().as_bytes());
    data.extend_from_slice(&meta.dev().to_le_bytes());
    data.extend_from_slice(&meta.ino().to_le_bytes());
    data.extend_from_slice(&meta.size().to_le_bytes());
    data.extend_from_slice(&meta.mtime().to_le_bytes());
    data.extend_from_slice(&meta.mtime_nsec().to_le_bytes());
    data.extend_from_slice(&meta.ctime().to_le_bytes());
    data.extend_from_slice(&meta.ctime_nsec().to_le_bytes());
    data.extend_from_slice(&meta.mode().to_le_bytes());
    data.extend_from_slice(&max_dim.to_le_bytes());
    Ok(hash128_hex(&data))
}

fn hash128_hex(data: &[u8]) -> String {
    fn fnv1a(data: &[u8], seed: u64) -> u64 {
        let mut hash = seed;
        for &byte in data {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash
    }
    let a = fnv1a(data, 0xcbf2_9ce4_8422_2325);
    let b = fnv1a(data, 0x9e37_79b9_7f4a_7c15);
    format!("{a:016x}{b:016x}")
}

fn generate_thumbnail(
    worker_bin: &Path,
    path: &Path,
    max_dim: u32,
    active_pid: &AtomicU32,
) -> Result<(String, Arc<ImageTexture>, bool), String> {
    let key = thumbnail_cache_key(path, max_dim)?;
    let cache_dir = thumbnail_cache_dir();
    let cache_path = cache_dir.join(format!("{key}.png"));
    if let Ok(bytes) = fs::read(&cache_path)
        && bytes.len() <= 2 * 1024 * 1024
        && let Ok(image) = decode_cached_thumbnail(&bytes, max_dim)
    {
        return Ok((key, Arc::new(image), true));
    }
    let work_dir = PrivateWorkDir::create("zet-files-thumbnail")?;
    let args = vec![
        OsString::from("--thumbnail-worker"),
        path.as_os_str().to_os_string(),
        OsString::from(max_dim.to_string()),
        work_dir.path().as_os_str().to_os_string(),
    ];
    let out = match run_isolated_worker(worker_bin, &args, None, active_pid, THUMBNAIL_TIMEOUT) {
        Ok(out) => out,
        Err(err) => {
            let _ = fs::remove_file(&cache_path);
            return Err(err);
        }
    };
    if out.len() < 8 {
        return Err("thumbnail worker returned no image".to_string());
    }
    let width = u32::from_be_bytes([out[0], out[1], out[2], out[3]]);
    let height = u32::from_be_bytes([out[4], out[5], out[6], out[7]]);
    let expected = width as usize * height as usize * 4;
    if width == 0
        || height == 0
        || width > max_dim * 2
        || height > max_dim * 2
        || out.len() != 8 + expected
    {
        return Err("thumbnail worker returned an invalid image payload".to_string());
    }
    let rgba = &out[8..];
    let texture = Arc::new(ImageTexture::new(width, height, rgba.to_vec()));
    // Best-effort bounded disk cache write; failure never blocks the preview.
    if let Err(err) = write_cache_png(&cache_dir, &cache_path, width, height, rgba) {
        log::debug!("thumbnail cache write skipped: {err}");
    } else {
        prune_cache(&cache_dir);
    }
    Ok((key, texture, false))
}

fn decode_cached_thumbnail(bytes: &[u8], max_dim: u32) -> Result<ImageTexture, String> {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(max_dim * 2);
    limits.max_image_height = Some(max_dim * 2);
    limits.max_alloc = Some(4 * 1024 * 1024);
    let mut reader = image::ImageReader::new(Cursor::new(bytes));
    reader.set_format(image::ImageFormat::Png);
    reader.limits(limits);
    let image = reader
        .decode()
        .map_err(|err| format!("cached thumbnail decode failed: {err}"))?
        .to_rgba8();
    Ok(ImageTexture::new(
        image.width(),
        image.height(),
        image.into_raw(),
    ))
}

fn write_cache_png(
    cache_dir: &Path,
    cache_path: &Path,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> io::Result<()> {
    fs::create_dir_all(cache_dir)?;
    let img = image::RgbaImage::from_raw(width, height, rgba.to_vec())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid RGBA length"))?;
    let tmp = cache_path.with_extension(format!("png.tmp-{}", std::process::id()));
    let file = fs::File::create(&tmp)?;
    let mut writer = io::BufWriter::new(file);
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut writer, image::ImageFormat::Png)
        .map_err(|err| io::Error::other(err.to_string()))?;
    writer.flush()?;
    drop(writer);
    fs::rename(&tmp, cache_path).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

fn prune_cache(cache_dir: &Path) {
    let Ok(read_dir) = fs::read_dir(cache_dir) else {
        return;
    };
    let mut entries: Vec<(PathBuf, u64, std::time::SystemTime)> = Vec::new();
    for entry in read_dir.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("png") {
            continue;
        }
        if let Ok(meta) = entry.metadata()
            && meta.is_file()
        {
            entries.push((
                path,
                meta.len(),
                meta.modified().unwrap_or(std::time::UNIX_EPOCH),
            ));
        }
    }
    let mut total_bytes: u64 = entries.iter().map(|(_, len, _)| *len).sum();
    if entries.len() <= THUMBNAIL_MAX_FILES && total_bytes <= THUMBNAIL_MAX_BYTES {
        return;
    }
    entries.sort_by_key(|(_, _, modified)| *modified);
    let mut count = entries.len();
    for (path, len, _) in entries {
        if count <= THUMBNAIL_MAX_FILES && total_bytes <= THUMBNAIL_MAX_BYTES {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            count = count.saturating_sub(1);
            total_bytes = total_bytes.saturating_sub(len);
        }
    }
}

/// Thumbnail worker entry point (runs in the constrained child process).
pub fn worker_main(path: &Path, max_dim: u32, work_dir: Option<&Path>) -> i32 {
    let max_dim = max_dim.clamp(16, 256);
    let result = (|| -> Result<Vec<u8>, String> {
        ensure_worker_sandbox()
            .map_err(|err| format!("Worker sandbox unavailable: {err}; thumbnail refused"))?;
        let owned_work_dir;
        let work_dir = match work_dir {
            Some(dir) => dir,
            None => {
                owned_work_dir = PrivateWorkDir::create("zet-files-thumbnail").map_err(|err| {
                    format!("Filesystem isolation unavailable: {err}; thumbnail refused")
                })?;
                owned_work_dir.path()
            }
        };
        restrict_worker_filesystem(path, work_dir).map_err(|err| match err {
            WorkerStageError::Isolation(msg) => msg,
            other => other.message(),
        })?;
        let (src_w, src_h, rgba) = worker_image_pixels(path, work_dir)?;
        let src = image::RgbaImage::from_raw(src_w, src_h, rgba)
            .ok_or_else(|| "Invalid rendered thumbnail pixels".to_string())?;
        let scale = (max_dim as f32 / src_w.max(src_h) as f32).min(1.0);
        let out_w = ((src_w as f32 * scale).round() as u32).clamp(1, max_dim);
        let out_h = ((src_h as f32 * scale).round() as u32).clamp(1, max_dim);
        let resized =
            image::imageops::resize(&src, out_w, out_h, image::imageops::FilterType::Triangle);
        let raw = resized.into_raw();
        let mut out = Vec::with_capacity(8 + raw.len());
        out.extend_from_slice(&out_w.to_be_bytes());
        out.extend_from_slice(&out_h.to_be_bytes());
        out.extend_from_slice(&raw);
        Ok(out)
    })();
    match result {
        Ok(bytes) => {
            if io::stdout().lock().write_all(&bytes).is_err() {
                eprintln!("thumbnail output write failed");
                return 1;
            }
            0
        }
        Err(err) => {
            eprintln!("{err}");
            1
        }
    }
}

/// The supported source extensions that can produce real thumbnails. Others
/// use safe fallback file icons.
pub fn is_thumbnail_candidate(name: &std::ffi::OsStr) -> bool {
    let Some(ext) = Path::new(name).extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let ext = ext.to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "bmp"
            | "ico"
            | "pnm"
            | "pbm"
            | "pgm"
            | "ppm"
            | "svg"
            | "pdf"
            | "mp4"
            | "m4v"
            | "mkv"
            | "webm"
            | "mov"
            | "avi"
    )
}

pub fn cache_entries(cache_dir: &Path) -> Result<HashMap<PathBuf, u64>, String> {
    let mut out = HashMap::new();
    let rd = fs::read_dir(cache_dir).map_err(|err| err.to_string())?;
    for entry in rd.flatten() {
        if let Ok(meta) = entry.metadata()
            && meta.is_file()
        {
            out.insert(entry.path(), meta.len());
        }
    }
    Ok(out)
}
