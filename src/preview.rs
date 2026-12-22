//! ZET Lens read-only preview subsystem.
//!
//! All parsing and decoding runs in a dedicated bounded worker thread that
//! spawns a constrained `zet-files --preview-worker` child process per
//! request. The child gets CPU/address-space/file-size descriptor limits,
//! `no_new_privs`, a seccomp filter that denies network socket syscalls, and
//! a kernel Landlock filesystem ruleset restricting reads to the exact selected
//! input file plus trusted runtime resources and writes to a private 0700
//! workspace (inherited by all decoder descendants). Failure to establish the
//! filesystem sandbox fails closed with an honest unsupported notice.
//! Previewed content is never executed; SVG parsing ignores external
//! resources, Markdown renders natively without HTML/scripts/links, and
//! external document/media decoders (`pdftoppm`, `ffprobe`/`ffmpeg`) are
//! optional, invoked with direct argv and `file`-only protocol whitelists.
//! Requests are cancellable and results are tagged with request ids so stale
//! responses are discarded by the caller.

use std::ffi::OsString;
use std::fs;
use std::io::{self, Cursor, Read};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::scene::ImageTexture;
use resvg::{tiny_skia, usvg};

pub const MAX_TEXT_BYTES: u64 = 2 * 1024 * 1024;
pub const MAX_MARKDOWN_BYTES: u64 = 2 * 1024 * 1024;
pub const MAX_IMAGE_FILE_BYTES: u64 = 96 * 1024 * 1024;
pub const MAX_PDF_FILE_BYTES: u64 = 128 * 1024 * 1024;
pub const MAX_MEDIA_FILE_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_IMAGE_PIXELS: u64 = 12_000_000;
pub const MAX_PREVIEW_DIMENSION: u32 = 2048;
pub const MAX_TEXT_LINES: usize = 4000;
pub const MAX_LINE_CHARS: usize = 1200;
pub const MAX_TEXT_SPANS: usize = 24_000;
pub const MAX_MARKDOWN_BLOCK_CHARS: usize = 4096;
pub const MAX_WIRE_HEADER_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_CHILD_OUTPUT_BYTES: usize = 80 * 1024 * 1024;
pub const PREVIEW_CHILD_TIMEOUT: Duration = Duration::from_secs(8);
pub const PREVIEW_CPU_SECONDS: u64 = 6;
pub const PREVIEW_ADDRESS_SPACE_BYTES: u64 = 1536 * 1024 * 1024;
pub const PREVIEW_FILE_SIZE_BYTES: u64 = 32 * 1024 * 1024;
pub const PREVIEW_OPEN_FILES: u64 = 64;
pub const PREVIEW_COMMAND_QUEUE: usize = 4;
pub const PREVIEW_RESULT_QUEUE: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyntaxClass {
    Plain,
    Keyword,
    String,
    Comment,
    Number,
    Type,
    Function,
    Heading,
    Emphasis,
    Code,
    Link,
    Quote,
    Marker,
    Operator,
    Tag,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyntaxSpan {
    pub text: String,
    pub class: SyntaxClass,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyntaxLine {
    pub number: usize,
    pub spans: Vec<SyntaxSpan>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MdBlockKind {
    Heading,
    Paragraph,
    ListItem,
    Code,
    Quote,
    Rule,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MdBlock {
    pub kind: MdBlockKind,
    pub level: Option<u8>,
    pub spans: Vec<SyntaxSpan>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Audio,
    Video,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaMetadata {
    pub format: String,
    pub duration_ms: Option<u64>,
    pub bit_rate: Option<u64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub audio_codec: Option<String>,
    pub video_codec: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PreviewImage {
    pub texture: Arc<ImageTexture>,
}

#[derive(Debug, Clone)]
pub enum PreviewData {
    Image {
        format: String,
        width: u32,
        height: u32,
        image: PreviewImage,
    },
    Text {
        language: String,
        lines: Vec<SyntaxLine>,
        truncated: bool,
        bytes: usize,
    },
    Markdown {
        blocks: Vec<MdBlock>,
        truncated: bool,
        bytes: usize,
    },
    Pdf {
        page: usize,
        page_count: usize,
        image: Option<PreviewImage>,
        width: Option<u32>,
        height: Option<u32>,
        note: Option<String>,
    },
    Media {
        kind: MediaKind,
        metadata: MediaMetadata,
        poster: Option<PreviewImage>,
        waveform: Vec<u8>,
        note: Option<String>,
    },
    Unsupported {
        reason: String,
        size: Option<u64>,
    },
}

impl PreviewData {
    pub fn kind_label(&self) -> &'static str {
        match self {
            PreviewData::Image { .. } => "Image",
            PreviewData::Text { language, .. } => {
                if language == "Plain text" {
                    "Text"
                } else {
                    "Source"
                }
            }
            PreviewData::Markdown { .. } => "Markdown",
            PreviewData::Pdf { .. } => "PDF",
            PreviewData::Media { kind, .. } => match kind {
                MediaKind::Audio => "Audio",
                MediaKind::Video => "Video",
            },
            PreviewData::Unsupported { .. } => "Unsupported",
        }
    }
}

#[derive(Debug)]
pub enum PreviewEvent {
    Loaded {
        request_id: u64,
        path: PathBuf,
        page: usize,
        result: Result<PreviewData, String>,
    },
}

#[derive(Debug)]
enum PreviewCommand {
    Request {
        request_id: u64,
        path: PathBuf,
        page: usize,
    },
}

pub struct PreviewClient {
    worker_bin: PathBuf,
    commands: SyncSender<PreviewCommand>,
    results: Receiver<PreviewEvent>,
    latest_request: Arc<AtomicU64>,
    active_pid: Arc<AtomicU32>,
    wake_pending: Arc<AtomicBool>,
    _worker: JoinHandle<()>,
}

impl PreviewClient {
    pub fn spawn(wake: impl Fn() + Send + Sync + 'static, worker_bin: PathBuf) -> Self {
        let (cmd_tx, cmd_rx) = sync_channel::<PreviewCommand>(PREVIEW_COMMAND_QUEUE);
        let (res_tx, res_rx) = sync_channel::<PreviewEvent>(PREVIEW_RESULT_QUEUE);
        let latest_request = Arc::new(AtomicU64::new(0));
        let active_pid = Arc::new(AtomicU32::new(0));
        let wake_pending = Arc::new(AtomicBool::new(false));
        let worker_latest = Arc::clone(&latest_request);
        let worker_active = Arc::clone(&active_pid);
        let worker_wake_pending = Arc::clone(&wake_pending);
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let thread_worker_bin = worker_bin.clone();
        let worker = thread::Builder::new()
            .name("zet-files-preview".to_string())
            .spawn(move || {
                while let Ok(PreviewCommand::Request {
                    request_id,
                    path,
                    page,
                }) = cmd_rx.recv()
                {
                    if worker_latest.load(Ordering::Acquire) != request_id {
                        continue;
                    }
                    let result = run_preview_child(
                        &thread_worker_bin,
                        &path,
                        page,
                        &worker_latest,
                        request_id,
                        &worker_active,
                    );
                    if worker_latest.load(Ordering::Acquire) != request_id {
                        continue;
                    }
                    if res_tx
                        .send(PreviewEvent::Loaded {
                            request_id,
                            path,
                            page,
                            result,
                        })
                        .is_ok()
                        && !worker_wake_pending.swap(true, Ordering::AcqRel)
                    {
                        wake();
                    }
                }
            })
            .expect("spawn preview worker");
        Self {
            worker_bin,
            commands: cmd_tx,
            results: res_rx,
            latest_request,
            active_pid,
            wake_pending,
            _worker: worker,
        }
    }

    pub fn worker_bin(&self) -> &Path {
        &self.worker_bin
    }

    pub fn request(&self, request_id: u64, path: PathBuf, page: usize) -> Result<(), String> {
        self.latest_request.store(request_id, Ordering::Release);
        let old_pid = self.active_pid.swap(0, Ordering::AcqRel);
        terminate_worker_group(old_pid);
        match self.commands.try_send(PreviewCommand::Request {
            request_id,
            path,
            page,
        }) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => Err("Preview worker is busy; try again".to_string()),
            Err(TrySendError::Disconnected(_)) => Err("Preview worker is unavailable".to_string()),
        }
    }

    pub fn cancel(&self) {
        self.latest_request.store(u64::MAX, Ordering::Release);
        let old_pid = self.active_pid.swap(0, Ordering::AcqRel);
        terminate_worker_group(old_pid);
    }

    pub fn begin_drain(&self) {
        self.wake_pending.store(false, Ordering::Release);
    }

    pub fn try_recv(&self) -> Option<PreviewEvent> {
        self.results.try_recv().ok()
    }
}

impl Drop for PreviewClient {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Terminate an isolated worker and any constrained decoder children it
/// spawned by signalling its process group, falling back to the worker pid.
pub(crate) fn terminate_worker_group(pid: u32) {
    if pid <= 1 {
        return;
    }
    unsafe {
        if libc::kill(-(pid as i32), libc::SIGKILL) != 0 {
            let _ = libc::kill(pid as i32, libc::SIGKILL);
        }
    }
}

/// RAII private work directory under the system temp dir (mode 0700).
/// Used by production clients for private temporary decoder output and
/// cleaned up after the child exits or is killed.
pub(crate) struct PrivateWorkDir {
    path: PathBuf,
}

impl PrivateWorkDir {
    pub(crate) fn create(prefix: &str) -> Result<Self, String> {
        Ok(Self {
            path: create_private_temp_dir(prefix)?,
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for PrivateWorkDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Error returned while preparing a constrained preview/thumbnail worker.
#[derive(Debug)]
pub(crate) enum WorkerStageError {
    Error(String),
    Isolation(String),
    TooLarge { size: u64, limit: u64 },
}

impl WorkerStageError {
    pub(crate) fn message(&self) -> String {
        match self {
            WorkerStageError::Error(msg) => msg.clone(),
            WorkerStageError::Isolation(msg) => msg.clone(),
            WorkerStageError::TooLarge { size, limit } => {
                format!("File is too large to preview safely ({size} bytes; limit {limit} bytes)")
            }
        }
    }
}

fn worker_max_bytes_for_ext(ext: &str) -> u64 {
    if is_image_ext(ext) {
        MAX_IMAGE_FILE_BYTES
    } else if ext == "pdf" {
        MAX_PDF_FILE_BYTES
    } else if is_media_ext(ext) {
        MAX_MEDIA_FILE_BYTES
    } else {
        MAX_TEXT_BYTES.max(MAX_MARKDOWN_BYTES)
    }
}

fn valid_private_work_dir(path: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(path)
        .map_err(|err| format!("private workspace unavailable: {err}"))?;
    if !meta.file_type().is_dir() {
        return Err("private workspace is not a directory".to_string());
    }
    let uid = unsafe { libc::geteuid() };
    if meta.uid() != uid {
        return Err("private workspace is not owned by the current user".to_string());
    }
    if meta.mode() & 0o077 != 0 {
        return Err("private workspace permissions are not owner-only".to_string());
    }
    Ok(())
}

/// Validate the selected regular input and establish kernel-enforced
/// filesystem isolation (Landlock) for this worker and all descendants.
/// The original selected input is opened O_PATH|O_NOFOLLOW and allowed
/// read-only; the private workspace is the only writable hierarchy; trusted
/// runtime directories/files are read-only/execute where required. Any
/// failure to establish the sandbox returns `Isolation` so callers fail
/// closed with an honest unsupported notice instead of decoding unrestricted.
pub(crate) fn restrict_worker_filesystem(
    input: &Path,
    work_dir: &Path,
) -> Result<(), WorkerStageError> {
    let meta = fs::symlink_metadata(input)
        .map_err(|err| WorkerStageError::Error(format!("Preview unavailable: {err}")))?;
    if !meta.file_type().is_file() {
        return Err(WorkerStageError::Error(
            "Only regular files can be previewed (symlinks and folders are not read)".to_string(),
        ));
    }
    valid_private_work_dir(work_dir).map_err(|err| {
        WorkerStageError::Isolation(format!(
            "Filesystem isolation unavailable: {err}; preview refused"
        ))
    })?;
    #[cfg(target_os = "linux")]
    {
        apply_landlock_sandbox(input, work_dir).map_err(|err| {
            WorkerStageError::Isolation(format!(
                "Filesystem isolation unavailable (Landlock): {err}; preview refused"
            ))
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (input, work_dir);
        Err(WorkerStageError::Isolation(
            "Filesystem isolation unavailable on this platform; preview refused".to_string(),
        ))
    }
}

/// Spawn a constrained child worker and collect its bounded stdout/stderr,
/// killing it on cancellation, timeout or output-limit overflow.
pub(crate) fn run_isolated_worker(
    worker_bin: &Path,
    args: &[OsString],
    latest_request: Option<(&AtomicU64, u64)>,
    active_pid: &AtomicU32,
    timeout: Duration,
) -> Result<Vec<u8>, String> {
    let mut cmd = Command::new(worker_bin);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .process_group(0);
    unsafe {
        cmd.pre_exec(|| {
            apply_preview_sandbox()?;
            Ok(())
        });
    }
    let mut child = cmd
        .spawn()
        .map_err(|err| format!("could not start preview worker: {err}"))?;
    let pid = child.id();
    active_pid.store(pid, Ordering::Release);
    if let Some((latest, request_id)) = latest_request
        && latest.load(Ordering::Acquire) != request_id
    {
        terminate_worker_group(pid);
        let _ = child.kill();
        let _ = child.wait();
        let _ = active_pid.compare_exchange(pid, 0, Ordering::AcqRel, Ordering::Acquire);
        return Err("preview cancelled".to_string());
    }
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let out_thread = thread::spawn(move || read_bounded_pipe(stdout, MAX_CHILD_OUTPUT_BYTES));
    let err_thread = thread::spawn(move || read_bounded_pipe(stderr, 16 * 1024));
    let started = Instant::now();
    let mut cancelled = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {}
            Err(err) => {
                terminate_worker_group(pid);
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_thread.join();
                let _ = err_thread.join();
                let _ = active_pid.compare_exchange(pid, 0, Ordering::AcqRel, Ordering::Acquire);
                return Err(format!("preview worker wait failed: {err}"));
            }
        }
        let stale = latest_request
            .is_some_and(|(latest, request_id)| latest.load(Ordering::Acquire) != request_id);
        if stale || started.elapsed() >= timeout {
            cancelled = stale;
            terminate_worker_group(pid);
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        thread::sleep(Duration::from_millis(5));
    };
    let _ = active_pid.compare_exchange(pid, 0, Ordering::AcqRel, Ordering::Acquire);
    let (out, out_overflow) = out_thread.join().unwrap_or_else(|_| (Vec::new(), true));
    let (err, _) = err_thread.join().unwrap_or_else(|_| (Vec::new(), true));
    if cancelled {
        return Err("preview cancelled".to_string());
    }
    let Some(status) = status else {
        return Err(format!(
            "preview worker timed out after {}s",
            timeout.as_secs()
        ));
    };
    if out_overflow {
        return Err("preview output exceeded the bounded worker limit".to_string());
    }
    if !status.success() {
        let msg = String::from_utf8_lossy(&err).trim().to_string();
        return Err(if msg.is_empty() {
            format!("preview worker exited with {status}")
        } else {
            msg
        });
    }
    Ok(out)
}

fn read_bounded_pipe<R: Read>(pipe: Option<R>, limit: usize) -> (Vec<u8>, bool) {
    let Some(mut pipe) = pipe else {
        return (Vec::new(), false);
    };
    let mut out = Vec::new();
    let mut overflow = false;
    let mut chunk = [0u8; 8192];
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if out.len() + n <= limit {
                    out.extend_from_slice(&chunk[..n]);
                } else {
                    overflow = true;
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => {
                overflow = true;
                break;
            }
        }
    }
    (out, overflow)
}

/// Apply resource limits, no_new_privs and a network-denying seccomp filter
/// to a preview child process. This runs in the child between fork and exec.
#[cfg(target_os = "linux")]
fn apply_preview_sandbox() -> io::Result<()> {
    unsafe {
        let cpu = libc::rlimit {
            rlim_cur: PREVIEW_CPU_SECONDS,
            rlim_max: PREVIEW_CPU_SECONDS,
        };
        if libc::setrlimit(libc::RLIMIT_CPU, &cpu) != 0 {
            return Err(io::Error::last_os_error());
        }
        let addr = libc::rlimit {
            rlim_cur: PREVIEW_ADDRESS_SPACE_BYTES,
            rlim_max: PREVIEW_ADDRESS_SPACE_BYTES,
        };
        if libc::setrlimit(libc::RLIMIT_AS, &addr) != 0 {
            return Err(io::Error::last_os_error());
        }
        let fsize = libc::rlimit {
            rlim_cur: PREVIEW_FILE_SIZE_BYTES,
            rlim_max: PREVIEW_FILE_SIZE_BYTES,
        };
        if libc::setrlimit(libc::RLIMIT_FSIZE, &fsize) != 0 {
            return Err(io::Error::last_os_error());
        }
        let nofile = libc::rlimit {
            rlim_cur: PREVIEW_OPEN_FILES,
            rlim_max: PREVIEW_OPEN_FILES,
        };
        if libc::setrlimit(libc::RLIMIT_NOFILE, &nofile) != 0 {
            return Err(io::Error::last_os_error());
        }
        let core = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        let _ = libc::setrlimit(libc::RLIMIT_CORE, &core);
        if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 {
            return Err(io::Error::last_os_error());
        }
        #[cfg(target_arch = "x86_64")]
        apply_seccomp_network_filter()?;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[cfg(target_arch = "x86_64")]
fn apply_seccomp_network_filter() -> io::Result<()> {
    const BPF_LD_W_ABS: u16 = 0x20;
    const BPF_JMP_JEQ_K: u16 = 0x15;
    const BPF_RET_K: u16 = 0x06;
    const SECCOMP_RET_ALLOW: u32 = 0x7fff_0000;
    const SECCOMP_RET_ERRNO_EPERM: u32 = 0x0005_0001;

    // Deny network socket creation/connect/listen/bind and send/receive.
    // socketpair remains available for local IPC; execve is allowed so the
    // worker can launch constrained document/media decoders.
    let denied: [u32; 10] = [
        libc::SYS_socket as u32,
        libc::SYS_connect as u32,
        libc::SYS_accept as u32,
        libc::SYS_accept4 as u32,
        libc::SYS_bind as u32,
        libc::SYS_listen as u32,
        libc::SYS_sendto as u32,
        libc::SYS_recvfrom as u32,
        libc::SYS_sendmsg as u32,
        libc::SYS_recvmsg as u32,
    ];
    let mut filter: Vec<libc::sock_filter> = Vec::with_capacity(denied.len() * 2 + 2);
    filter.push(libc::sock_filter {
        code: BPF_LD_W_ABS,
        jt: 0,
        jf: 0,
        k: 0, // seccomp_data.nr
    });
    for nr in denied {
        filter.push(libc::sock_filter {
            code: BPF_JMP_JEQ_K,
            jt: 0, // equal -> next instruction (deny)
            jf: 1, // not equal -> skip deny and try next filter
            k: nr,
        });
        filter.push(libc::sock_filter {
            code: BPF_RET_K,
            jt: 0,
            jf: 0,
            k: SECCOMP_RET_ERRNO_EPERM,
        });
    }
    filter.push(libc::sock_filter {
        code: BPF_RET_K,
        jt: 0,
        jf: 0,
        k: SECCOMP_RET_ALLOW,
    });
    let prog = libc::sock_fprog {
        len: filter.len() as u16,
        filter: filter.as_mut_ptr(),
    };
    let rc = unsafe {
        libc::prctl(
            libc::PR_SET_SECCOMP,
            libc::SECCOMP_MODE_FILTER,
            &prog as *const libc::sock_fprog,
            0,
            0,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
mod landlock {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};

    const SYS_LANDLOCK_CREATE_RULESET: libc::c_long = 444;
    const SYS_LANDLOCK_ADD_RULE: libc::c_long = 445;
    const SYS_LANDLOCK_RESTRICT_SELF: libc::c_long = 446;
    const LANDLOCK_CREATE_RULESET_VERSION: u32 = 1;
    const LANDLOCK_RULE_PATH_BENEATH: u32 = 1;

    const EXECUTE: u64 = 1 << 0;
    const WRITE_FILE: u64 = 1 << 1;
    const READ_FILE: u64 = 1 << 2;
    const READ_DIR: u64 = 1 << 3;
    const REMOVE_DIR: u64 = 1 << 4;
    const REMOVE_FILE: u64 = 1 << 5;
    const MAKE_DIR: u64 = 1 << 7;
    const MAKE_REG: u64 = 1 << 8;
    const MAKE_SYM: u64 = 1 << 12;
    const REFER: u64 = 1 << 13;
    const TRUNCATE: u64 = 1 << 14;

    #[repr(C)]
    struct RulesetAttr {
        handled_access_fs: u64,
    }

    #[repr(C, packed)]
    struct PathBeneathAttr {
        allowed_access: u64,
        parent_fd: i32,
    }

    static RESTRICTED: AtomicBool = AtomicBool::new(false);

    fn open_path(path: &Path, flags: i32) -> std::io::Result<i32> {
        let c = CString::new(path.as_os_str().as_bytes())
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "NUL in path"))?;
        let fd = unsafe { libc::open(c.as_ptr(), flags | libc::O_CLOEXEC, 0) };
        if fd < 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(fd)
        }
    }

    fn close_fd(fd: i32) {
        if fd >= 0 {
            unsafe {
                libc::close(fd);
            }
        }
    }

    fn add_rule(ruleset_fd: i32, path: &Path, access: u64, nofollow: bool) -> std::io::Result<()> {
        let mut flags = libc::O_PATH;
        if nofollow {
            flags |= libc::O_NOFOLLOW;
        }
        let parent_fd = open_path(path, flags)?;
        let attr = PathBeneathAttr {
            allowed_access: access,
            parent_fd,
        };
        let rc = unsafe {
            libc::syscall(
                SYS_LANDLOCK_ADD_RULE,
                ruleset_fd as libc::c_long,
                LANDLOCK_RULE_PATH_BENEATH as libc::c_long,
                std::ptr::addr_of!(attr) as *const libc::c_void,
                0u32 as libc::c_ulong,
            )
        };
        close_fd(parent_fd);
        if rc != 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    fn add_optional_dir(ruleset_fd: i32, path: &Path, access: u64) -> std::io::Result<()> {
        match add_rule(ruleset_fd, path, access, false) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err),
        }
    }

    fn add_optional_file(ruleset_fd: i32, path: &Path, access: u64) -> std::io::Result<()> {
        match add_rule(ruleset_fd, path, access, true) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err),
        }
    }

    pub(super) fn apply(input: &Path, work_dir: &Path) -> std::io::Result<()> {
        if RESTRICTED.load(Ordering::Acquire) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "filesystem sandbox already installed",
            ));
        }
        // Landlock requires no_new_privs. Production workers inherit it from
        // pre_exec; direct hidden worker invocation also gets it here.
        let prctl_rc = unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) };
        if prctl_rc != 0 {
            return Err(std::io::Error::last_os_error());
        }
        let abi = unsafe {
            libc::syscall(
                SYS_LANDLOCK_CREATE_RULESET,
                std::ptr::null::<libc::c_void>(),
                0usize as libc::c_long,
                LANDLOCK_CREATE_RULESET_VERSION as libc::c_long,
            )
        };
        if abi < 1 {
            let err = if abi < 0 {
                std::io::Error::last_os_error()
            } else {
                std::io::Error::new(std::io::ErrorKind::Unsupported, "Landlock ABI unavailable")
            };
            return Err(err);
        }
        let mut handled = EXECUTE
            | WRITE_FILE
            | READ_FILE
            | READ_DIR
            | REMOVE_DIR
            | REMOVE_FILE
            | MAKE_DIR
            | MAKE_REG
            | MAKE_SYM;
        if abi >= 2 {
            handled |= REFER;
        }
        if abi >= 3 {
            handled |= TRUNCATE;
        }
        let attr = RulesetAttr {
            handled_access_fs: handled,
        };
        let ruleset_fd = unsafe {
            libc::syscall(
                SYS_LANDLOCK_CREATE_RULESET,
                std::ptr::addr_of!(attr) as *const libc::c_void,
                std::mem::size_of::<RulesetAttr>() as libc::c_long,
                0u32 as libc::c_long,
            )
        } as i32;
        if ruleset_fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let result = (|| -> std::io::Result<()> {
            // Selected input: read-only, exact inode via O_PATH|O_NOFOLLOW.
            add_rule(ruleset_fd, input, READ_FILE, true)?;
            // Private workspace: the only writable hierarchy. No device,
            // socket, fifo or symlink creation is granted.
            let work_access = (READ_FILE
                | WRITE_FILE
                | READ_DIR
                | REMOVE_DIR
                | REMOVE_FILE
                | MAKE_DIR
                | MAKE_REG
                | REFER
                | TRUNCATE)
                & handled;
            add_rule(ruleset_fd, work_dir, work_access, true)?;
            // Trusted runtime resources required by the worker and optional
            // external decoders/dynamic loader/poppler fonts.
            let runtime_dirs = [
                "/usr/bin",
                "/bin",
                "/usr/local/bin",
                "/usr/lib",
                "/usr/lib64",
                "/lib",
                "/lib64",
                "/usr/local/lib",
                "/usr/share/fonts",
                "/usr/share/fontconfig",
                "/usr/share/poppler",
                "/etc/fonts",
                "/var/cache/fontconfig",
            ];
            let dir_access = (READ_FILE | READ_DIR | EXECUTE) & handled;
            for dir in runtime_dirs {
                add_optional_dir(ruleset_fd, Path::new(dir), dir_access)?;
            }
            let runtime_files = ["/etc/ld.so.cache", "/etc/ld.so.conf", "/proc/cpuinfo"];
            for file in runtime_files {
                add_optional_file(ruleset_fd, Path::new(file), READ_FILE)?;
            }
            add_optional_file(ruleset_fd, Path::new("/dev/null"), READ_FILE | WRITE_FILE)?;
            add_optional_file(ruleset_fd, Path::new("/dev/urandom"), READ_FILE)?;
            if let Ok(exe) = std::env::current_exe() {
                add_rule(ruleset_fd, &exe, (READ_FILE | EXECUTE) & handled, false)?;
            }
            let rc = unsafe {
                libc::syscall(
                    SYS_LANDLOCK_RESTRICT_SELF,
                    ruleset_fd as libc::c_long,
                    0u32 as libc::c_long,
                )
            };
            if rc != 0 {
                return Err(std::io::Error::last_os_error());
            }
            RESTRICTED.store(true, Ordering::Release);
            Ok(())
        })();
        close_fd(ruleset_fd);
        result
    }
}

#[cfg(target_os = "linux")]
fn apply_landlock_sandbox(input: &Path, work_dir: &Path) -> io::Result<()> {
    landlock::apply(input, work_dir)
}

#[cfg(not(target_os = "linux"))]
fn apply_landlock_sandbox(_input: &Path, _work_dir: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Landlock is only available on Linux",
    ))
}

#[cfg(not(target_os = "linux"))]
fn apply_preview_sandbox() -> io::Result<()> {
    Ok(())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct WireHeader {
    kind: String,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    language: Option<String>,
    #[serde(default)]
    image: Option<(u32, u32)>,
    #[serde(default)]
    page: Option<usize>,
    #[serde(default)]
    page_count: Option<usize>,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    lines: Vec<SyntaxLine>,
    #[serde(default)]
    blocks: Vec<MdBlock>,
    #[serde(default)]
    truncated: bool,
    #[serde(default)]
    bytes: usize,
    #[serde(default)]
    media_kind: Option<MediaKind>,
    #[serde(default)]
    media: Option<MediaMetadata>,
    #[serde(default)]
    waveform: Option<Vec<u8>>,
    #[serde(default)]
    size: Option<u64>,
}

fn write_wire(header: &WireHeader, image: Option<&[u8]>) -> Result<(), String> {
    let json = serde_json::to_vec(header).map_err(|err| format!("encode preview: {err}"))?;
    if json.len() > u32::MAX as usize {
        return Err("preview header too large".to_string());
    }
    let mut stdout = io::stdout().lock();
    use std::io::Write;
    stdout
        .write_all(&(json.len() as u32).to_be_bytes())
        .and_then(|_| stdout.write_all(&json))
        .map_err(|err| format!("write preview header: {err}"))?;
    if let Some(bytes) = image {
        stdout
            .write_all(bytes)
            .map_err(|err| format!("write preview image: {err}"))?;
    }
    stdout
        .flush()
        .map_err(|err| format!("flush preview: {err}"))
}

fn error_wire(message: impl Into<String>) -> WireHeader {
    WireHeader {
        kind: "error".to_string(),
        message: Some(message.into()),
        ..WireHeader::default()
    }
}

fn read_wire_from_output(bytes: &[u8]) -> Result<WireHeader, String> {
    if bytes.len() < 4 {
        return Err("preview worker returned no data".to_string());
    }
    let len = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if len > bytes.len().saturating_sub(4) || len > MAX_WIRE_HEADER_BYTES {
        return Err("malformed preview worker response".to_string());
    }
    let header: WireHeader = serde_json::from_slice(&bytes[4..4 + len])
        .map_err(|err| format!("decode preview response: {err}"))?;
    if header.kind == "error" {
        return Err(header
            .message
            .unwrap_or_else(|| "preview failed".to_string()));
    }
    Ok(header)
}

fn decode_preview_response(bytes: &[u8]) -> Result<PreviewData, String> {
    let header = read_wire_from_output(bytes)?;
    let json_len = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    let image_bytes = &bytes[4 + json_len..];
    let build_image = |dims: Option<(u32, u32)>,
                       data: &[u8]|
     -> Result<Option<PreviewImage>, String> {
        let Some((width, height)) = dims else {
            return Ok(None);
        };
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|v| v.checked_mul(4))
            .ok_or_else(|| "invalid preview dimensions".to_string())?;
        if width == 0 || height == 0 || width > 8192 || height > 8192 || data.len() != expected {
            return Err("preview worker returned an invalid image payload".to_string());
        }
        Ok(Some(PreviewImage {
            texture: Arc::new(ImageTexture::new(width, height, data.to_vec())),
        }))
    };
    match header.kind.as_str() {
        "image" => {
            let (width, height) = header
                .image
                .ok_or_else(|| "preview image dimensions missing".to_string())?;
            let image = build_image(Some((width, height)), image_bytes)?
                .ok_or_else(|| "preview image missing".to_string())?;
            Ok(PreviewData::Image {
                format: header.format.unwrap_or_else(|| "image".to_string()),
                width,
                height,
                image,
            })
        }
        "text" | "source" | "markdown" => {
            if !image_bytes.is_empty() {
                return Err("unexpected image bytes in text preview".to_string());
            }
            if header.kind == "markdown" {
                Ok(PreviewData::Markdown {
                    blocks: header.blocks,
                    truncated: header.truncated,
                    bytes: header.bytes,
                })
            } else {
                Ok(PreviewData::Text {
                    language: header.language.unwrap_or_else(|| "Plain text".to_string()),
                    lines: header.lines,
                    truncated: header.truncated,
                    bytes: header.bytes,
                })
            }
        }
        "pdf" => {
            let image = build_image(header.image, image_bytes)?;
            let (width, height) = header.image.unwrap_or((0, 0));
            Ok(PreviewData::Pdf {
                page: header.page.unwrap_or(1).max(1),
                page_count: header.page_count.unwrap_or(1).max(1),
                image,
                width: (width > 0).then_some(width),
                height: (height > 0).then_some(height),
                note: header.note,
            })
        }
        "media" => {
            let poster = build_image(header.image, image_bytes)?;
            Ok(PreviewData::Media {
                kind: header.media_kind.unwrap_or(MediaKind::Audio),
                metadata: header.media.unwrap_or_default(),
                poster,
                waveform: header.waveform.unwrap_or_default(),
                note: header.note,
            })
        }
        "unsupported" => Ok(PreviewData::Unsupported {
            reason: header
                .message
                .unwrap_or_else(|| "This file type is not supported in ZET Lens".to_string()),
            size: header.size,
        }),
        other => Err(format!("unknown preview response kind: {other}")),
    }
}

fn run_preview_child(
    worker_bin: &Path,
    path: &Path,
    page: usize,
    latest: &AtomicU64,
    request_id: u64,
    active_pid: &AtomicU32,
) -> Result<PreviewData, String> {
    let work_dir = PrivateWorkDir::create("zet-files-preview")?;
    let args: Vec<OsString> = vec![
        OsString::from("--preview-worker"),
        path.as_os_str().to_os_string(),
        OsString::from(page.max(1).to_string()),
        work_dir.path().as_os_str().to_os_string(),
    ];
    let out = run_isolated_worker(
        worker_bin,
        &args,
        Some((latest, request_id)),
        active_pid,
        PREVIEW_CHILD_TIMEOUT,
    )?;
    decode_preview_response(&out)
}

// ---------------------------------------------------------------------------
// Worker entry point (runs in the constrained child process)
// ---------------------------------------------------------------------------

pub fn worker_main(path: &Path, page: usize, work_dir: Option<&Path>) -> i32 {
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        worker_prepare_and_preview(path, page, work_dir)
    }));
    let header = match outcome {
        Ok(Ok((header, image))) => {
            if let Err(err) = write_wire(&header, image.as_deref()) {
                let _ = write_wire(&error_wire(err), None);
                return 1;
            }
            return 0;
        }
        Ok(Err(WorkerStageError::Isolation(msg))) => WireHeader {
            kind: "unsupported".to_string(),
            message: Some(msg),
            ..WireHeader::default()
        },
        Ok(Err(WorkerStageError::TooLarge { size, limit })) => WireHeader {
            kind: "unsupported".to_string(),
            message: Some(format!(
                "File is too large to preview safely ({size} bytes; limit {limit} bytes)"
            )),
            size: Some(size),
            ..WireHeader::default()
        },
        Ok(Err(WorkerStageError::Error(err))) => error_wire(err),
        Err(_) => error_wire("Preview parser rejected malformed input (internal parser guard)"),
    };
    let _ = write_wire(&header, None);
    0
}

pub(crate) fn ensure_worker_sandbox() -> Result<(), String> {
    let already_filtered = fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status.lines().find_map(|line| {
                line.strip_prefix("Seccomp_filters:")
                    .and_then(|v| v.trim().parse::<u32>().ok())
            })
        })
        .unwrap_or(0)
        > 0;
    if !already_filtered {
        apply_preview_sandbox()
            .map_err(|err| format!("Could not apply worker resource/network sandbox: {err}"))?;
    } else if unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) } != 0 {
        return Err(format!(
            "Could not apply no_new_privs: {}",
            io::Error::last_os_error()
        ));
    }
    Ok(())
}

fn worker_prepare_and_preview(
    path: &Path,
    page: usize,
    work_dir: Option<&Path>,
) -> Result<(WireHeader, Option<Vec<u8>>), WorkerStageError> {
    ensure_worker_sandbox().map_err(WorkerStageError::Isolation)?;
    let meta = fs::symlink_metadata(path)
        .map_err(|err| WorkerStageError::Error(format!("Preview unavailable: {err}")))?;
    if !meta.file_type().is_file() {
        return Err(WorkerStageError::Error(
            "Only regular files can be previewed (symlinks and folders are not read)".to_string(),
        ));
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let max_bytes = worker_max_bytes_for_ext(&ext);
    if meta.len() > max_bytes {
        return Err(WorkerStageError::TooLarge {
            size: meta.len(),
            limit: max_bytes,
        });
    }
    let owned_work_dir;
    let work_dir = match work_dir {
        Some(dir) => dir,
        None => {
            owned_work_dir =
                PrivateWorkDir::create("zet-files-preview").map_err(WorkerStageError::Isolation)?;
            owned_work_dir.path()
        }
    };
    restrict_worker_filesystem(path, work_dir)?;
    build_worker_preview(path, page, work_dir).map_err(WorkerStageError::Error)
}

fn build_worker_preview(
    path: &Path,
    page: usize,
    work_dir: &Path,
) -> Result<(WireHeader, Option<Vec<u8>>), String> {
    let meta = fs::symlink_metadata(path).map_err(|err| format!("Preview unavailable: {err}"))?;
    if !meta.file_type().is_file() {
        return Ok((
            error_wire("Only regular files can be previewed (symlinks and folders are not read)"),
            None,
        ));
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let max_bytes = worker_max_bytes_for_ext(&ext);
    if meta.len() > max_bytes {
        return Ok((
            WireHeader {
                kind: "unsupported".to_string(),
                message: Some(format!(
                    "File is too large to preview safely ({} bytes; limit {} bytes)",
                    meta.len(),
                    max_bytes
                )),
                size: Some(meta.len()),
                ..WireHeader::default()
            },
            None,
        ));
    }
    if is_image_ext(&ext) {
        return preview_image_file(path, &ext);
    }
    if ext == "pdf" {
        return preview_pdf_file(path, page, work_dir);
    }
    if is_media_ext(&ext) {
        return preview_media_file(path, &ext);
    }
    if ext == "md" || ext == "markdown" {
        let text = read_text_bounded(path, MAX_MARKDOWN_BYTES)?;
        let (blocks, truncated) = parse_markdown(&text);
        return Ok((
            WireHeader {
                kind: "markdown".to_string(),
                blocks,
                truncated,
                bytes: meta.len() as usize,
                ..WireHeader::default()
            },
            None,
        ));
    }
    if is_code_ext(&ext) {
        let text = read_text_bounded(path, MAX_TEXT_BYTES)?;
        let language = language_for_extension(&ext).to_string();
        let (lines, truncated) = highlight_lines(&text, &language);
        return Ok((
            WireHeader {
                kind: "source".to_string(),
                language: Some(language),
                lines,
                truncated,
                bytes: meta.len() as usize,
                ..WireHeader::default()
            },
            None,
        ));
    }
    // Unknown extension: treat valid UTF-8 text without NULs as plain text.
    let bytes = read_bytes_bounded(path, MAX_TEXT_BYTES)?;
    if bytes.iter().take(8192).any(|&b| b == 0) || std::str::from_utf8(&bytes).is_err() {
        return Ok((
            WireHeader {
                kind: "unsupported".to_string(),
                message: Some(
                    "Binary or unsupported file type is not previewed in ZET Lens".to_string(),
                ),
                size: Some(meta.len()),
                ..WireHeader::default()
            },
            None,
        ));
    }
    let text = String::from_utf8_lossy(&bytes);
    let (lines, truncated) = highlight_lines(&text, "Plain text");
    Ok((
        WireHeader {
            kind: "text".to_string(),
            language: Some("Plain text".to_string()),
            lines,
            truncated,
            bytes: meta.len() as usize,
            ..WireHeader::default()
        },
        None,
    ))
}

fn read_bytes_bounded(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let file = fs::File::open(path).map_err(|err| format!("Cannot open file: {err}"))?;
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|err| format!("Cannot read file: {err}"))?;
    if bytes.len() as u64 > limit {
        return Err(format!(
            "File exceeds the preview read limit of {limit} bytes"
        ));
    }
    Ok(bytes)
}

fn read_text_bounded(path: &Path, limit: u64) -> Result<String, String> {
    let bytes = read_bytes_bounded(path, limit)?;
    if bytes.iter().take(8192).any(|&b| b == 0) {
        return Err("Binary file contains NUL bytes and is not previewed as text".to_string());
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| "File is not valid UTF-8 text; cannot preview as text".to_string())?;
    Ok(text.strip_prefix('\u{feff}').unwrap_or(&text).to_string())
}

fn is_image_ext(ext: &str) -> bool {
    matches!(
        ext,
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
    )
}

fn is_media_ext(ext: &str) -> bool {
    matches!(
        ext,
        "wav"
            | "mp3"
            | "flac"
            | "ogg"
            | "oga"
            | "m4a"
            | "aac"
            | "opus"
            | "mp4"
            | "m4v"
            | "mkv"
            | "webm"
            | "mov"
            | "avi"
    )
}

fn is_code_ext(ext: &str) -> bool {
    matches!(
        ext,
        "rs" | "py"
            | "pyi"
            | "js"
            | "jsx"
            | "ts"
            | "tsx"
            | "json"
            | "toml"
            | "yaml"
            | "yml"
            | "sh"
            | "bash"
            | "zsh"
            | "fish"
            | "c"
            | "h"
            | "cc"
            | "cpp"
            | "cxx"
            | "hpp"
            | "go"
            | "rb"
            | "java"
            | "kt"
            | "kts"
            | "swift"
            | "lua"
            | "pl"
            | "php"
            | "sql"
            | "css"
            | "scss"
            | "html"
            | "htm"
            | "xml"
            | "ini"
            | "cfg"
            | "conf"
            | "log"
            | "csv"
            | "tsv"
            | "diff"
            | "patch"
            | "dockerfile"
    )
}

fn language_for_extension(ext: &str) -> &'static str {
    match ext {
        "rs" => "Rust",
        "py" | "pyi" => "Python",
        "js" | "jsx" | "mjs" | "cjs" => "JavaScript",
        "ts" | "tsx" => "TypeScript",
        "json" => "JSON",
        "toml" => "TOML",
        "yaml" | "yml" => "YAML",
        "sh" | "bash" | "zsh" | "fish" => "Shell",
        "c" | "h" => "C",
        "cc" | "cpp" | "cxx" | "hpp" => "C++",
        "go" => "Go",
        "rb" => "Ruby",
        "java" => "Java",
        "kt" | "kts" => "Kotlin",
        "swift" => "Swift",
        "lua" => "Lua",
        "pl" => "Perl",
        "php" => "PHP",
        "sql" => "SQL",
        "css" | "scss" => "CSS",
        "html" | "htm" => "HTML",
        "xml" => "XML",
        "ini" | "cfg" | "conf" => "Config",
        "md" | "markdown" => "Markdown",
        _ => "Plain text",
    }
}

fn preview_image_file(path: &Path, ext: &str) -> Result<(WireHeader, Option<Vec<u8>>), String> {
    let bytes = read_bytes_bounded(path, MAX_IMAGE_FILE_BYTES)?;
    let (width, height, rgba, format) = decode_image_bytes(&bytes, ext)?;
    let header = WireHeader {
        kind: "image".to_string(),
        format: Some(format),
        image: Some((width, height)),
        ..WireHeader::default()
    };
    Ok((header, Some(rgba)))
}

pub(crate) fn decode_image_bytes(
    bytes: &[u8],
    ext: &str,
) -> Result<(u32, u32, Vec<u8>, String), String> {
    if ext == "svg" {
        let options = usvg::Options {
            resources_dir: None,
            ..usvg::Options::default()
        };
        let resolvers = usvg::Resolvers::default();
        // `from_data_nested` ignores all external image hrefs/resources.
        let tree = usvg::Tree::from_data_nested(bytes, &options, &resolvers)
            .map_err(|err| format!("Malformed SVG preview: {err}"))?;
        let size = tree.size();
        let w = size.width();
        let h = size.height();
        if !(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0) {
            return Err("Malformed SVG preview (invalid dimensions)".to_string());
        }
        if (w as f64 * h as f64) > MAX_IMAGE_PIXELS as f64 || w > 8192.0 || h > 8192.0 {
            return Err("SVG preview exceeds the pixel limit".to_string());
        }
        let scale = (MAX_PREVIEW_DIMENSION as f32 / w.max(h)).min(1.0);
        let out_w = (w * scale).ceil().max(1.0) as u32;
        let out_h = (h * scale).ceil().max(1.0) as u32;
        let mut pixmap = tiny_skia::Pixmap::new(out_w, out_h)
            .ok_or_else(|| "SVG preview could not allocate a bounded pixmap".to_string())?;
        resvg::render(
            &tree,
            tiny_skia::Transform::from_scale(scale, scale),
            &mut pixmap.as_mut(),
        );
        let src = pixmap.data();
        let mut rgba = Vec::with_capacity((out_w * out_h * 4) as usize);
        for chunk in src.as_chunks::<4>().0 {
            let a = chunk[3] as u32;
            let un = |c: u8| {
                (c as u32 * 255 + a / 2)
                    .checked_div(a)
                    .unwrap_or(0)
                    .min(255) as u8
            };
            rgba.extend_from_slice(&[un(chunk[0]), un(chunk[1]), un(chunk[2]), chunk[3]]);
        }
        return Ok((out_w, out_h, rgba, "SVG".to_string()));
    }
    let format =
        image::guess_format(bytes).map_err(|err| format!("Malformed image preview: {err}"))?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(256 * 1024 * 1024);
    let mut reader = image::ImageReader::new(Cursor::new(bytes));
    reader.set_format(format);
    reader.limits(limits.clone());
    let (width, height) = reader
        .into_dimensions()
        .map_err(|err| format!("Malformed image dimensions: {err}"))?;
    if width == 0 || height == 0 || (width as u64).saturating_mul(height as u64) > MAX_IMAGE_PIXELS
    {
        return Err(format!(
            "Image exceeds the preview pixel limit ({width}×{height}; max {MAX_IMAGE_PIXELS} pixels)"
        ));
    }
    let mut reader = image::ImageReader::new(Cursor::new(bytes));
    reader.set_format(format);
    reader.limits(limits);
    let decoded = reader
        .decode()
        .map_err(|err| format!("Image decode failed: {err}"))?;
    let mut rgba_image = decoded.to_rgba8();
    let max_dim = rgba_image.width().max(rgba_image.height());
    if max_dim > MAX_PREVIEW_DIMENSION {
        let scale = MAX_PREVIEW_DIMENSION as f32 / max_dim as f32;
        let nw = ((rgba_image.width() as f32 * scale).round() as u32).max(1);
        let nh = ((rgba_image.height() as f32 * scale).round() as u32).max(1);
        rgba_image =
            image::imageops::resize(&rgba_image, nw, nh, image::imageops::FilterType::Triangle);
    }
    let format_label = format.extensions_str().first().copied().unwrap_or("image");
    let format_label = match format_label {
        "jpg" => "JPEG".to_string(),
        other => other.to_ascii_uppercase(),
    };
    let out_w = rgba_image.width();
    let out_h = rgba_image.height();
    Ok((out_w, out_h, rgba_image.into_raw(), format_label))
}

// ---------------------------------------------------------------------------
// Source highlighting
// ---------------------------------------------------------------------------

fn kind_for_language(language: &str) -> HighlightLang {
    match language {
        "Rust" => HighlightLang::Rust,
        "Python" => HighlightLang::Python,
        "JavaScript" | "TypeScript" => HighlightLang::Js,
        "JSON" | "TOML" | "YAML" | "Config" => HighlightLang::Config,
        "Shell" => HighlightLang::Shell,
        "C" | "C++" => HighlightLang::CFamily,
        "HTML" | "XML" => HighlightLang::Markup,
        "CSS" | "SCSS" => HighlightLang::Css,
        "SQL" => HighlightLang::Sql,
        _ => HighlightLang::Plain,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HighlightLang {
    Plain,
    Rust,
    Python,
    Js,
    Config,
    Shell,
    CFamily,
    Markup,
    Css,
    Sql,
}

fn highlight_lines(text: &str, language: &str) -> (Vec<SyntaxLine>, bool) {
    let lang = kind_for_language(language);
    let mut lines = Vec::new();
    let mut truncated = false;
    let mut in_block_comment = false;
    let mut span_total = 0usize;
    for (line_number, raw) in (1usize..).zip(text.lines()) {
        if lines.len() >= MAX_TEXT_LINES {
            truncated = true;
            break;
        }
        let mut line: String = raw.chars().take(MAX_LINE_CHARS).collect();
        if raw.chars().count() > MAX_LINE_CHARS {
            line.push('…');
            truncated = true;
        }
        let spans = highlight_line(&line, lang, &mut in_block_comment);
        if span_total + spans.len() > MAX_TEXT_SPANS {
            truncated = true;
            break;
        }
        span_total += spans.len();
        lines.push(SyntaxLine {
            number: line_number,
            spans,
        });
    }
    (lines, truncated)
}

fn push_span(spans: &mut Vec<SyntaxSpan>, text: &str, class: SyntaxClass) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut()
        && last.class == class
    {
        last.text.push_str(text);
        return;
    }
    spans.push(SyntaxSpan {
        text: text.to_string(),
        class,
    });
}

fn is_keyword(word: &str, lang: HighlightLang) -> bool {
    const RUST: &[&str] = &[
        "fn",
        "let",
        "mut",
        "pub",
        "use",
        "mod",
        "struct",
        "enum",
        "impl",
        "trait",
        "for",
        "in",
        "while",
        "loop",
        "if",
        "else",
        "match",
        "return",
        "break",
        "continue",
        "where",
        "async",
        "await",
        "const",
        "static",
        "type",
        "unsafe",
        "extern",
        "crate",
        "self",
        "Self",
        "trait",
        "true",
        "false",
        "fn",
        "move",
        "ref",
        "dyn",
        "as",
        "super",
        "macro_rules",
    ];
    const PYTHON: &[&str] = &[
        "def", "class", "import", "from", "as", "if", "elif", "else", "for", "while", "return",
        "yield", "in", "is", "not", "and", "or", "None", "True", "False", "try", "except",
        "finally", "with", "raise", "lambda", "pass", "break", "continue", "global", "nonlocal",
        "async", "await", "match", "case",
    ];
    const JS: &[&str] = &[
        "function",
        "const",
        "let",
        "var",
        "if",
        "else",
        "for",
        "while",
        "return",
        "class",
        "extends",
        "new",
        "this",
        "import",
        "export",
        "from",
        "as",
        "async",
        "await",
        "try",
        "catch",
        "finally",
        "throw",
        "typeof",
        "instanceof",
        "null",
        "undefined",
        "true",
        "false",
        "interface",
        "type",
        "enum",
        "public",
        "private",
        "readonly",
        "switch",
        "case",
        "break",
        "continue",
        "default",
        "yield",
        "static",
        "void",
        "never",
    ];
    const C_FAMILY: &[&str] = &[
        "fn",
        "fn",
        "int",
        "char",
        "void",
        "long",
        "short",
        "float",
        "double",
        "struct",
        "enum",
        "union",
        "typedef",
        "const",
        "static",
        "if",
        "else",
        "for",
        "while",
        "do",
        "switch",
        "case",
        "break",
        "continue",
        "return",
        "sizeof",
        "class",
        "public",
        "private",
        "protected",
        "template",
        "namespace",
        "using",
        "true",
        "false",
        "nullptr",
        "auto",
        "bool",
        "unsigned",
        "signed",
        "virtual",
        "override",
        "new",
        "delete",
        "try",
        "catch",
        "throw",
    ];
    const SHELL: &[&str] = &[
        "if", "then", "else", "elif", "fi", "for", "in", "do", "done", "while", "case", "esac",
        "function", "local", "export", "readonly", "return", "exit", "set", "unset", "true",
        "false",
    ];
    const SQL: &[&str] = &[
        "SELECT", "FROM", "WHERE", "INSERT", "INTO", "VALUES", "UPDATE", "DELETE", "CREATE",
        "TABLE", "ALTER", "DROP", "JOIN", "LEFT", "RIGHT", "INNER", "OUTER", "ON", "AS", "ORDER",
        "BY", "GROUP", "HAVING", "LIMIT", "OFFSET", "AND", "OR", "NOT", "NULL", "PRIMARY", "KEY",
        "INDEX", "VIEW", "DISTINCT", "UNION", "ALL",
    ];
    match lang {
        HighlightLang::Rust => RUST.contains(&word),
        HighlightLang::Python => PYTHON.contains(&word),
        HighlightLang::Js => JS.contains(&word),
        HighlightLang::CFamily => C_FAMILY.contains(&word),
        HighlightLang::Shell => SHELL.contains(&word),
        HighlightLang::Sql => SQL.contains(&word),
        HighlightLang::Config => matches!(word, "true" | "false" | "null"),
        HighlightLang::Plain | HighlightLang::Markup | HighlightLang::Css => false,
    }
}

fn highlight_line(line: &str, lang: HighlightLang, in_block_comment: &mut bool) -> Vec<SyntaxSpan> {
    if lang == HighlightLang::Plain || lang == HighlightLang::Markup || lang == HighlightLang::Css {
        let class = if lang == HighlightLang::Plain {
            SyntaxClass::Plain
        } else {
            SyntaxClass::Tag
        };
        return vec![SyntaxSpan {
            text: line.to_string(),
            class,
        }];
    }
    let bytes = line.as_bytes();
    let mut spans = Vec::new();
    let mut i = 0usize;
    let line_comment = match lang {
        HighlightLang::Python | HighlightLang::Shell | HighlightLang::Config => Some('#'),
        _ => Some('/'),
    };
    while i < bytes.len() {
        if *in_block_comment {
            if let Some(rel) = line[i..].find("*/") {
                push_span(&mut spans, &line[i..i + rel + 2], SyntaxClass::Comment);
                i += rel + 2;
                *in_block_comment = false;
            } else {
                push_span(&mut spans, &line[i..], SyntaxClass::Comment);
                break;
            }
            continue;
        }
        let rest = &line[i..];
        if line_comment == Some('/') && rest.starts_with("//") {
            push_span(&mut spans, rest, SyntaxClass::Comment);
            break;
        }
        if line_comment == Some('/') && rest.starts_with("/*") {
            *in_block_comment = true;
            continue;
        }
        if line_comment == Some('#') && rest.starts_with('#') {
            push_span(&mut spans, rest, SyntaxClass::Comment);
            break;
        }
        let ch = rest.chars().next().unwrap();
        if ch == '"'
            || ch == '\''
            || (ch == '`' && matches!(lang, HighlightLang::Js | HighlightLang::Shell))
        {
            let quote = ch;
            let mut end = i + ch.len_utf8();
            let mut escaped = false;
            for c in line[end..].chars() {
                end += c.len_utf8();
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == quote {
                    break;
                }
            }
            push_span(
                &mut spans,
                &line[i..end.min(line.len())],
                SyntaxClass::String,
            );
            i = end.min(line.len());
            continue;
        }
        if ch.is_ascii_digit() {
            let mut end = i + ch.len_utf8();
            for c in line[end..].chars() {
                if c.is_ascii_alphanumeric() || c == '.' || c == '_' {
                    end += c.len_utf8();
                } else {
                    break;
                }
            }
            push_span(&mut spans, &line[i..end], SyntaxClass::Number);
            i = end;
            continue;
        }
        if ch.is_alphabetic() || ch == '_' {
            let mut end = i + ch.len_utf8();
            for c in line[end..].chars() {
                if c.is_alphanumeric() || c == '_' {
                    end += c.len_utf8();
                } else {
                    break;
                }
            }
            let word = &line[i..end];
            let class = if is_keyword(word, lang) {
                SyntaxClass::Keyword
            } else if line[end..].trim_start().starts_with('(') {
                SyntaxClass::Function
            } else if word.chars().next().is_some_and(|c| c.is_uppercase())
                && matches!(
                    lang,
                    HighlightLang::Rust | HighlightLang::CFamily | HighlightLang::Js
                )
            {
                SyntaxClass::Type
            } else {
                SyntaxClass::Plain
            };
            push_span(&mut spans, word, class);
            i = end;
            continue;
        }
        let end = i + ch.len_utf8();
        push_span(&mut spans, &line[i..end], SyntaxClass::Operator);
        i = end;
    }
    if spans.is_empty() {
        spans.push(SyntaxSpan {
            text: String::new(),
            class: SyntaxClass::Plain,
        });
    }
    spans
}

// ---------------------------------------------------------------------------
// Markdown (safe native subset: no HTML execution, no network, no active links)
// ---------------------------------------------------------------------------

pub fn parse_markdown(text: &str) -> (Vec<MdBlock>, bool) {
    let mut blocks = Vec::new();
    let mut paragraph = Vec::new();
    let mut code_language = String::new();
    let mut in_code = false;
    let mut code_lines: Vec<String> = Vec::new();
    let mut truncated = false;
    let mut block_count = 0usize;
    let flush_paragraph = |paragraph: &mut Vec<String>, blocks: &mut Vec<MdBlock>| -> bool {
        if paragraph.is_empty() {
            return false;
        }
        let mut joined = paragraph.join(" ");
        paragraph.clear();
        let mut capped = false;
        if joined.chars().count() > MAX_MARKDOWN_BLOCK_CHARS {
            joined = joined.chars().take(MAX_MARKDOWN_BLOCK_CHARS).collect();
            capped = true;
        }
        let spans = parse_inline_markdown(&joined);
        if !spans.is_empty() {
            blocks.push(MdBlock {
                kind: MdBlockKind::Paragraph,
                level: None,
                spans,
            });
        }
        capped
    };
    for raw in text.lines() {
        if block_count >= MAX_TEXT_LINES {
            truncated = true;
            break;
        }
        let trimmed = raw.trim_end();
        if in_code {
            if trimmed.trim_start().starts_with("```") {
                let code = code_lines.join("\n");
                let language = code_language.clone();
                let lang = kind_for_language(&language);
                let mut spans = Vec::new();
                let mut in_comment = false;
                for (idx, line) in code.lines().take(MAX_TEXT_LINES).enumerate() {
                    if idx > 0 {
                        push_span(&mut spans, "\n", SyntaxClass::Code);
                    }
                    for span in highlight_line(
                        &line.chars().take(MAX_LINE_CHARS).collect::<String>(),
                        lang,
                        &mut in_comment,
                    ) {
                        push_span(&mut spans, &span.text, span.class);
                    }
                }
                blocks.push(MdBlock {
                    kind: MdBlockKind::Code,
                    level: Some(lang_code_level(&code_language)),
                    spans,
                });
                block_count += 1;
                code_lines.clear();
                in_code = false;
            } else if code_lines.len() < MAX_TEXT_LINES {
                let (line_text, capped) = cap_markdown_chars(raw);
                truncated |= capped;
                code_lines.push(line_text);
            } else {
                truncated = true;
            }
            continue;
        }
        if let Some(rest) = trimmed.trim_start().strip_prefix("```") {
            truncated |= flush_paragraph(&mut paragraph, &mut blocks);
            in_code = true;
            code_language = rest.trim().to_ascii_lowercase();
            continue;
        }
        let stripped = trimmed.trim_start();
        if stripped.is_empty() {
            truncated |= flush_paragraph(&mut paragraph, &mut blocks);
            continue;
        }
        if let Some((level, title)) = markdown_heading(stripped) {
            truncated |= flush_paragraph(&mut paragraph, &mut blocks);
            let (title_text, capped) = cap_markdown_chars(title);
            truncated |= capped;
            blocks.push(MdBlock {
                kind: MdBlockKind::Heading,
                level: Some(level),
                spans: parse_inline_markdown(&title_text),
            });
            block_count += 1;
            continue;
        }
        if stripped
            .chars()
            .all(|c| c == '-' || c == '*' || c == '_' || c == ' ')
            && stripped
                .chars()
                .filter(|&c| c == '-' || c == '*' || c == '_')
                .count()
                >= 3
        {
            truncated |= flush_paragraph(&mut paragraph, &mut blocks);
            blocks.push(MdBlock {
                kind: MdBlockKind::Rule,
                level: None,
                spans: Vec::new(),
            });
            block_count += 1;
            continue;
        }
        if let Some(quote) = stripped.strip_prefix('>') {
            truncated |= flush_paragraph(&mut paragraph, &mut blocks);
            let (quote_text, capped) = cap_markdown_chars(quote.trim_start());
            truncated |= capped;
            blocks.push(MdBlock {
                kind: MdBlockKind::Quote,
                level: None,
                spans: parse_inline_markdown(&quote_text),
            });
            block_count += 1;
            continue;
        }
        if let Some(item) = stripped
            .strip_prefix("- ")
            .or_else(|| stripped.strip_prefix("* "))
            .or_else(|| stripped.strip_prefix("+ "))
        {
            truncated |= flush_paragraph(&mut paragraph, &mut blocks);
            let (item_text, capped) = cap_markdown_chars(item);
            truncated |= capped;
            blocks.push(MdBlock {
                kind: MdBlockKind::ListItem,
                level: Some(0),
                spans: parse_inline_markdown(&item_text),
            });
            block_count += 1;
            continue;
        }
        if let Some((prefix, item)) = markdown_ordered_item(stripped) {
            truncated |= flush_paragraph(&mut paragraph, &mut blocks);
            let (item_text, capped) = cap_markdown_chars(item);
            truncated |= capped;
            let mut spans = vec![SyntaxSpan {
                text: prefix,
                class: SyntaxClass::Marker,
            }];
            spans.extend(parse_inline_markdown(&item_text));
            blocks.push(MdBlock {
                kind: MdBlockKind::ListItem,
                level: Some(1),
                spans,
            });
            block_count += 1;
            continue;
        }
        let (line_text, capped) = cap_markdown_chars(stripped);
        truncated |= capped;
        if paragraph.len() < MAX_TEXT_LINES {
            paragraph.push(line_text);
        } else {
            truncated = true;
        }
    }
    if in_code {
        // Unclosed code fence: render bounded code text honestly.
        let code = code_lines.join("\n");
        let lang = kind_for_language(&code_language);
        let mut spans = Vec::new();
        let mut in_comment = false;
        for (idx, line) in code.lines().take(MAX_TEXT_LINES).enumerate() {
            if idx > 0 {
                push_span(&mut spans, "\n", SyntaxClass::Code);
            }
            for span in highlight_line(line, lang, &mut in_comment) {
                push_span(&mut spans, &span.text, span.class);
            }
        }
        blocks.push(MdBlock {
            kind: MdBlockKind::Code,
            level: Some(lang_code_level(&code_language)),
            spans,
        });
    }
    truncated |= flush_paragraph(&mut paragraph, &mut blocks);
    if blocks.len() > MAX_TEXT_LINES {
        blocks.truncate(MAX_TEXT_LINES);
        truncated = true;
    }
    let mut span_total = 0usize;
    let mut keep = 0usize;
    for block in &blocks {
        if span_total + block.spans.len() > MAX_TEXT_SPANS {
            truncated = true;
            break;
        }
        span_total += block.spans.len();
        keep += 1;
    }
    blocks.truncate(keep);
    (blocks, truncated)
}

fn cap_markdown_chars(text: &str) -> (String, bool) {
    if text.chars().count() > MAX_MARKDOWN_BLOCK_CHARS {
        (text.chars().take(MAX_MARKDOWN_BLOCK_CHARS).collect(), true)
    } else {
        (text.to_string(), false)
    }
}

fn lang_code_level(language: &str) -> u8 {
    match language {
        "rust" | "rs" => 1,
        "python" | "py" => 2,
        "js" | "javascript" | "ts" | "typescript" => 3,
        "json" => 4,
        "sh" | "bash" | "shell" => 5,
        _ => 0,
    }
}

fn markdown_heading(line: &str) -> Option<(u8, &str)> {
    let hashes = line.chars().take_while(|&c| c == '#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = line[hashes..].strip_prefix(' ')?;
    Some((hashes as u8, rest.trim_end_matches('#').trim()))
}

fn markdown_ordered_item(line: &str) -> Option<(String, &str)> {
    let digits = line.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    let rest = &line[digits..];
    let rest = rest
        .strip_prefix(". ")
        .or_else(|| rest.strip_prefix(") "))?;
    Some((format!("{} ", &line[..digits]), rest))
}

fn parse_inline_markdown(text: &str) -> Vec<SyntaxSpan> {
    let mut spans = Vec::new();
    let mut rest = text;
    let mut plain = String::new();
    let flush = |plain: &mut String, spans: &mut Vec<SyntaxSpan>| {
        if !plain.is_empty() {
            spans.push(SyntaxSpan {
                text: std::mem::take(plain),
                class: SyntaxClass::Plain,
            });
        }
    };
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("**")
            && let Some(end) = after.find("**")
        {
            flush(&mut plain, &mut spans);
            spans.push(SyntaxSpan {
                text: after[..end].to_string(),
                class: SyntaxClass::Emphasis,
            });
            rest = &after[end + 2..];
            continue;
        }
        if let Some(after) = rest.strip_prefix('`')
            && let Some(end) = after.find('`')
        {
            flush(&mut plain, &mut spans);
            spans.push(SyntaxSpan {
                text: after[..end].to_string(),
                class: SyntaxClass::Code,
            });
            rest = &after[end + 1..];
            continue;
        }
        if let Some(after) = rest.strip_prefix('[')
            && let Some(close) = after.find("](")
            && let Some(end) = after[close + 2..].find(')')
        {
            flush(&mut plain, &mut spans);
            let label = &after[..close];
            // Links are displayed as inert label text only; no network or
            // external application action is attached.
            spans.push(SyntaxSpan {
                text: label.to_string(),
                class: SyntaxClass::Link,
            });
            rest = &after[close + 2 + end + 1..];
            continue;
        }
        if let Some(after) = rest.strip_prefix('*')
            && let Some(end) = after.find('*')
            && end > 0
        {
            flush(&mut plain, &mut spans);
            spans.push(SyntaxSpan {
                text: after[..end].to_string(),
                class: SyntaxClass::Emphasis,
            });
            rest = &after[end + 1..];
            continue;
        }
        let ch = rest.chars().next().unwrap();
        plain.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    flush(&mut plain, &mut spans);
    if spans.is_empty() {
        spans.push(SyntaxSpan {
            text: String::new(),
            class: SyntaxClass::Plain,
        });
    }
    spans
}

// ---------------------------------------------------------------------------
// PDF / media optional isolated decoders
// ---------------------------------------------------------------------------

fn find_program(name: &str) -> Option<PathBuf> {
    for dir in ["/usr/bin", "/bin", "/usr/local/bin"] {
        let candidate = Path::new(dir).join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn run_decoder_capture(
    program: &Path,
    args: &[OsString],
    timeout: Duration,
    max_out: usize,
) -> Result<Vec<u8>, String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_clear()
        .env("PATH", "/usr/bin:/bin");
    let mut child = cmd
        .spawn()
        .map_err(|err| format!("Could not start decoder {}: {err}", program.display()))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let out_thread = thread::spawn(move || read_bounded_pipe(stdout, max_out));
    let err_thread = thread::spawn(move || read_bounded_pipe(stderr, 16 * 1024));
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {}
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_thread.join();
                let _ = err_thread.join();
                return Err(format!("Decoder wait failed: {err}"));
            }
        }
        if started.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        thread::sleep(Duration::from_millis(10));
    };
    let (out, overflow) = out_thread.join().unwrap_or_else(|_| (Vec::new(), true));
    let (err, _) = err_thread.join().unwrap_or_else(|_| (Vec::new(), true));
    let Some(status) = status else {
        return Err("Preview decoder timed out".to_string());
    };
    if overflow {
        return Err("Preview decoder output exceeded the bounded limit".to_string());
    }
    if !status.success() {
        let msg = String::from_utf8_lossy(&err).trim().to_string();
        return Err(if msg.is_empty() {
            format!("Preview decoder failed ({status})")
        } else {
            msg
        });
    }
    Ok(out)
}

fn create_private_temp_dir(prefix: &str) -> Result<PathBuf, String> {
    static TEMP_COUNTER: AtomicU32 = AtomicU32::new(1);
    let base = std::env::temp_dir();
    for _ in 0..16 {
        let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        let name = format!("{prefix}-{}-{counter}-{nanos}", std::process::id());
        let dir = base.join(name);
        match fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => return Ok(dir),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(format!(
                    "Could not create private preview temp folder: {err}"
                ));
            }
        }
    }
    Err("Could not allocate a private preview temp folder".to_string())
}

fn preview_pdf_file(
    path: &Path,
    page: usize,
    work_dir: &Path,
) -> Result<(WireHeader, Option<Vec<u8>>), String> {
    let page = page.max(1);
    let Some(pdfinfo) = find_program("pdfinfo") else {
        return Ok((
            WireHeader {
                kind: "unsupported".to_string(),
                message: Some(
                    "PDF preview decoder unavailable (pdfinfo / poppler-utils is not installed)"
                        .to_string(),
                ),
                ..WireHeader::default()
            },
            None,
        ));
    };
    let info = run_decoder_capture(
        &pdfinfo,
        &[path.as_os_str().to_os_string()],
        Duration::from_secs(3),
        64 * 1024,
    )?;
    let info_text = String::from_utf8_lossy(&info);
    let page_count = info_text
        .lines()
        .find_map(|line| line.strip_prefix("Pages:"))
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(1)
        .clamp(1, 100_000);
    let page = page.min(page_count);
    let Some(pdftoppm) = find_program("pdftoppm") else {
        return Ok((
            WireHeader {
                kind: "unsupported".to_string(),
                message: Some(
                    "PDF preview decoder unavailable (pdftoppm / poppler-utils is not installed)"
                        .to_string(),
                ),
                ..WireHeader::default()
            },
            None,
        ));
    };
    let tmp_dir = work_dir.join(format!("pdf-{}", page));
    fs::create_dir(&tmp_dir)
        .map_err(|err| format!("Could not create private PDF output folder: {err}"))?;
    let tmp_base = tmp_dir.join("page");
    let args = vec![
        OsString::from("-png"),
        OsString::from("-f"),
        OsString::from(page.to_string()),
        OsString::from("-l"),
        OsString::from(page.to_string()),
        OsString::from("-singlefile"),
        OsString::from("-r"),
        OsString::from("110"),
        path.as_os_str().to_os_string(),
        tmp_base.as_os_str().to_os_string(),
    ];
    let result = run_decoder_capture(
        &pdftoppm,
        &args,
        Duration::from_secs(5),
        MAX_CHILD_OUTPUT_BYTES,
    );
    let png_path = tmp_base.with_extension("png");
    let bytes = result.and_then(|_| {
        fs::read(&png_path).map_err(|err| format!("PDF render output unavailable: {err}"))
    });
    let _ = fs::remove_dir_all(&tmp_dir);
    let bytes = bytes?;
    if bytes.len() > 32 * 1024 * 1024 {
        return Err("PDF page render exceeded the bounded size limit".to_string());
    }
    let (width, height, rgba, _) = decode_image_bytes(&bytes, "png")?;
    Ok((
        WireHeader {
            kind: "pdf".to_string(),
            image: Some((width, height)),
            page: Some(page),
            page_count: Some(page_count),
            ..WireHeader::default()
        },
        Some(rgba),
    ))
}

fn preview_media_file(path: &Path, ext: &str) -> Result<(WireHeader, Option<Vec<u8>>), String> {
    let kind = if matches!(ext, "mp4" | "m4v" | "mkv" | "webm" | "mov" | "avi") {
        MediaKind::Video
    } else {
        MediaKind::Audio
    };
    // WAV gets a pure-Rust bounded fallback so isolated audio previews work
    // without external codecs.
    if ext == "wav"
        && let Ok(result) = preview_wav_file(path)
    {
        return Ok(result);
    }
    let Some(ffprobe) = find_program("ffprobe") else {
        return Ok((
            WireHeader {
                kind: "unsupported".to_string(),
                message: Some(
                    "Media preview decoder unavailable (ffprobe/ffmpeg is not installed)"
                        .to_string(),
                ),
                ..WireHeader::default()
            },
            None,
        ));
    };
    let args = vec![
        OsString::from("-v"),
        OsString::from("error"),
        OsString::from("-protocol_whitelist"),
        OsString::from("file"),
        OsString::from("-print_format"),
        OsString::from("json"),
        OsString::from("-show_format"),
        OsString::from("-show_streams"),
        path.as_os_str().to_os_string(),
    ];
    let info = run_decoder_capture(&ffprobe, &args, Duration::from_secs(4), 128 * 1024)?;
    let value: serde_json::Value =
        serde_json::from_slice(&info).map_err(|err| format!("Malformed media metadata: {err}"))?;
    let mut metadata = MediaMetadata {
        format: value
            .pointer("/format/format_name")
            .and_then(|v| v.as_str())
            .unwrap_or(ext)
            .to_string(),
        duration_ms: value
            .pointer("/format/duration")
            .and_then(|v| v.as_str())
            .and_then(|v| v.parse::<f64>().ok())
            .map(|s| (s * 1000.0).max(0.0) as u64),
        bit_rate: value
            .pointer("/format/bit_rate")
            .and_then(|v| v.as_str())
            .and_then(|v| v.parse::<u64>().ok()),
        ..MediaMetadata::default()
    };
    if let Some(streams) = value.get("streams").and_then(|v| v.as_array()) {
        for stream in streams {
            let codec_type = stream.get("codec_type").and_then(|v| v.as_str());
            let codec = stream
                .get("codec_name")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            match codec_type {
                Some("audio") if metadata.audio_codec.is_none() => metadata.audio_codec = codec,
                Some("video") if metadata.video_codec.is_none() => {
                    metadata.video_codec = codec;
                    metadata.width = stream
                        .get("width")
                        .and_then(|v| v.as_u64())
                        .map(|v| v as u32);
                    metadata.height = stream
                        .get("height")
                        .and_then(|v| v.as_u64())
                        .map(|v| v as u32);
                }
                _ => {}
            }
        }
    }
    let mut waveform = Vec::new();
    let mut poster = None;
    let mut note = None;
    if let Some(ffmpeg) = find_program("ffmpeg") {
        if kind == MediaKind::Audio {
            let args = vec![
                OsString::from("-nostdin"),
                OsString::from("-v"),
                OsString::from("error"),
                OsString::from("-threads"),
                OsString::from("1"),
                OsString::from("-protocol_whitelist"),
                OsString::from("file"),
                OsString::from("-i"),
                path.as_os_str().to_os_string(),
                OsString::from("-t"),
                OsString::from("10"),
                OsString::from("-ac"),
                OsString::from("1"),
                OsString::from("-ar"),
                OsString::from("8000"),
                OsString::from("-f"),
                OsString::from("s16le"),
                OsString::from("-"),
            ];
            if let Ok(pcm) = run_decoder_capture(&ffmpeg, &args, Duration::from_secs(4), 512 * 1024)
            {
                waveform = waveform_from_pcm(&pcm, 256);
            } else {
                note = Some("Waveform could not be decoded within the bounded limit".to_string());
            }
        } else {
            let args = vec![
                OsString::from("-nostdin"),
                OsString::from("-v"),
                OsString::from("error"),
                OsString::from("-threads"),
                OsString::from("1"),
                OsString::from("-protocol_whitelist"),
                OsString::from("file"),
                OsString::from("-ss"),
                OsString::from("0"),
                OsString::from("-i"),
                path.as_os_str().to_os_string(),
                OsString::from("-frames:v"),
                OsString::from("1"),
                OsString::from("-f"),
                OsString::from("image2pipe"),
                OsString::from("-vcodec"),
                OsString::from("png"),
                OsString::from("-"),
            ];
            match run_decoder_capture(&ffmpeg, &args, Duration::from_secs(5), 8 * 1024 * 1024) {
                Ok(png) => match decode_image_bytes(&png, "png") {
                    Ok((w, h, rgba, _)) => poster = Some((w, h, rgba)),
                    Err(err) => note = Some(format!("Video poster decode failed: {err}")),
                },
                Err(_) => note = Some("Video poster could not be decoded".to_string()),
            }
        }
    } else {
        note = Some("ffmpeg not available; metadata only".to_string());
    }
    let mut header = WireHeader {
        kind: "media".to_string(),
        media_kind: Some(kind),
        media: Some(metadata),
        waveform: if waveform.is_empty() {
            None
        } else {
            Some(waveform)
        },
        note,
        ..WireHeader::default()
    };
    let image = if let Some((w, h, rgba)) = poster {
        header.image = Some((w, h));
        Some(rgba)
    } else {
        None
    };
    Ok((header, image))
}

fn waveform_from_pcm(pcm: &[u8], peaks: usize) -> Vec<u8> {
    if pcm.len() < 4 || peaks == 0 {
        return Vec::new();
    }
    let samples: Vec<i16> = pcm
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| i16::from_le_bytes(*c))
        .collect();
    let mut out = Vec::with_capacity(peaks);
    let per = (samples.len() / peaks).max(1);
    for bucket in 0..peaks {
        let start = bucket * per;
        if start >= samples.len() {
            out.push(0);
            continue;
        }
        let end = (start + per).min(samples.len());
        let peak = samples[start..end]
            .iter()
            .map(|s| s.unsigned_abs() as u32)
            .max()
            .unwrap_or(0);
        out.push((peak.min(32768) / 128) as u8);
    }
    out
}

fn preview_wav_file(path: &Path) -> Result<(WireHeader, Option<Vec<u8>>), String> {
    let bytes = read_bytes_bounded(path, 64 * 1024 * 1024)?;
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("Malformed WAV header".to_string());
    }
    let mut pos = 12usize;
    let mut fmt: Option<(u16, u16, u32, u16, u16)> = None;
    let mut data: Option<&[u8]> = None;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        let start = pos + 8;
        let end = start.checked_add(size).ok_or("Malformed WAV chunk size")?;
        if end > bytes.len() {
            return Err("Truncated WAV chunk".to_string());
        }
        if id == b"fmt " && size >= 16 {
            let audio_format = u16::from_le_bytes([bytes[start], bytes[start + 1]]);
            let channels = u16::from_le_bytes([bytes[start + 2], bytes[start + 3]]);
            let sample_rate = u32::from_le_bytes([
                bytes[start + 4],
                bytes[start + 5],
                bytes[start + 6],
                bytes[start + 7],
            ]);
            let byte_rate = u32::from_le_bytes([
                bytes[start + 8],
                bytes[start + 9],
                bytes[start + 10],
                bytes[start + 11],
            ]);
            let bits = u16::from_le_bytes([bytes[start + 14], bytes[start + 15]]);
            fmt = Some((audio_format, channels, sample_rate, byte_rate as u16, bits));
        } else if id == b"data" {
            data = Some(&bytes[start..end]);
        }
        pos = end + (size & 1);
    }
    let (audio_format, channels, sample_rate, _, bits) =
        fmt.ok_or_else(|| "WAV missing fmt chunk".to_string())?;
    let data = data.ok_or_else(|| "WAV missing data chunk".to_string())?;
    if audio_format != 1 || bits != 16 || channels == 0 || sample_rate == 0 {
        return Err("Unsupported WAV encoding for native preview".to_string());
    }
    let byte_rate = sample_rate as u64 * channels as u64 * 2;
    let duration_ms = (data.len() as u64 * 1000)
        .checked_div(byte_rate)
        .unwrap_or(0);
    let waveform = waveform_from_pcm(&data[..data.len().min(2 * 8000 * 10)], 256);
    Ok((
        WireHeader {
            kind: "media".to_string(),
            media_kind: Some(MediaKind::Audio),
            media: Some(MediaMetadata {
                format: "wav".to_string(),
                duration_ms: Some(duration_ms),
                bit_rate: Some(byte_rate * 8),
                width: None,
                height: None,
                audio_codec: Some("pcm_s16le".to_string()),
                video_codec: None,
            }),
            waveform: Some(waveform),
            note: None,
            ..WireHeader::default()
        },
        None,
    ))
}

/// Extract a rendered RGBA image from the preview pipeline (used by the
/// isolated thumbnail worker). Returns an honest error when the file type has
/// no image/poster renderer.
pub(crate) fn worker_image_pixels(
    path: &Path,
    work_dir: &Path,
) -> Result<(u32, u32, Vec<u8>), String> {
    let (header, image) = build_worker_preview(path, 1, work_dir)?;
    let (width, height) = header
        .image
        .ok_or_else(|| "No supported thumbnail renderer for this file type".to_string())?;
    let rgba = image.ok_or_else(|| "Thumbnail renderer returned no pixels".to_string())?;
    let expected = width as usize * height as usize * 4;
    if width == 0 || height == 0 || rgba.len() != expected {
        return Err("Thumbnail renderer returned invalid pixel dimensions".to_string());
    }
    Ok((width, height, rgba))
}

#[cfg(all(test, target_os = "linux"))]
mod sandbox_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    #[test]
    fn landlock_sandbox_enforces_filesystem_allowlist() {
        if std::env::var_os("ZF04_LANDLOCK_CHILD").is_some() {
            let allowed = PathBuf::from(std::env::var_os("ZF04_ALLOWED").unwrap());
            let secret = PathBuf::from(std::env::var_os("ZF04_SECRET").unwrap());
            let symlink = PathBuf::from(std::env::var_os("ZF04_SYMLINK").unwrap());
            let workdir = PathBuf::from(std::env::var_os("ZF04_WORKDIR").unwrap());
            let forbidden_write = PathBuf::from(std::env::var_os("ZF04_FORBIDDEN_WRITE").unwrap());
            restrict_worker_filesystem(&allowed, &workdir)
                .unwrap_or_else(|err| panic!("sandbox setup failed: {}", err.message()));
            assert_eq!(fs::read_to_string(&allowed).unwrap(), "selected-input");
            let secret_err = fs::read_to_string(&secret).unwrap_err();
            assert_eq!(
                secret_err.kind(),
                io::ErrorKind::PermissionDenied,
                "sibling/absolute read must be denied: {secret_err}"
            );
            let symlink_err = fs::read_to_string(&symlink).unwrap_err();
            assert_eq!(
                symlink_err.kind(),
                io::ErrorKind::PermissionDenied,
                "symlink-target read must be denied: {symlink_err}"
            );
            let out = workdir.join("allowed-output.txt");
            fs::write(&out, b"private-output").unwrap();
            assert_eq!(fs::read(&out).unwrap(), b"private-output");
            let write_err = fs::write(&forbidden_write, b"escape").unwrap_err();
            assert_eq!(
                write_err.kind(),
                io::ErrorKind::PermissionDenied,
                "write outside private workspace must be denied: {write_err}"
            );
            assert!(!forbidden_write.exists());
            // Absolute path to an unrelated local file is denied too.
            if Path::new("/etc/hostname").exists() {
                let err = fs::read_to_string("/etc/hostname").unwrap_err();
                assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
            }
            return;
        }

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let allowed = root.join("selected.txt");
        let secret = root.join("secret.txt");
        let symlink = root.join("link.txt");
        let workdir = root.join("work");
        let forbidden_write = root.join("outside-write.txt");
        fs::write(&allowed, b"selected-input").unwrap();
        fs::write(&secret, b"unrelated-secret").unwrap();
        std::os::unix::fs::symlink(&secret, &symlink).unwrap();
        fs::create_dir(&workdir).unwrap();
        fs::set_permissions(&workdir, fs::Permissions::from_mode(0o700)).unwrap();
        let exe = std::env::current_exe().unwrap();
        let output = Command::new(exe)
            .arg("--exact")
            .arg("preview::sandbox_tests::landlock_sandbox_enforces_filesystem_allowlist")
            .arg("--nocapture")
            .env("ZF04_LANDLOCK_CHILD", "1")
            .env("ZF04_ALLOWED", &allowed)
            .env("ZF04_SECRET", &secret)
            .env("ZF04_SYMLINK", &symlink)
            .env("ZF04_WORKDIR", &workdir)
            .env("ZF04_FORBIDDEN_WRITE", &forbidden_write)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "sandbox child failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
