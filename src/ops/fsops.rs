//! Low-level, no-follow filesystem primitives for the ZF-02 engine.
//!
//! Path arguments are absolute raw-byte paths chosen by the engine. Final
//! components are opened/stat'ed with no-follow semantics; symlinks are copied
//! as links and never traversed. Unsupported special file types are rejected
//! before any mutation.

use std::ffi::{CString, OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const COPY_BUF: usize = 1024 * 1024;
const RENAME_NOREPLACE: libc::c_uint = 1;
const RENAME_EXCHANGE: libc::c_uint = 2;
const AT_FDCWD: libc::c_int = libc::AT_FDCWD;
const AT_SYMLINK_NOFOLLOW: libc::c_int = libc::AT_SYMLINK_NOFOLLOW;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatInfo {
    pub dev: u64,
    pub ino: u64,
    pub mode: u32,
    pub nlink: u64,
    pub uid: u32,
    pub gid: u32,
    pub size: u64,
    pub blocks: u64,
    pub atime_sec: i64,
    pub atime_nsec: i64,
    pub mtime_sec: i64,
    pub mtime_nsec: i64,
    pub ctime_sec: i64,
    pub ctime_nsec: i64,
}

impl StatInfo {
    fn from_meta(meta: &fs::Metadata) -> Self {
        Self {
            dev: meta.dev(),
            ino: meta.ino(),
            mode: meta.mode(),
            nlink: meta.nlink(),
            uid: meta.uid(),
            gid: meta.gid(),
            size: meta.size(),
            blocks: meta.blocks(),
            atime_sec: meta.atime(),
            atime_nsec: meta.atime_nsec(),
            mtime_sec: meta.mtime(),
            mtime_nsec: meta.mtime_nsec(),
            ctime_sec: meta.ctime(),
            ctime_nsec: meta.ctime_nsec(),
        }
    }

    pub fn is_dir(&self) -> bool {
        self.mode & libc::S_IFMT == libc::S_IFDIR
    }
    pub fn is_regular(&self) -> bool {
        self.mode & libc::S_IFMT == libc::S_IFREG
    }
    pub fn is_symlink(&self) -> bool {
        self.mode & libc::S_IFMT == libc::S_IFLNK
    }
    pub fn kind_name(&self) -> &'static str {
        match self.mode & libc::S_IFMT {
            libc::S_IFREG => "file",
            libc::S_IFDIR => "folder",
            libc::S_IFLNK => "symlink",
            libc::S_IFIFO => "fifo",
            libc::S_IFSOCK => "socket",
            libc::S_IFCHR => "character device",
            libc::S_IFBLK => "block device",
            _ => "special file",
        }
    }
    /// Strong identity independent of metadata timestamps/size (used for
    /// revalidating the object exists at the same path).
    pub fn same_object(&self, other: &StatInfo) -> bool {
        self.dev == other.dev
            && self.ino == other.ino
            && (self.mode & libc::S_IFMT) == (other.mode & libc::S_IFMT)
    }
    /// Identity + data fingerprint (size/mtime) without ctime, which rename
    /// updates when an inode is moved during atomic replacement.
    pub fn same_content(&self, other: &StatInfo) -> bool {
        self.same_object(other)
            && self.size == other.size
            && self.mtime_sec == other.mtime_sec
            && self.mtime_nsec == other.mtime_nsec
    }
    /// Full source snapshot equality for regular files/symlinks before
    /// publishing or removing a source after a copy.
    pub fn unchanged(&self, other: &StatInfo) -> bool {
        self.same_object(other)
            && self.size == other.size
            && self.mtime_sec == other.mtime_sec
            && self.mtime_nsec == other.mtime_nsec
            && self.ctime_sec == other.ctime_sec
            && self.ctime_nsec == other.ctime_nsec
    }
}

pub fn lstat_info(path: &Path) -> io::Result<StatInfo> {
    let meta = fs::symlink_metadata(path)?;
    Ok(StatInfo::from_meta(&meta))
}

fn fstat_info(fd: RawFd) -> io::Result<StatInfo> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut st) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(StatInfo {
        dev: st.st_dev as u64,
        ino: st.st_ino as u64,
        mode: st.st_mode as u32,
        nlink: st.st_nlink as u64,
        uid: st.st_uid,
        gid: st.st_gid,
        size: st.st_size.max(0) as u64,
        blocks: st.st_blocks.max(0) as u64,
        atime_sec: st.st_atime as i64,
        atime_nsec: st.st_atime_nsec as i64,
        mtime_sec: st.st_mtime as i64,
        mtime_nsec: st.st_mtime_nsec as i64,
        ctime_sec: st.st_ctime as i64,
        ctime_nsec: st.st_ctime_nsec as i64,
    })
}

pub fn validate_new_name(name: &OsStr) -> Result<(), String> {
    let bytes = name.as_bytes();
    if bytes.is_empty() {
        return Err("Name cannot be empty".to_string());
    }
    if bytes == b"." || bytes == b".." {
        return Err("Name cannot be . or ..".to_string());
    }
    if bytes.contains(&b'/') {
        return Err("Name cannot contain /".to_string());
    }
    if bytes.contains(&0) {
        return Err("Name cannot contain NUL".to_string());
    }
    if bytes.len() > 255 {
        return Err("Name is too long (more than 255 bytes)".to_string());
    }
    Ok(())
}

pub fn lexical_absolute(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let mut out = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::RootDir => out.push("/"),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => out.push(part),
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        PathBuf::from("/")
    } else {
        out
    }
}

/// True when `candidate` is `ancestor` or lies inside it, checked both
/// lexically and (for existing directories) against canonical paths.
pub fn path_is_within(ancestor: &Path, candidate: &Path) -> bool {
    let anc = lexical_absolute(ancestor);
    let cand = lexical_absolute(candidate);
    if cand == anc || cand.starts_with(&anc) {
        return true;
    }
    if let Ok(anc_canon) = fs::canonicalize(&anc) {
        // Resolve the deepest existing ancestor of candidate without following
        // the candidate's own final component if it is a symlink.
        let mut probe = cand.as_path();
        let mut suffix: Vec<&OsStr> = Vec::new();
        loop {
            if let Ok(real) = fs::canonicalize(probe) {
                let mut resolved = real;
                for part in suffix.iter().rev() {
                    resolved.push(part);
                }
                return resolved == anc_canon || resolved.starts_with(&anc_canon);
            }
            let Some(name) = probe.file_name() else {
                break;
            };
            suffix.push(name);
            let Some(parent) = probe.parent() else {
                break;
            };
            probe = parent;
        }
    }
    false
}

pub fn unique_name(parent: &Path, name: &OsStr) -> OsString {
    if fs::symlink_metadata(parent.join(name)).is_err() {
        return name.to_os_string();
    }
    let bytes = name.as_bytes();
    let (stem, ext) = match bytes.iter().rposition(|&b| b == b'.') {
        Some(pos) if pos > 0 && pos + 1 < bytes.len() => (&bytes[..pos], &bytes[pos..]),
        _ => (bytes, &b""[..]),
    };
    for counter in 1u64..1_000_000 {
        let mut candidate = Vec::with_capacity(bytes.len() + 16);
        candidate.extend_from_slice(stem);
        candidate.extend_from_slice(format!(" ({counter})").as_bytes());
        candidate.extend_from_slice(ext);
        let os = OsString::from_vec(candidate);
        if fs::symlink_metadata(parent.join(&os)).is_err() {
            return os;
        }
    }
    let mut fallback = bytes.to_vec();
    fallback.extend_from_slice(format!(" ({})", now_nonce()).as_bytes());
    OsString::from_vec(fallback)
}

fn now_nonce() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
        ^ (std::process::id() as u64) << 32
}

fn temp_name(prefix: &str) -> OsString {
    let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    OsString::from(format!(
        ".zet-{prefix}-{}-{n}-{:x}",
        std::process::id(),
        now_nonce() & 0xffff_ffff
    ))
}

/// Create an exclusive staging directory/file/symlink in `parent`.
pub fn create_temp_dir(parent: &Path) -> io::Result<(PathBuf, OsString)> {
    for _ in 0..64 {
        let name = temp_name("staging-dir");
        let path = parent.join(&name);
        match fs::DirBuilder::new().mode(0o700).create(&path) {
            Ok(()) => return Ok((path, name)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate unique staging directory",
    ))
}

pub fn create_temp_file(parent: &Path, mode: u32) -> io::Result<(PathBuf, OsString, File)> {
    for _ in 0..64 {
        let name = temp_name("staging-file");
        let path = parent.join(&name);
        let file = OpenOptions::new()
            .write(true)
            .read(true)
            .create_new(true)
            .mode(mode)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path);
        match file {
            Ok(file) => return Ok((path, name, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate unique staging file",
    ))
}

pub fn create_temp_symlink(parent: &Path, target: &OsStr) -> io::Result<(PathBuf, OsString)> {
    for _ in 0..64 {
        let name = temp_name("staging-link");
        let path = parent.join(&name);
        match std::os::unix::fs::symlink(target, &path) {
            Ok(()) => return Ok((path, name)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate unique staging symlink",
    ))
}

/// Allocate a private staging directory. `prepare` runs under the planned
/// path before the directory is created so the caller can persist a durable
/// journal intent before any staging artifact exists.
pub fn create_temp_dir_with_prepare(
    parent: &Path,
    mut prepare: impl FnMut(&Path) -> Result<(), String>,
) -> Result<(PathBuf, OsString), String> {
    for _ in 0..64 {
        let name = temp_name("staging-dir");
        let path = parent.join(&name);
        prepare(&path)?;
        match fs::DirBuilder::new().mode(0o700).create(&path) {
            Ok(()) => return Ok((path, name)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err.to_string()),
        }
    }
    Err("could not allocate unique staging directory".to_string())
}

/// Allocate a private staging file. `prepare` runs under the planned path
/// before the file is created so the journal intent is durable before the
/// staging artifact or any data mutation exists.
pub fn create_temp_file_with_prepare(
    parent: &Path,
    mode: u32,
    mut prepare: impl FnMut(&Path) -> Result<(), String>,
) -> Result<(PathBuf, OsString, File), String> {
    for _ in 0..64 {
        let name = temp_name("staging-file");
        let path = parent.join(&name);
        prepare(&path)?;
        let file = OpenOptions::new()
            .write(true)
            .read(true)
            .create_new(true)
            .mode(mode)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path);
        match file {
            Ok(file) => return Ok((path, name, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err.to_string()),
        }
    }
    Err("could not allocate unique staging file".to_string())
}

/// Allocate a staging symlink after persisting the planned-path intent.
pub fn create_temp_symlink_with_prepare(
    parent: &Path,
    target: &OsStr,
    mut prepare: impl FnMut(&Path) -> Result<(), String>,
) -> Result<(PathBuf, OsString), String> {
    for _ in 0..64 {
        let name = temp_name("staging-link");
        let path = parent.join(&name);
        prepare(&path)?;
        match std::os::unix::fs::symlink(target, &path) {
            Ok(()) => return Ok((path, name)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err.to_string()),
        }
    }
    Err("could not allocate unique staging symlink".to_string())
}

fn cpath(path: &Path) -> io::Result<CString> {
    CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL byte"))
}

/// `renameat2` wrapper: flags 1 = RENAME_NOREPLACE, 2 = RENAME_EXCHANGE.
pub fn renameat2(src: &Path, dst: &Path, flags: u32) -> io::Result<()> {
    let a = cpath(src)?;
    let b = cpath(dst)?;
    let rc = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            AT_FDCWD,
            a.as_ptr(),
            AT_FDCWD,
            b.as_ptr(),
            flags as libc::c_uint,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn rename_noreplace_with<F>(src: &Path, dst: &Path, call: F) -> io::Result<()>
where
    F: FnOnce(&Path, &Path, u32) -> io::Result<()>,
{
    match call(src, dst, RENAME_NOREPLACE) {
        Ok(()) => Ok(()),
        Err(err)
            if err.raw_os_error().is_some_and(|code| {
                code == libc::ENOSYS || code == libc::ENOTSUP || code == libc::EOPNOTSUPP
            }) =>
        {
            // A check-then-rename fallback is racy and could overwrite a
            // concurrent destination. Fail closed instead.
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "atomic no-overwrite rename unavailable (renameat2 RENAME_NOREPLACE unsupported); refusing non-atomic publication",
            ))
        }
        Err(err) => Err(err),
    }
}

pub fn rename_noreplace(src: &Path, dst: &Path) -> io::Result<()> {
    rename_noreplace_with(src, dst, renameat2)
}

pub fn rename_exchange(a: &Path, b: &Path) -> io::Result<()> {
    renameat2(a, b, RENAME_EXCHANGE)
}

pub fn fsync_dir(dir: &Path) -> io::Result<()> {
    let file = File::open(dir)?;
    file.sync_all()
}

/// Remove our own staging path or an explicitly replaced old target. Never
/// follows symlinks.
pub fn remove_any(path: &Path) -> io::Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    if meta.file_type().is_dir() {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            remove_any(&entry.path())?;
        }
        fs::remove_dir(path)
    } else {
        fs::remove_file(path)
    }
}

/// Preserve supported metadata on a staged path. Notes record honest
/// limitations (owner or xattr not preserved) without failing the copy.
pub fn preserve_metadata(
    src_meta: &StatInfo,
    src_path: &Path,
    dst_path: &Path,
    is_symlink: bool,
    notes: &mut Vec<String>,
) {
    let dst_c = match cpath(dst_path) {
        Ok(c) => c,
        Err(_) => {
            notes.push("metadata not preserved: invalid staging path".to_string());
            return;
        }
    };
    // Ownership first (chown may clear setuid/setgid bits).
    let chown_rc = unsafe {
        libc::fchownat(
            AT_FDCWD,
            dst_c.as_ptr(),
            src_meta.uid,
            src_meta.gid,
            if is_symlink { AT_SYMLINK_NOFOLLOW } else { 0 },
        )
    };
    if chown_rc != 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() != Some(libc::EPERM) && err.raw_os_error() != Some(libc::EINVAL) {
            notes.push(format!("ownership not preserved: {err}"));
        } else {
            notes.push("ownership not preserved (permission denied)".to_string());
        }
    }
    if !is_symlink {
        let mode_rc =
            unsafe { libc::fchmodat(AT_FDCWD, dst_c.as_ptr(), src_meta.mode & 0o7777, 0) };
        if mode_rc != 0 {
            notes.push(format!(
                "permissions not preserved: {}",
                io::Error::last_os_error()
            ));
        }
    }
    let times = [
        libc::timespec {
            tv_sec: src_meta.atime_sec as libc::time_t,
            tv_nsec: src_meta.atime_nsec as libc::c_long,
        },
        libc::timespec {
            tv_sec: src_meta.mtime_sec as libc::time_t,
            tv_nsec: src_meta.mtime_nsec as libc::c_long,
        },
    ];
    let ut_rc = unsafe {
        libc::utimensat(
            AT_FDCWD,
            dst_c.as_ptr(),
            times.as_ptr(),
            if is_symlink { AT_SYMLINK_NOFOLLOW } else { 0 },
        )
    };
    if ut_rc != 0 {
        notes.push(format!(
            "timestamps not preserved: {}",
            io::Error::last_os_error()
        ));
    }
    // Extended attributes (best-effort, bounded).
    copy_xattrs(src_path, dst_path, is_symlink, notes);
}

fn copy_xattrs(src: &Path, dst: &Path, is_symlink: bool, notes: &mut Vec<String>) {
    let Ok(src_c) = cpath(src) else { return };
    let Ok(dst_c) = cpath(dst) else { return };
    let list_size = unsafe {
        if is_symlink {
            libc::llistxattr(src_c.as_ptr(), std::ptr::null_mut(), 0)
        } else {
            libc::listxattr(src_c.as_ptr(), std::ptr::null_mut(), 0)
        }
    };
    if list_size <= 0 {
        return;
    }
    let list_size = (list_size as usize).min(256 * 1024);
    let mut list = vec![0u8; list_size];
    let got = unsafe {
        if is_symlink {
            libc::llistxattr(
                src_c.as_ptr(),
                list.as_mut_ptr() as *mut libc::c_char,
                list.len(),
            )
        } else {
            libc::listxattr(
                src_c.as_ptr(),
                list.as_mut_ptr() as *mut libc::c_char,
                list.len(),
            )
        }
    };
    if got <= 0 {
        return;
    }
    let mut offset = 0usize;
    let mut copied = 0usize;
    while offset < got as usize {
        let rest = &list[offset..got as usize];
        let Some(end) = rest.iter().position(|&b| b == 0) else {
            break;
        };
        if end == 0 {
            offset += 1;
            continue;
        }
        let name_bytes = &rest[..end];
        offset += end + 1;
        if copied >= 128 {
            notes.push("extra extended attributes not preserved (limit reached)".to_string());
            break;
        }
        let Ok(attr_c) = CString::new(name_bytes.to_vec()) else {
            continue;
        };
        let size = unsafe {
            if is_symlink {
                libc::lgetxattr(src_c.as_ptr(), attr_c.as_ptr(), std::ptr::null_mut(), 0)
            } else {
                libc::getxattr(src_c.as_ptr(), attr_c.as_ptr(), std::ptr::null_mut(), 0)
            }
        };
        if !(0..=64 * 1024).contains(&size) {
            continue;
        }
        let mut value = vec![0u8; size as usize];
        let got_val = unsafe {
            if is_symlink {
                libc::lgetxattr(
                    src_c.as_ptr(),
                    attr_c.as_ptr(),
                    value.as_mut_ptr() as *mut libc::c_void,
                    value.len(),
                )
            } else {
                libc::getxattr(
                    src_c.as_ptr(),
                    attr_c.as_ptr(),
                    value.as_mut_ptr() as *mut libc::c_void,
                    value.len(),
                )
            }
        };
        if got_val != size {
            continue;
        }
        let set_rc = unsafe {
            if is_symlink {
                libc::lsetxattr(
                    dst_c.as_ptr(),
                    attr_c.as_ptr(),
                    value.as_ptr() as *const libc::c_void,
                    value.len(),
                    0,
                )
            } else {
                libc::setxattr(
                    dst_c.as_ptr(),
                    attr_c.as_ptr(),
                    value.as_ptr() as *const libc::c_void,
                    value.len(),
                    0,
                )
            }
        };
        if set_rc != 0 {
            let err = io::Error::last_os_error();
            let ignored = err.raw_os_error().is_some_and(|code| {
                code == libc::ENOTSUP
                    || code == libc::EOPNOTSUPP
                    || code == libc::EPERM
                    || code == libc::EACCES
            });
            if !ignored {
                notes.push(format!(
                    "extended attribute {} not preserved: {err}",
                    String::from_utf8_lossy(name_bytes)
                ));
            }
        } else {
            copied += 1;
        }
    }
}

#[derive(Debug, Default)]
pub struct FaultConfig {
    /// Test-only injected ENOSPC after writing this many bytes.
    pub write_fail_after: Option<u64>,
    /// Test-only per-chunk delay so cancellation timing is deterministic.
    pub chunk_delay: Option<std::time::Duration>,
}

#[derive(Debug, Clone)]
pub struct CopiedNode {
    pub path: PathBuf,
    pub stat: StatInfo,
}

#[derive(Debug)]
pub struct StagedCopy {
    pub temp: PathBuf,
    pub bytes: u64,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CopyCancelled;

/// Stage a complete copy of `source` into a sibling temp path in
/// `temp_parent`. Returns the staging path for atomic publication. On error
/// or cancellation the caller removes the staging artifact; source is never
/// mutated. `nodes` collects source snapshots for cross-filesystem move.
#[allow(clippy::too_many_arguments)]
pub fn stage_copy(
    source: &Path,
    temp_parent: &Path,
    tracker: &mut std::collections::HashMap<(u64, u64), PathBuf>,
    cancel: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(u64),
    total_bytes: u64,
    done_bytes: &mut u64,
    nodes: Option<&mut Vec<CopiedNode>>,
    faults: &FaultConfig,
    on_temp: &mut dyn FnMut(&Path) -> Result<(), String>,
) -> Result<StagedCopy, String> {
    let mut buffer = vec![0u8; COPY_BUF];
    let mut notes = Vec::new();
    let mut bytes = 0u64;
    let temp = stage_entry(
        source,
        temp_parent,
        tracker,
        cancel,
        progress,
        total_bytes,
        done_bytes,
        nodes,
        faults,
        on_temp,
        &mut buffer,
        &mut notes,
        &mut bytes,
    )?;
    Ok(StagedCopy { temp, bytes, notes })
}

#[allow(clippy::too_many_arguments)]
fn stage_entry(
    source: &Path,
    temp_parent: &Path,
    tracker: &mut std::collections::HashMap<(u64, u64), PathBuf>,
    cancel: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(u64),
    total_bytes: u64,
    done_bytes: &mut u64,
    mut nodes: Option<&mut Vec<CopiedNode>>,
    faults: &FaultConfig,
    on_temp: &mut dyn FnMut(&Path) -> Result<(), String>,
    buffer: &mut [u8],
    notes: &mut Vec<String>,
    file_bytes: &mut u64,
) -> Result<PathBuf, String> {
    if cancel() {
        return Err("cancelled".to_string());
    }
    let stat = lstat_info(source).map_err(|e| format!("source unavailable: {e}"))?;
    if let Some(nodes) = nodes.as_deref_mut() {
        nodes.push(CopiedNode {
            path: source.to_path_buf(),
            stat,
        });
    }
    match stat.mode & libc::S_IFMT {
        libc::S_IFREG => {
            // Preserve hardlinks among items in the same operation.
            if stat.nlink > 1
                && let Some(existing) = tracker.get(&(stat.dev, stat.ino)).cloned()
                && lstat_info(&existing).is_ok()
            {
                for _ in 0..64 {
                    let name = temp_name("staging-link");
                    let temp = temp_parent.join(&name);
                    on_temp(&temp)?;
                    match fs::hard_link(&existing, &temp) {
                        Ok(()) => {
                            *file_bytes = file_bytes.saturating_add(stat.size);
                            progress(stat.size);
                            *done_bytes = done_bytes.saturating_add(stat.size);
                            notes.push(format!(
                                "hardlink to {} preserved",
                                crate::fs::sanitize_os_str(
                                    existing.file_name().unwrap_or(existing.as_os_str())
                                )
                            ));
                            return Ok(temp);
                        }
                        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                        Err(_) => break,
                    }
                }
            }
            let (temp, _name, dest_file) =
                create_temp_file_with_prepare(temp_parent, 0o600, |path| on_temp(path))
                    .map_err(|e| format!("cannot create staging file: {e}"))?;
            match copy_regular_to_file(
                source,
                &stat,
                &dest_file,
                buffer,
                cancel,
                progress,
                total_bytes,
                done_bytes,
                faults,
            ) {
                Ok(copied) => {
                    drop(dest_file);
                    preserve_metadata(&stat, source, &temp, false, notes);
                    *file_bytes = file_bytes.saturating_add(copied);
                    // Recheck source after copy; changed source aborts item.
                    match lstat_info(source) {
                        Ok(after) if stat.unchanged(&after) => {}
                        _ => {
                            let _ = remove_any(&temp);
                            return Err("source changed while copying; destination not published"
                                .to_string());
                        }
                    }
                    tracker.insert((stat.dev, stat.ino), temp.clone());
                    Ok(temp)
                }
                Err(err) => {
                    drop(dest_file);
                    let _ = remove_any(&temp);
                    Err(err)
                }
            }
        }
        libc::S_IFDIR => {
            let (temp, _name) = create_temp_dir_with_prepare(temp_parent, |path| on_temp(path))
                .map_err(|e| format!("cannot create staging folder: {e}"))?;
            if let Err(err) = copy_dir_children(
                source,
                &stat,
                &temp,
                tracker,
                cancel,
                progress,
                total_bytes,
                done_bytes,
                nodes,
                faults,
                buffer,
                notes,
                file_bytes,
            ) {
                let _ = remove_any(&temp);
                return Err(err);
            }
            preserve_metadata(&stat, source, &temp, false, notes);
            match lstat_info(source) {
                Ok(after) if stat.unchanged(&after) => Ok(temp),
                _ => {
                    let _ = remove_any(&temp);
                    Err(
                        "source folder was replaced while copying; destination not published"
                            .to_string(),
                    )
                }
            }
        }
        libc::S_IFLNK => {
            let target = fs::read_link(source).map_err(|e| format!("read symlink: {e}"))?;
            let (temp, _name) =
                create_temp_symlink_with_prepare(temp_parent, target.as_os_str(), |path| {
                    on_temp(path)
                })
                .map_err(|e| format!("cannot create staging symlink: {e}"))?;
            preserve_metadata(&stat, source, &temp, true, notes);
            let still = fs::read_link(source).ok();
            if still.as_deref() != Some(target.as_path()) {
                let _ = remove_any(&temp);
                return Err("symlink source changed while copying".to_string());
            }
            Ok(temp)
        }
        _ => Err(format!(
            "unsupported special file type ({}) — not copied",
            stat.kind_name()
        )),
    }
}

#[allow(clippy::too_many_arguments)]
fn copy_dir_children(
    source_dir: &Path,
    source_stat: &StatInfo,
    temp_dir: &Path,
    tracker: &mut std::collections::HashMap<(u64, u64), PathBuf>,
    cancel: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(u64),
    total_bytes: u64,
    done_bytes: &mut u64,
    mut nodes: Option<&mut Vec<CopiedNode>>,
    faults: &FaultConfig,
    buffer: &mut [u8],
    notes: &mut Vec<String>,
    file_bytes: &mut u64,
) -> Result<(), String> {
    let read = fs::read_dir(source_dir).map_err(|e| format!("read source folder: {e}"))?;
    let mut children = Vec::new();
    for entry in read {
        let entry = entry.map_err(|e| format!("read source folder: {e}"))?;
        children.push(entry.file_name());
    }
    children.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    for name in children {
        if cancel() {
            return Err("cancelled".to_string());
        }
        let child_src = source_dir.join(&name);
        let child_dst = temp_dir.join(&name);
        let child_stat = match lstat_info(&child_src) {
            Ok(s) => s,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                notes.push(format!(
                    "{} disappeared during copy (not copied)",
                    crate::fs::sanitize_os_str(&name)
                ));
                continue;
            }
            Err(err) => return Err(format!("source entry unavailable: {err}")),
        };
        match child_stat.mode & libc::S_IFMT {
            libc::S_IFREG => {
                if child_stat.nlink > 1
                    && let Some(existing) = tracker.get(&(child_stat.dev, child_stat.ino)).cloned()
                    && lstat_info(&existing).is_ok()
                    && fs::hard_link(&existing, &child_dst).is_ok()
                {
                    if let Some(nodes) = nodes.as_deref_mut() {
                        nodes.push(CopiedNode {
                            path: child_src,
                            stat: child_stat,
                        });
                    }
                    *file_bytes = file_bytes.saturating_add(child_stat.size);
                    progress(child_stat.size);
                    *done_bytes = done_bytes.saturating_add(child_stat.size);
                    notes.push(format!(
                        "hardlink {} preserved",
                        crate::fs::sanitize_os_str(&name)
                    ));
                    continue;
                }
                let dest = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .custom_flags(libc::O_NOFOLLOW)
                    .open(&child_dst)
                    .map_err(|e| format!("cannot create staged file: {e}"))?;
                copy_regular_to_file(
                    &child_src,
                    &child_stat,
                    &dest,
                    buffer,
                    cancel,
                    progress,
                    total_bytes,
                    done_bytes,
                    faults,
                )
                .map_err(|e| {
                    if e == "cancelled" {
                        e
                    } else {
                        format!("copy {}: {e}", crate::fs::sanitize_os_str(&name))
                    }
                })?;
                drop(dest);
                preserve_metadata(&child_stat, &child_src, &child_dst, false, notes);
                match lstat_info(&child_src) {
                    Ok(after) if child_stat.unchanged(&after) => {}
                    _ => {
                        return Err(format!(
                            "source {} changed while copying; destination not published",
                            crate::fs::sanitize_os_str(&name)
                        ));
                    }
                }
                if let Some(nodes) = nodes.as_deref_mut() {
                    nodes.push(CopiedNode {
                        path: child_src.clone(),
                        stat: child_stat,
                    });
                }
                tracker.insert((child_stat.dev, child_stat.ino), child_dst.clone());
                *file_bytes = file_bytes.saturating_add(child_stat.size);
            }
            libc::S_IFDIR => {
                fs::DirBuilder::new()
                    .mode(0o700)
                    .create(&child_dst)
                    .map_err(|e| format!("cannot create staged folder: {e}"))?;
                if let Some(nodes) = nodes.as_deref_mut() {
                    nodes.push(CopiedNode {
                        path: child_src.clone(),
                        stat: child_stat,
                    });
                }
                copy_dir_children(
                    &child_src,
                    &child_stat,
                    &child_dst,
                    tracker,
                    cancel,
                    progress,
                    total_bytes,
                    done_bytes,
                    nodes.as_deref_mut(),
                    faults,
                    buffer,
                    notes,
                    file_bytes,
                )?;
                preserve_metadata(&child_stat, &child_src, &child_dst, false, notes);
            }
            libc::S_IFLNK => {
                let target = fs::read_link(&child_src).map_err(|e| {
                    format!("read symlink {}: {e}", crate::fs::sanitize_os_str(&name))
                })?;
                std::os::unix::fs::symlink(target, &child_dst).map_err(|e| {
                    format!("copy symlink {}: {e}", crate::fs::sanitize_os_str(&name))
                })?;
                preserve_metadata(&child_stat, &child_src, &child_dst, true, notes);
                if let Some(nodes) = nodes.as_deref_mut() {
                    nodes.push(CopiedNode {
                        path: child_src.clone(),
                        stat: child_stat,
                    });
                }
            }
            _ => {
                return Err(format!(
                    "unsupported special file ({}) inside source folder: {}",
                    child_stat.kind_name(),
                    crate::fs::sanitize_os_str(&name)
                ));
            }
        }
    }
    let _ = source_stat;
    let _ = total_bytes;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SparseCopyOutcome {
    Copied,
    Unsupported,
    Cancelled,
}

#[allow(clippy::too_many_arguments)]
fn copy_regular_to_file(
    source: &Path,
    expected: &StatInfo,
    dest: &File,
    buffer: &mut [u8],
    cancel: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(u64),
    total_bytes: u64,
    done_bytes: &mut u64,
    faults: &FaultConfig,
) -> Result<u64, String> {
    let _ = total_bytes;
    let src = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(source)
        .map_err(|e| format!("open source file: {e}"))?;
    let fd_stat = fstat_info(src.as_raw_fd()).map_err(|e| format!("stat source file: {e}"))?;
    if !expected.same_object(&fd_stat) || !expected.unchanged(&fd_stat) {
        return Err("source changed before reading".to_string());
    }
    let sparse_candidate = expected.size > 0 && expected.blocks.saturating_mul(512) < expected.size;
    let mut written_total = 0u64;
    let mut sparse_copy_used = false;
    if sparse_candidate {
        match copy_sparse(
            src.as_raw_fd(),
            dest.as_raw_fd(),
            expected.size,
            cancel,
            &mut |delta| progress(delta),
            faults,
            &mut written_total,
        )? {
            SparseCopyOutcome::Copied => {
                sparse_copy_used = true;
            }
            SparseCopyOutcome::Cancelled => return Err("cancelled".to_string()),
            SparseCopyOutcome::Unsupported => {
                if cancel() {
                    return Err("cancelled".to_string());
                }
                // Explicitly reset the destination before a regular fallback.
                dest.set_len(0)
                    .map_err(|e| format!("reset destination after sparse fallback: {e}"))?;
                written_total = 0;
            }
        }
    }
    if !sparse_copy_used {
        if cancel() {
            return Err("cancelled".to_string());
        }
        drop(src);
        let mut src = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(source)
            .map_err(|e| format!("open source file: {e}"))?;
        let mut dest_mut = dest;
        dest_mut
            .seek(SeekFrom::Start(0))
            .map_err(|e| format!("reset destination offset: {e}"))?;
        loop {
            if cancel() {
                return Err("cancelled".to_string());
            }
            let n = match src.read(buffer) {
                Ok(0) => break,
                Ok(n) => n,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(format!("read source: {err}")),
            };
            if let Some(limit) = faults.write_fail_after
                && written_total + n as u64 > limit
            {
                return Err("No space left on device (injected ENOSPC)".to_string());
            }
            dest_mut
                .write_all(&buffer[..n])
                .map_err(|e| format!("write destination: {e}"))?;
            if let Some(delay) = faults.chunk_delay {
                std::thread::sleep(delay);
            }
            written_total += n as u64;
            progress(n as u64);
            *done_bytes = done_bytes.saturating_add(n as u64);
        }
    }
    dest.set_len(expected.size)
        .map_err(|e| format!("set destination length: {e}"))?;
    if !sparse_copy_used && written_total != expected.size {
        if let Ok(after) = lstat_info(source)
            && !expected.unchanged(&after)
        {
            return Err("source changed while copying; destination not published".to_string());
        }
        return Err(format!(
            "short copy: wrote {written_total} of {} bytes",
            expected.size
        ));
    }
    Ok(expected.size)
}

fn copy_sparse(
    src_fd: RawFd,
    dst_fd: RawFd,
    size: u64,
    cancel: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(u64),
    faults: &FaultConfig,
    written_total: &mut u64,
) -> Result<SparseCopyOutcome, String> {
    if cancel() {
        return Ok(SparseCopyOutcome::Cancelled);
    }
    if unsafe { libc::ftruncate(dst_fd, size as libc::off_t) } != 0 {
        return Err(format!(
            "set sparse destination length: {}",
            io::Error::last_os_error()
        ));
    }
    let mut offset = 0i64;
    let end = size as i64;
    let mut buf = vec![0u8; COPY_BUF];
    while offset < end {
        if cancel() {
            return Ok(SparseCopyOutcome::Cancelled);
        }
        let data = unsafe { libc::lseek(src_fd, offset, libc::SEEK_DATA) };
        if data < 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ENXIO) {
                // Hole to EOF.
                let remain = (end - offset) as u64;
                if remain > 0 {
                    progress(remain);
                }
                return Ok(SparseCopyOutcome::Copied);
            }
            if err.raw_os_error().is_some_and(|code| {
                code == libc::ENOTSUP || code == libc::EINVAL || code == libc::EOPNOTSUPP
            }) {
                let _ = unsafe { libc::ftruncate(dst_fd, 0) };
                return Ok(SparseCopyOutcome::Unsupported);
            }
            return Err(format!("seek sparse source data: {err}"));
        }
        if data >= end {
            let remain = (end - offset) as u64;
            if remain > 0 {
                progress(remain);
            }
            return Ok(SparseCopyOutcome::Copied);
        }
        let hole = unsafe { libc::lseek(src_fd, data, libc::SEEK_HOLE) };
        let hole = if hole < 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error().is_some_and(|code| {
                code == libc::ENOTSUP || code == libc::EINVAL || code == libc::EOPNOTSUPP
            }) {
                let _ = unsafe { libc::ftruncate(dst_fd, 0) };
                return Ok(SparseCopyOutcome::Unsupported);
            }
            end
        } else {
            hole.min(end)
        };
        let gap = (data - offset) as u64;
        if gap > 0 {
            progress(gap);
        }
        if unsafe { libc::lseek(src_fd, data, libc::SEEK_SET) } < 0 {
            return Err(format!(
                "position sparse source: {}",
                io::Error::last_os_error()
            ));
        }
        let mut cur = data;
        while cur < hole {
            if cancel() {
                return Ok(SparseCopyOutcome::Cancelled);
            }
            let want = ((hole - cur) as usize).min(buf.len());
            let n = unsafe { libc::read(src_fd, buf.as_mut_ptr() as *mut libc::c_void, want) };
            if n < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(format!("read sparse source: {err}"));
            }
            if n == 0 {
                return Err(
                    "source changed while copying sparse file (unexpected end of data)".to_string(),
                );
            }
            let n = n as usize;
            if let Some(limit) = faults.write_fail_after
                && *written_total + n as u64 > limit
            {
                let _ = unsafe { libc::ftruncate(dst_fd, 0) };
                return Err("No space left on device (injected ENOSPC)".to_string());
            }
            let mut written = 0usize;
            while written < n {
                if cancel() {
                    return Ok(SparseCopyOutcome::Cancelled);
                }
                if unsafe { libc::lseek(dst_fd, cur + written as i64, libc::SEEK_SET) } < 0 {
                    return Err(format!(
                        "position sparse destination: {}",
                        io::Error::last_os_error()
                    ));
                }
                let w = unsafe {
                    libc::write(
                        dst_fd,
                        buf[written..n].as_ptr() as *const libc::c_void,
                        n - written,
                    )
                };
                if w < 0 {
                    let err = io::Error::last_os_error();
                    if err.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    return Err(format!("write sparse destination: {err}"));
                }
                if w == 0 {
                    return Err("write sparse destination made no progress".to_string());
                }
                written += w as usize;
            }
            if let Some(delay) = faults.chunk_delay {
                std::thread::sleep(delay);
            }
            cur += n as i64;
            *written_total += n as u64;
            progress(n as u64);
        }
        let hole_gap = (hole - cur) as u64;
        if hole_gap > 0 {
            progress(hole_gap);
        }
        offset = hole;
    }
    Ok(SparseCopyOutcome::Copied)
}

/// Verify all copied source snapshots are unchanged and remove them in
/// post-order. Used only for cross-filesystem moves after destination
/// publication + durability. Never follows symlinks.
pub fn verify_and_remove_source_nodes(nodes: &[CopiedNode]) -> Result<(), String> {
    verify_and_remove_source_nodes_with_hook(nodes, |_| {})
}

/// Same as [`verify_and_remove_source_nodes`] with a test-only seam invoked
/// immediately before each node's revalidation/removal.
#[doc(hidden)]
pub fn verify_and_remove_source_nodes_with_hook(
    nodes: &[CopiedNode],
    mut before_remove: impl FnMut(&Path),
) -> Result<(), String> {
    // Full pre-verification so external changes abort before deleting anything.
    for node in nodes {
        match lstat_info(&node.path) {
            Ok(cur) if node.stat.unchanged(&cur) => {}
            Ok(_) => {
                return Err(format!(
                    "source changed after destination publish; source preserved: {}",
                    crate::fs::sanitize_os_str(node.path.as_os_str())
                ));
            }
            Err(err) => {
                return Err(format!(
                    "source unavailable before removal; source not removed ({}): {err}",
                    crate::fs::sanitize_os_str(node.path.as_os_str())
                ));
            }
        }
    }
    let mut ordered: Vec<&CopiedNode> = nodes.iter().collect();
    ordered.sort_by(|a, b| {
        b.path
            .components()
            .count()
            .cmp(&a.path.components().count())
            .then_with(|| b.path.cmp(&a.path))
    });
    let mut removed_links: std::collections::HashMap<(u64, u64), u64> =
        std::collections::HashMap::new();
    for node in ordered {
        before_remove(&node.path);
        // Revalidate immediately before each unlink/rmdir so an externally
        // substituted or modified object is never removed.
        let cur = match lstat_info(&node.path) {
            Ok(cur) => cur,
            Err(err) => {
                return Err(format!(
                    "source unavailable immediately before removal; not removed ({}): {err}",
                    crate::fs::sanitize_os_str(node.path.as_os_str())
                ));
            }
        };
        let valid = if node.stat.is_dir() {
            // Child removals legitimately update directory timestamps; object
            // identity and type must still match and remove_dir verifies empty.
            node.stat.same_object(&cur) && cur.is_dir()
        } else if node.stat.nlink > 1 && node.stat.is_regular() {
            // Our own earlier removals of hardlink siblings decrement nlink
            // and update ctime for the shared inode.
            let removed = removed_links
                .get(&(node.stat.dev, node.stat.ino))
                .copied()
                .unwrap_or(0);
            let expected_nlink = node.stat.nlink.saturating_sub(removed);
            let base_ok = if removed == 0 {
                node.stat.unchanged(&cur)
            } else {
                node.stat.same_object(&cur)
                    && cur.size == node.stat.size
                    && cur.mtime_sec == node.stat.mtime_sec
                    && cur.mtime_nsec == node.stat.mtime_nsec
            };
            base_ok && cur.nlink == expected_nlink
        } else {
            node.stat.unchanged(&cur)
        };
        if !valid {
            return Err(format!(
                "source changed immediately before removal; substituted or modified object not removed: {}",
                crate::fs::sanitize_os_str(node.path.as_os_str())
            ));
        }
        let result = if node.stat.is_dir() {
            fs::remove_dir(&node.path)
        } else {
            fs::remove_file(&node.path)
        };
        if let Err(err) = result {
            return Err(format!(
                "destination published but source removal was incomplete at {}: {err}",
                crate::fs::sanitize_os_str(node.path.as_os_str())
            ));
        }
        if !node.stat.is_dir() {
            *removed_links
                .entry((node.stat.dev, node.stat.ino))
                .or_insert(0) += 1;
        }
    }
    Ok(())
}

pub fn read_file_exact(path: &Path, max_len: u64) -> Result<Vec<u8>, String> {
    let meta = lstat_info(path).map_err(|e| format!("stat file: {e}"))?;
    if !meta.is_regular() {
        return Err("not a regular file".to_string());
    }
    if meta.size > max_len {
        return Err(format!("file exceeds {} byte limit", max_len));
    }
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .map_err(|e| format!("open file: {e}"))?;
    let mut data = Vec::with_capacity(meta.size as usize);
    f.take(max_len + 1)
        .read_to_end(&mut data)
        .map_err(|e| format!("read file: {e}"))?;
    if data.len() as u64 > max_len {
        return Err("file grew beyond limit".to_string());
    }
    Ok(data)
}

/// Rebase staging-side hardlink tracker entries after a staged root is
/// atomically published to its final target.
pub fn rebase_tracker(
    tracker: &mut std::collections::HashMap<(u64, u64), PathBuf>,
    old_prefix: &Path,
    new_prefix: &Path,
) {
    for path in tracker.values_mut() {
        if let Ok(rest) = path.strip_prefix(old_prefix) {
            *path = new_prefix.join(rest);
        }
    }
}

/// Durability barrier for cross-filesystem moves / restores / trash copies:
/// fsync every regular file and directory beneath `root` (no symlink
/// following) before removing the source.
pub fn sync_tree(root: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(root)?;
    let ty = meta.file_type();
    if ty.is_symlink() {
        return Ok(());
    }
    if ty.is_file() {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(root)?;
        file.sync_all()?;
        return Ok(());
    }
    if ty.is_dir() {
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            sync_tree(&entry.path())?;
        }
        fsync_dir(root)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_noreplace_fails_closed_when_atomic_rename_unavailable() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("source.txt");
        let dst = tmp.path().join("target.txt");
        fs::write(&src, b"source").unwrap();
        fs::write(&dst, b"existing target").unwrap();
        let err = rename_noreplace_with(&src, &dst, |_, _, _| {
            Err(io::Error::from_raw_os_error(libc::ENOSYS))
        })
        .expect_err("must not fall back to non-atomic rename");
        assert_eq!(err.kind(), io::ErrorKind::Unsupported);
        assert_eq!(fs::read(&src).unwrap(), b"source");
        assert_eq!(fs::read(&dst).unwrap(), b"existing target");

        // A missing destination is also left untouched (no fallback rename).
        let missing = tmp.path().join("missing.txt");
        let err = rename_noreplace_with(&src, &missing, |_, _, _| {
            Err(io::Error::from_raw_os_error(libc::ENOSYS))
        })
        .expect_err("must fail closed for missing destination too");
        assert_eq!(err.kind(), io::ErrorKind::Unsupported);
        assert!(src.exists());
        assert!(!missing.exists());
    }
}
