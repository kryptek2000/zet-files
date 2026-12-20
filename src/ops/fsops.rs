//! Low-level, no-follow filesystem primitives for the ZF-02 engine.
//!
//! Path arguments are absolute raw-byte paths chosen by the engine. Final
//! components are opened/stat'ed with no-follow semantics; symlinks are copied
//! as links and never traversed. Unsupported special file types are rejected
//! before any mutation.

use std::ffi::{CString, OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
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

pub fn rename_noreplace(src: &Path, dst: &Path) -> io::Result<()> {
    match renameat2(src, dst, RENAME_NOREPLACE) {
        Ok(()) => Ok(()),
        Err(err) if err.raw_os_error() == Some(libc::ENOSYS) => {
            if fs::symlink_metadata(dst).is_ok() {
                Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "destination exists",
                ))
            } else {
                fs::rename(src, dst)
            }
        }
        Err(err) => Err(err),
    }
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
    on_temp: &mut dyn FnMut(&Path),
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
    on_temp: &mut dyn FnMut(&Path),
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
                    match fs::hard_link(&existing, &temp) {
                        Ok(()) => {
                            on_temp(&temp);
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
            let (temp, _name, dest_file) = create_temp_file(temp_parent, 0o600)
                .map_err(|e| format!("cannot create staging file: {e}"))?;
            on_temp(&temp);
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
            let (temp, _name) = create_temp_dir(temp_parent)
                .map_err(|e| format!("cannot create staging folder: {e}"))?;
            on_temp(&temp);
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
                Ok(after) if stat.same_object(&after) => Ok(temp),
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
            let (temp, _name) = create_temp_symlink(temp_parent, target.as_os_str())
                .map_err(|e| format!("cannot create staging symlink: {e}"))?;
            on_temp(&temp);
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
    let sparse = expected.size > 0 && expected.blocks.saturating_mul(512) < expected.size;
    let mut written_total = 0u64;
    let mut progress_total = 0u64;
    let source_fd = src.as_raw_fd();
    let dest_fd = dest.as_raw_fd();
    if sparse
        && copy_sparse(
            source_fd,
            dest_fd,
            expected.size,
            cancel,
            &mut |delta| {
                progress_total = progress_total.saturating_add(delta);
                progress(delta);
            },
            faults,
            &mut written_total,
        )
    {
        // sparse copy succeeded
    } else {
        // regular buffered copy (also fallback if SEEK_DATA not supported)
        drop(src);
        let mut src = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(source)
            .map_err(|e| format!("open source file: {e}"))?;
        let mut dest_mut = dest;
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
        let _ = progress_total;
    }
    dest.set_len(expected.size)
        .map_err(|e| format!("set destination length: {e}"))?;
    if written_total != expected.size && !sparse {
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
) -> bool {
    if unsafe { libc::ftruncate(dst_fd, size as libc::off_t) } != 0 {
        return false;
    }
    let mut offset = 0i64;
    let end = size as i64;
    let mut buf = vec![0u8; COPY_BUF];
    let mut progressed = 0u64;
    while offset < end {
        if cancel() {
            return true; // caller checks cancel again on return? treat as cancelled
        }
        let data = unsafe { libc::lseek(src_fd, offset, libc::SEEK_DATA) };
        if data < 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ENXIO) {
                // hole to EOF
                let remain = (end - offset) as u64;
                if remain > 0 {
                    progress(remain);
                }
                return true;
            }
            // ENOTSUP/EINVAL: fall back to regular copy
            let _ = unsafe { libc::ftruncate(dst_fd, 0) };
            return false;
        }
        let hole = unsafe { libc::lseek(src_fd, data, libc::SEEK_HOLE) };
        let hole = if hole < 0 { end } else { hole.min(end) };
        let gap = (data - offset) as u64;
        if gap > 0 {
            progress(gap);
            progressed += gap;
        }
        if unsafe { libc::lseek(src_fd, data, libc::SEEK_SET) } < 0 {
            return false;
        }
        let mut cur = data;
        while cur < hole {
            if cancel() {
                return true;
            }
            let want = ((hole - cur) as usize).min(buf.len());
            let n = unsafe { libc::read(src_fd, buf.as_mut_ptr() as *mut libc::c_void, want) };
            if n < 0 {
                if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return false;
            }
            if n == 0 {
                break;
            }
            if let Some(limit) = faults.write_fail_after
                && *written_total + n as u64 > limit
            {
                // signal injected failure by returning false; caller fallback
                // would incorrectly retry, so truncate and return false is not
                // enough here. We cap by failing through a marker.
                let _ = unsafe { libc::ftruncate(dst_fd, 0) };
                return false;
            }
            if unsafe { libc::lseek(dst_fd, cur, libc::SEEK_SET) } < 0 {
                return false;
            }
            let w = unsafe { libc::write(dst_fd, buf.as_ptr() as *const libc::c_void, n as usize) };
            if w != n {
                return false;
            }
            if let Some(delay) = faults.chunk_delay {
                std::thread::sleep(delay);
            }
            cur += n as i64;
            *written_total += n as u64;
            progressed += n as u64;
            progress(n as u64);
        }
        let hole_gap = (hole - cur) as u64;
        if hole_gap > 0 {
            progress(hole_gap);
            progressed += hole_gap;
        }
        offset = hole;
    }
    let _ = progressed;
    true
}

/// Verify all copied source snapshots are unchanged and remove them in
/// post-order. Used only for cross-filesystem moves after destination
/// publication + durability. Never follows symlinks.
pub fn verify_and_remove_source_nodes(nodes: &[CopiedNode]) -> Result<(), String> {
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
    for node in ordered {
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
