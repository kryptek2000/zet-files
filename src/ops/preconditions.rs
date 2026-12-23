//! Typed operation preconditions shared by verification workers and the
//! authoritative operation engine.
//!
//! Workers capture these bindings from the exact raw paths a user approved.
//! The engine validates that the operation request still matches those raw
//! paths, revalidates identities/content/destination conditions before
//! mutation (including after queue waits and conflict dialogs), and fails
//! closed when authorization is missing, stale, ambiguous or mismatched.

use std::collections::HashSet;
use std::fs;
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::fsops;
use super::{OperationKind, RecoveryFingerprint};

pub const MAX_PRECONDITION_HASH_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_PRECONDITION_ENTRIES: u64 = 200_000;
pub const MAX_PRECONDITION_DEPTH: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct ContentDigest {
    pub a: u64,
    pub b: u64,
}

impl ContentDigest {
    pub fn new() -> Self {
        Self {
            a: 0xcbf2_9ce4_8422_2325,
            b: 0x8422_2325_cbf2_9ce4,
        }
    }
    pub fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.a ^= byte as u64;
            self.a = self.a.wrapping_mul(0x0000_0100_0000_01b3);
            self.b ^= (byte as u64).rotate_left(7) ^ 0x9e;
            self.b = self.b.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    pub fn write_u64(&mut self, value: u64) {
        self.write(&value.to_le_bytes());
    }
    pub fn write_i64(&mut self, value: i64) {
        self.write(&value.to_le_bytes());
    }
    pub fn to_hex(self) -> String {
        format!("{:016x}{:016x}", self.a, self.b)
    }
}

pub fn hash_file_digest(
    path: &Path,
    max_bytes: u64,
    cancelled: &dyn Fn() -> bool,
) -> Result<ContentDigest, String> {
    let mut file = fs::File::open(path).map_err(|e| format!("open failed: {e}"))?;
    let mut digest = ContentDigest::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut total = 0u64;
    loop {
        if cancelled() {
            return Err("cancelled".to_string());
        }
        let n = match file.read(&mut buf) {
            Ok(n) => n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(format!("read failed: {err}")),
        };
        if n == 0 {
            return Ok(digest);
        }
        total = total.saturating_add(n as u64);
        if total > max_bytes {
            return Err(format!(
                "hash budget exceeded ({})",
                crate::fs::format_size_detail(max_bytes)
            ));
        }
        digest.write(&buf[..n]);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContentFingerprint {
    File {
        size: u64,
        digest: ContentDigest,
    },
    Directory {
        entries: u64,
        bytes: u64,
        digest: ContentDigest,
    },
    Symlink {
        target: Vec<u8>,
    },
}

impl ContentFingerprint {
    pub fn digest(&self) -> Option<ContentDigest> {
        match self {
            Self::File { digest, .. } | Self::Directory { digest, .. } => Some(*digest),
            Self::Symlink { .. } => None,
        }
    }
    pub fn budget_hint(&self) -> u64 {
        match self {
            Self::File { size, .. } => *size,
            Self::Directory { bytes, .. } => *bytes,
            Self::Symlink { .. } => 0,
        }
    }
}

fn write_identity(digest: &mut ContentDigest, meta: &fs::Metadata) {
    digest.write_u64(meta.dev());
    digest.write_u64(meta.ino());
    digest.write_u64(meta.mode() as u64);
    digest.write_u64(meta.len());
    digest.write_i64(meta.mtime());
    digest.write_i64(meta.mtime_nsec());
    digest.write_i64(meta.ctime());
    digest.write_i64(meta.ctime_nsec());
}

fn hash_file_into(
    path: &Path,
    digest: &mut ContentDigest,
    budget: &mut u64,
    cancelled: &dyn Fn() -> bool,
) -> Result<u64, String> {
    let before = fs::symlink_metadata(path).map_err(|e| format!("file unavailable: {e}"))?;
    if !before.file_type().is_file() {
        return Err("not a regular file".to_string());
    }
    let mut file = fs::File::open(path).map_err(|e| format!("open failed: {e}"))?;
    let mut buf = vec![0u8; 256 * 1024];
    let mut total = 0u64;
    loop {
        if cancelled() {
            return Err("cancelled".to_string());
        }
        let n = match file.read(&mut buf) {
            Ok(n) => n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(format!("read failed: {err}")),
        };
        if n == 0 {
            break;
        }
        if n as u64 > *budget {
            return Err("content verification byte limit exceeded".to_string());
        }
        *budget -= n as u64;
        total = total.saturating_add(n as u64);
        digest.write(&buf[..n]);
    }
    let after = fs::symlink_metadata(path).map_err(|e| format!("file unavailable: {e}"))?;
    if after.dev() != before.dev()
        || after.ino() != before.ino()
        || after.len() != before.len()
        || after.len() != total
        || after.mtime() != before.mtime()
        || after.mtime_nsec() != before.mtime_nsec()
        || after.ctime() != before.ctime()
        || after.ctime_nsec() != before.ctime_nsec()
    {
        return Err("path changed while content fingerprint was captured".to_string());
    }
    Ok(total)
}

fn walk_directory(
    path: &Path,
    digest: &mut ContentDigest,
    budget: &mut u64,
    entries: &mut u64,
    bytes: &mut u64,
    depth: usize,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), String> {
    if depth > MAX_PRECONDITION_DEPTH {
        return Err("content verification depth limit exceeded".to_string());
    }
    if cancelled() {
        return Err("cancelled".to_string());
    }
    let rd =
        fs::read_dir(path).map_err(|e| format!("folder unreadable during verification: {e}"))?;
    let mut names = Vec::new();
    for entry in rd {
        let entry = entry.map_err(|e| format!("directory entry error: {e}"))?;
        names.push(entry.file_name());
    }
    names.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    for name in names {
        if cancelled() {
            return Err("cancelled".to_string());
        }
        *entries = entries.saturating_add(1);
        if *entries > MAX_PRECONDITION_ENTRIES {
            return Err("content verification entry limit exceeded".to_string());
        }
        let child = path.join(&name);
        let meta = fs::symlink_metadata(&child)
            .map_err(|e| format!("descendant unavailable during verification: {e}"))?;
        digest.write(b"E");
        digest.write_u64(name.as_os_str().as_bytes().len() as u64);
        digest.write(name.as_os_str().as_bytes());
        write_identity(digest, &meta);
        let ft = meta.file_type();
        if ft.is_file() {
            digest.write(b"F");
            let n = hash_file_into(&child, digest, budget, cancelled)?;
            *bytes = bytes.saturating_add(n);
        } else if ft.is_symlink() {
            digest.write(b"L");
            let target = fs::read_link(&child)
                .map_err(|e| format!("symlink unreadable during verification: {e}"))?;
            let raw = target.as_os_str().as_bytes();
            digest.write_u64(raw.len() as u64);
            digest.write(raw);
        } else if ft.is_dir() {
            digest.write(b"D");
            walk_directory(&child, digest, budget, entries, bytes, depth + 1, cancelled)?;
            digest.write(b"X");
        } else {
            return Err("unsupported special descendant in verified content".to_string());
        }
    }
    Ok(())
}

/// Capture a deterministic identity-independent-of-label content fingerprint
/// (files: bytes; symlinks: raw target; directories: sorted descendants with
/// each descendant's identity and file content/symlink target).
pub fn capture_content_fingerprint(
    path: &Path,
    budget: &mut u64,
    cancelled: &dyn Fn() -> bool,
) -> Result<ContentFingerprint, String> {
    let meta = fs::symlink_metadata(path).map_err(|e| format!("path unavailable: {e}"))?;
    if meta.file_type().is_file() {
        let mut digest = ContentDigest::new();
        let mut remaining = *budget;
        let n = hash_file_into(path, &mut digest, &mut remaining, cancelled)?;
        *budget = remaining;
        Ok(ContentFingerprint::File { size: n, digest })
    } else if meta.file_type().is_symlink() {
        let target = fs::read_link(path).map_err(|e| format!("symlink unreadable: {e}"))?;
        Ok(ContentFingerprint::Symlink {
            target: target.as_os_str().as_bytes().to_vec(),
        })
    } else if meta.file_type().is_dir() {
        let mut digest = ContentDigest::new();
        let mut entries = 0u64;
        let mut bytes = 0u64;
        digest.write(b"R");
        write_identity(&mut digest, &meta);
        walk_directory(
            path,
            &mut digest,
            budget,
            &mut entries,
            &mut bytes,
            0,
            cancelled,
        )?;
        let after = fs::symlink_metadata(path).map_err(|e| format!("folder unavailable: {e}"))?;
        if after.dev() != meta.dev() || after.ino() != meta.ino() {
            return Err("folder changed while content fingerprint was captured".to_string());
        }
        Ok(ContentFingerprint::Directory {
            entries,
            bytes,
            digest,
        })
    } else {
        Err(format!(
            "unsupported special file type for verified operation ({})",
            crate::fs::format_size_detail(meta.len())
        ))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifiedPath {
    pub path: PathBuf,
    pub identity: RecoveryFingerprint,
    pub content: ContentFingerprint,
}

impl VerifiedPath {
    pub fn capture(
        path: &Path,
        budget: &mut u64,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, String> {
        let meta = fs::symlink_metadata(path).map_err(|e| format!("path unavailable: {e}"))?;
        let identity = RecoveryFingerprint {
            dev: meta.dev(),
            ino: meta.ino(),
            mode: meta.mode(),
            size: meta.len(),
            mtime_sec: meta.mtime(),
            mtime_nsec: meta.mtime_nsec(),
            ctime_sec: meta.ctime(),
            ctime_nsec: meta.ctime_nsec(),
        };
        let content = capture_content_fingerprint(path, budget, cancelled)?;
        let after = fs::symlink_metadata(path).map_err(|e| format!("path unavailable: {e}"))?;
        let after_identity = RecoveryFingerprint {
            dev: after.dev(),
            ino: after.ino(),
            mode: after.mode(),
            size: after.len(),
            mtime_sec: after.mtime(),
            mtime_nsec: after.mtime_nsec(),
            ctime_sec: after.ctime(),
            ctime_nsec: after.ctime_nsec(),
        };
        if !identity.matches(&after_identity) {
            return Err("path changed while verification fingerprint was captured".to_string());
        }
        Ok(Self {
            path: path.to_path_buf(),
            identity,
            content,
        })
    }

    pub fn verify(&self, cancelled: &dyn Fn() -> bool) -> Result<(), String> {
        let mut budget = self
            .content
            .budget_hint()
            .saturating_add(1)
            .min(MAX_PRECONDITION_HASH_BYTES.saturating_add(1));
        let current = Self::capture(&self.path, &mut budget, cancelled)
            .map_err(|err| format!("verified path is stale: {err}"))?;
        if !self.identity.matches(&current.identity) {
            return Err("verified path identity changed".to_string());
        }
        if self.content != current.content {
            return Err("verified path content changed".to_string());
        }
        Ok(())
    }

    /// Verify a hardlink alias after this job already moved another link of
    /// the same inode to Trash. Moving a hardlink updates inode ctime/link
    /// count, but device/inode/type/mode/size/mtime and all content must still
    /// match the verified authorization exactly.
    pub fn verify_after_hardlink_trash(&self, cancelled: &dyn Fn() -> bool) -> Result<(), String> {
        if cancelled() {
            return Err("cancelled".to_string());
        }
        let meta = fs::symlink_metadata(&self.path)
            .map_err(|err| format!("verified path is stale: {err}"))?;
        let check_meta = |meta: &fs::Metadata| -> Result<(), String> {
            if meta.dev() != self.identity.dev
                || meta.ino() != self.identity.ino
                || meta.mode() != self.identity.mode
                || meta.len() != self.identity.size
                || meta.mtime() != self.identity.mtime_sec
                || meta.mtime_nsec() != self.identity.mtime_nsec
            {
                return Err("verified hardlink identity changed".to_string());
            }
            Ok(())
        };
        check_meta(&meta)?;
        let mut budget = self
            .content
            .budget_hint()
            .saturating_add(1)
            .min(MAX_PRECONDITION_HASH_BYTES.saturating_add(1));
        let content = capture_content_fingerprint(&self.path, &mut budget, cancelled)
            .map_err(|err| format!("verified path is stale: {err}"))?;
        if content != self.content {
            return Err("verified hardlink content changed".to_string());
        }
        let after = fs::symlink_metadata(&self.path)
            .map_err(|err| format!("verified path is stale: {err}"))?;
        check_meta(&after)?;
        Ok(())
    }
}

pub fn verify_files_content_equal(
    left: &Path,
    right: &Path,
    budget: &mut u64,
    cancelled: &dyn Fn() -> bool,
) -> Result<bool, String> {
    let lm = fs::symlink_metadata(left).map_err(|e| format!("left unavailable: {e}"))?;
    let rm = fs::symlink_metadata(right).map_err(|e| format!("right unavailable: {e}"))?;
    if !lm.file_type().is_file() || !rm.file_type().is_file() {
        return Err("expected regular files for content equality".to_string());
    }
    if lm.len() != rm.len() {
        return Ok(false);
    }
    let mut a = fs::File::open(left).map_err(|e| format!("left open failed: {e}"))?;
    let mut b = fs::File::open(right).map_err(|e| format!("right open failed: {e}"))?;
    let mut ba = vec![0u8; 256 * 1024];
    let mut bb = vec![0u8; 256 * 1024];
    loop {
        if cancelled() {
            return Err("cancelled".to_string());
        }
        let ra = read_chunk(&mut a, &mut ba)?;
        let rb = read_chunk(&mut b, &mut bb)?;
        if ra != rb || ba[..ra] != bb[..rb] {
            return Ok(false);
        }
        if ra == 0 {
            return Ok(true);
        }
        if ra as u64 > *budget {
            return Err("content equality byte limit exceeded".to_string());
        }
        *budget -= ra as u64;
    }
}

fn read_chunk(file: &mut fs::File, buf: &mut [u8]) -> Result<usize, String> {
    loop {
        match file.read(buf) {
            Ok(n) => return Ok(n),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(format!("read failed: {err}")),
        }
    }
}

/// Verify two files or directory trees have equal content without following
/// symlinks. Directory descendants and symlink targets are compared.
pub fn verify_paths_content_equal(
    source: &Path,
    target: &Path,
    budget: &mut u64,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), String> {
    let mut stack = vec![(source.to_path_buf(), target.to_path_buf())];
    let mut entries = 0usize;
    while let Some((s, t)) = stack.pop() {
        if cancelled() {
            return Err("cancelled".to_string());
        }
        entries += 1;
        if entries as u64 > MAX_PRECONDITION_ENTRIES {
            return Err("content equality entry limit exceeded".to_string());
        }
        let sm = fs::symlink_metadata(&s).map_err(|e| format!("source unavailable: {e}"))?;
        let tm = fs::symlink_metadata(&t).map_err(|e| format!("target unavailable: {e}"))?;
        let sf = sm.file_type();
        let tf = tm.file_type();
        if sf.is_symlink() || tf.is_symlink() {
            if !sf.is_symlink() || !tf.is_symlink() {
                return Err("type differs (symlink vs non-symlink)".to_string());
            }
            let sl = fs::read_link(&s).map_err(|e| format!("source link unreadable: {e}"))?;
            let tl = fs::read_link(&t).map_err(|e| format!("target link unreadable: {e}"))?;
            if sl != tl {
                return Err("symlink targets differ".to_string());
            }
            continue;
        }
        if sf.is_dir() || tf.is_dir() {
            if !sf.is_dir() || !tf.is_dir() {
                return Err("type differs (directory vs file)".to_string());
            }
            let mut sn: Vec<_> = fs::read_dir(&s)
                .map_err(|e| format!("source folder unreadable: {e}"))?
                .filter_map(Result::ok)
                .map(|e| e.file_name())
                .collect();
            let mut tn: Vec<_> = fs::read_dir(&t)
                .map_err(|e| format!("target folder unreadable: {e}"))?
                .filter_map(Result::ok)
                .map(|e| e.file_name())
                .collect();
            sn.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
            tn.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
            if sn != tn {
                return Err("directory entries differ".to_string());
            }
            for name in sn {
                stack.push((s.join(&name), t.join(&name)));
            }
            continue;
        }
        if sf.is_file() && tf.is_file() {
            if sm.len() != tm.len() {
                return Err("file sizes differ".to_string());
            }
            if !verify_files_content_equal(&s, &t, budget, cancelled)? {
                return Err("file bytes differ".to_string());
            }
            continue;
        }
        return Err("unsupported file type during content equality".to_string());
    }
    Ok(())
}

fn verify_parent_identity(
    path: &Path,
    expected: &RecoveryFingerprint,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), String> {
    if cancelled() {
        return Err("cancelled".to_string());
    }
    let meta =
        fs::symlink_metadata(path).map_err(|e| format!("destination folder unavailable: {e}"))?;
    if !meta.file_type().is_dir() {
        return Err("destination parent is not a folder".to_string());
    }
    let same = expected.same_object(&RecoveryFingerprint {
        dev: meta.dev(),
        ino: meta.ino(),
        mode: meta.mode(),
        size: meta.len(),
        mtime_sec: meta.mtime(),
        mtime_nsec: meta.mtime_nsec(),
        ctime_sec: meta.ctime(),
        ctime_nsec: meta.ctime_nsec(),
    });
    if !same {
        return Err("destination parent identity changed".to_string());
    }
    Ok(())
}

pub fn capture_directory_identity(path: &Path) -> Result<RecoveryFingerprint, String> {
    let meta =
        fs::symlink_metadata(path).map_err(|e| format!("destination folder unavailable: {e}"))?;
    if !meta.file_type().is_dir() {
        return Err("destination parent is not a folder".to_string());
    }
    Ok(RecoveryFingerprint {
        dev: meta.dev(),
        ino: meta.ino(),
        mode: meta.mode(),
        size: meta.len(),
        mtime_sec: meta.mtime(),
        mtime_nsec: meta.mtime_nsec(),
        ctime_sec: meta.ctime(),
        ctime_nsec: meta.ctime_nsec(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DestinationCondition {
    Absent {
        parent_identity: RecoveryFingerprint,
    },
    ExistingSourceInPlan {
        parent_identity: RecoveryFingerprint,
    },
    VerifiedExisting {
        path: VerifiedPath,
    },
}

impl DestinationCondition {
    pub fn verify(
        &self,
        target: &Path,
        allowed_sources: &HashSet<PathBuf>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<(), String> {
        match self {
            Self::Absent { parent_identity } => {
                let Some(parent) = target.parent() else {
                    return Err("destination has no parent folder".to_string());
                };
                verify_parent_identity(parent, parent_identity, cancelled)?;
                match fs::symlink_metadata(target) {
                    Ok(_) => {
                        Err("destination now exists; fresh verified plan required".to_string())
                    }
                    Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
                    Err(err) => Err(format!("cannot inspect destination: {err}")),
                }
            }
            Self::ExistingSourceInPlan { parent_identity } => {
                let Some(parent) = target.parent() else {
                    return Err("destination has no parent folder".to_string());
                };
                verify_parent_identity(parent, parent_identity, cancelled)?;
                if !allowed_sources.contains(target) {
                    return Err(
                        "destination is not an authorized target in this verified plan".to_string(),
                    );
                }
                match fs::symlink_metadata(target) {
                    Ok(_) => Ok(()),
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {
                        Err("authorized destination source is missing".to_string())
                    }
                    Err(err) => Err(format!("cannot inspect authorized destination: {err}")),
                }
            }
            Self::VerifiedExisting { path } => {
                if path.path != target {
                    return Err("verified destination path mismatch".to_string());
                }
                path.verify(cancelled)
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchRenameEntryPrecondition {
    pub source: VerifiedPath,
    pub target: PathBuf,
    pub destination: DestinationCondition,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchRenamePreconditions {
    pub entries: Vec<BatchRenameEntryPrecondition>,
    pub preview_digest: ContentDigest,
}

impl BatchRenamePreconditions {
    pub fn compute_digest(entries: &[BatchRenameEntryPrecondition]) -> ContentDigest {
        let mut digest = ContentDigest::new();
        if let Ok(bytes) = serde_json::to_vec(entries) {
            digest.write(&bytes);
        }
        digest
    }

    pub fn from_entries(entries: Vec<BatchRenameEntryPrecondition>) -> Result<Self, String> {
        let digest = Self::compute_digest(&entries);
        let pre = Self {
            entries,
            preview_digest: digest,
        };
        pre.validate_shape()?;
        Ok(pre)
    }

    pub fn capture(
        pairs: &[(PathBuf, PathBuf)],
        budget: &mut u64,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, String> {
        if pairs.is_empty() {
            return Err("verified batch rename requires at least one ready pair".to_string());
        }
        let source_set: HashSet<PathBuf> = pairs.iter().map(|(source, _)| source.clone()).collect();
        let mut entries = Vec::with_capacity(pairs.len());
        for (source, target) in pairs {
            let Some(parent) = source.parent() else {
                return Err("batch rename source has no parent folder".to_string());
            };
            if target.parent() != Some(parent) {
                return Err("batch rename target must stay in the source folder".to_string());
            }
            let parent_meta = fs::symlink_metadata(parent)
                .map_err(|e| format!("batch rename source folder unavailable: {e}"))?;
            if !parent_meta.file_type().is_dir() {
                return Err("batch rename source parent is not a folder".to_string());
            }
            let parent_identity = RecoveryFingerprint {
                dev: parent_meta.dev(),
                ino: parent_meta.ino(),
                mode: parent_meta.mode(),
                size: parent_meta.len(),
                mtime_sec: parent_meta.mtime(),
                mtime_nsec: parent_meta.mtime_nsec(),
                ctime_sec: parent_meta.ctime(),
                ctime_nsec: parent_meta.ctime_nsec(),
            };
            let verified = VerifiedPath::capture(source, budget, cancelled)?;
            let destination = if source_set.contains(target) {
                DestinationCondition::ExistingSourceInPlan { parent_identity }
            } else {
                match fs::symlink_metadata(target) {
                    Ok(_) => {
                        return Err(
                            "batch rename target exists outside the confirmed plan".to_string()
                        );
                    }
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {
                        DestinationCondition::Absent { parent_identity }
                    }
                    Err(err) => return Err(format!("cannot inspect batch rename target: {err}")),
                }
            };
            entries.push(BatchRenameEntryPrecondition {
                source: verified,
                target: target.clone(),
                destination,
            });
        }
        Self::from_entries(entries)
    }

    pub fn validate_shape(&self) -> Result<(), String> {
        if self.entries.is_empty() {
            return Err("verified batch rename plan has no entries".to_string());
        }
        if Self::compute_digest(&self.entries) != self.preview_digest {
            return Err("verified batch rename preview digest mismatch".to_string());
        }
        let mut sources = HashSet::new();
        let mut targets = HashSet::new();
        for entry in &self.entries {
            if entry.source.path == entry.target {
                return Err("verified batch rename target is unchanged".to_string());
            }
            if entry.source.path.parent() != entry.target.parent() {
                return Err("verified batch rename entry crosses folders".to_string());
            }
            if !sources.insert(entry.source.path.clone()) {
                return Err("verified batch rename contains duplicate source paths".to_string());
            }
            if !targets.insert(entry.target.clone()) {
                return Err("verified batch rename contains duplicate target paths".to_string());
            }
            if matches!(
                entry.destination,
                DestinationCondition::VerifiedExisting { .. }
            ) {
                return Err("invalid destination condition for batch rename".to_string());
            }
        }
        Ok(())
    }

    pub fn verify_all(&self, cancelled: &dyn Fn() -> bool) -> Result<(), String> {
        self.validate_shape()?;
        let allowed: HashSet<PathBuf> = self
            .entries
            .iter()
            .map(|entry| entry.source.path.clone())
            .collect();
        for entry in &self.entries {
            entry.source.verify(cancelled)?;
            entry
                .destination
                .verify(&entry.target, &allowed, cancelled)?;
        }
        Ok(())
    }

    pub fn verify_entry_source(
        &self,
        index: usize,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<(), String> {
        let entry = self
            .entries
            .get(index)
            .ok_or_else(|| "verified batch rename entry missing".to_string())?;
        entry.source.verify(cancelled)
    }

    pub fn allowed_sources(&self) -> HashSet<PathBuf> {
        self.entries
            .iter()
            .map(|entry| entry.source.path.clone())
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuplicateCleanupItem {
    pub group_id: u64,
    pub target: VerifiedPath,
    pub expected_digest: ContentDigest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuplicateRetainedCopy {
    pub group_id: u64,
    pub copy: VerifiedPath,
    pub expected_digest: ContentDigest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuplicateCleanupPreconditions {
    pub items: Vec<DuplicateCleanupItem>,
    pub retained: Vec<DuplicateRetainedCopy>,
}

impl DuplicateCleanupPreconditions {
    pub fn validate_shape(&self) -> Result<(), String> {
        if self.items.is_empty() {
            return Err("verified duplicate cleanup has no selected targets".to_string());
        }
        let mut selected_paths = HashSet::new();
        for item in &self.items {
            if !selected_paths.insert(item.target.path.clone()) {
                return Err("duplicate cleanup selects the same path twice".to_string());
            }
            if !matches!(item.target.content, ContentFingerprint::File { .. }) {
                return Err("duplicate cleanup target must be a regular file".to_string());
            }
        }
        if self.retained.is_empty() {
            return Err(
                "duplicate cleanup requires at least one verified equal retained copy".to_string(),
            );
        }
        let mut retained_paths = HashSet::new();
        for retained in &self.retained {
            if selected_paths.contains(&retained.copy.path) {
                return Err("retained duplicate copy is also selected for cleanup".to_string());
            }
            if !retained_paths.insert(retained.copy.path.clone()) {
                return Err("duplicate cleanup lists the same retained copy twice".to_string());
            }
            if !matches!(retained.copy.content, ContentFingerprint::File { .. }) {
                return Err("retained duplicate copy must be a regular file".to_string());
            }
        }
        for item in &self.items {
            if !self
                .retained
                .iter()
                .any(|retained| retained.group_id == item.group_id)
            {
                return Err(format!(
                    "duplicate group {} has no retained verified copy",
                    item.group_id
                ));
            }
        }
        Ok(())
    }

    fn verify_one(
        item: &DuplicateCleanupItem,
        retained: &[DuplicateRetainedCopy],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<(), String> {
        item.target.verify(cancelled)?;
        match &item.target.content {
            ContentFingerprint::File { digest, .. } if *digest == item.expected_digest => {}
            _ => return Err("selected duplicate content fingerprint mismatch".to_string()),
        }
        let mut budget = item.target.content.budget_hint().saturating_add(1).max(1);
        let group_retained: Vec<&DuplicateRetainedCopy> = retained
            .iter()
            .filter(|copy| copy.group_id == item.group_id)
            .collect();
        if group_retained.is_empty() {
            return Err("duplicate cleanup retained-copy assumption missing".to_string());
        }
        for copy in group_retained {
            copy.copy.verify(cancelled)?;
            match &copy.copy.content {
                ContentFingerprint::File { digest, .. } if *digest == copy.expected_digest => {}
                _ => return Err("retained duplicate content fingerprint mismatch".to_string()),
            }
            if copy.expected_digest != item.expected_digest {
                return Err("retained duplicate no longer matches selected content".to_string());
            }
            if !verify_files_content_equal(
                &item.target.path,
                &copy.copy.path,
                &mut budget,
                cancelled,
            )? {
                return Err(
                    "retained duplicate is no longer byte-equal to selected target".to_string(),
                );
            }
        }
        Ok(())
    }

    pub fn verify_all(&self, cancelled: &dyn Fn() -> bool) -> Result<(), String> {
        self.validate_shape()?;
        for retained in &self.retained {
            retained.copy.verify(cancelled)?;
            match &retained.copy.content {
                ContentFingerprint::File { digest, .. } if *digest == retained.expected_digest => {}
                _ => return Err("retained duplicate content fingerprint mismatch".to_string()),
            }
        }
        for item in &self.items {
            Self::verify_one(item, &self.retained, cancelled)?;
        }
        Ok(())
    }

    pub fn verify_item(&self, index: usize, cancelled: &dyn Fn() -> bool) -> Result<(), String> {
        self.validate_shape()?;
        let item = self
            .items
            .get(index)
            .ok_or_else(|| "verified duplicate cleanup entry missing".to_string())?;
        Self::verify_one(item, &self.retained, cancelled)
    }

    pub fn verify_item_with_prior(
        &self,
        index: usize,
        prior_trashed_inodes: &HashSet<(u64, u64)>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<(), String> {
        self.validate_shape()?;
        let item = self
            .items
            .get(index)
            .ok_or_else(|| "verified duplicate cleanup entry missing".to_string())?;
        let inode = (item.target.identity.dev, item.target.identity.ino);
        if prior_trashed_inodes.contains(&inode) {
            item.target.verify_after_hardlink_trash(cancelled)?;
        } else {
            item.target.verify(cancelled)?;
        }
        match &item.target.content {
            ContentFingerprint::File { digest, .. } if *digest == item.expected_digest => {}
            _ => return Err("selected duplicate content fingerprint mismatch".to_string()),
        }
        let group_retained: Vec<&DuplicateRetainedCopy> = self
            .retained
            .iter()
            .filter(|copy| copy.group_id == item.group_id)
            .collect();
        if group_retained.is_empty() {
            return Err("duplicate cleanup retained-copy assumption missing".to_string());
        }
        for copy in group_retained {
            let retained_inode = (copy.copy.identity.dev, copy.copy.identity.ino);
            if prior_trashed_inodes.contains(&retained_inode) {
                copy.copy.verify_after_hardlink_trash(cancelled)?;
            } else {
                copy.copy.verify(cancelled)?;
            }
            match &copy.copy.content {
                ContentFingerprint::File { digest, .. } if *digest == copy.expected_digest => {}
                _ => return Err("retained duplicate content fingerprint mismatch".to_string()),
            }
            if copy.expected_digest != item.expected_digest {
                return Err("retained duplicate no longer matches selected content".to_string());
            }
            let mut budget = item.target.content.budget_hint().saturating_add(1).max(1);
            if !verify_files_content_equal(
                &item.target.path,
                &copy.copy.path,
                &mut budget,
                cancelled,
            )? {
                return Err(
                    "retained duplicate is no longer byte-equal to selected target".to_string(),
                );
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryActionKind {
    RenameBack,
    MoveBack,
    BatchRenameBack,
    TrashCopiedTargets,
}

impl RecoveryActionKind {
    pub fn original_kind(self) -> OperationKind {
        match self {
            Self::RenameBack => OperationKind::Rename,
            Self::MoveBack => OperationKind::Move,
            Self::BatchRenameBack => OperationKind::BatchRename,
            Self::TrashCopiedTargets => OperationKind::Copy,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecoveryDestinationCondition {
    RestoreTo {
        path: PathBuf,
        condition: DestinationCondition,
    },
    RetainOriginal {
        original: VerifiedPath,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryItemPrecondition {
    pub original_source: PathBuf,
    pub original_target: PathBuf,
    pub receipt_target_fingerprint: RecoveryFingerprint,
    pub receipt_target_content_fingerprint: ContentFingerprint,
    pub target: VerifiedPath,
    pub destination: RecoveryDestinationCondition,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryPreconditions {
    pub receipt_job_id: u64,
    pub receipt_kind: OperationKind,
    pub action: RecoveryActionKind,
    pub items: Vec<RecoveryItemPrecondition>,
}

impl RecoveryPreconditions {
    pub fn validate_shape(&self) -> Result<(), String> {
        if self.receipt_kind != self.action.original_kind() {
            return Err("recovery precondition receipt/action mismatch".to_string());
        }
        if self.items.is_empty() {
            return Err("recovery precondition has no verified items".to_string());
        }
        let mut targets = HashSet::new();
        for item in &self.items {
            if !targets.insert(item.target.path.clone()) {
                return Err("recovery precondition lists target twice".to_string());
            }
            if item.original_target != item.target.path {
                return Err("recovery precondition target differs from receipt target".to_string());
            }
            if !item
                .receipt_target_fingerprint
                .matches(&item.target.identity)
            {
                return Err("recovery target no longer matches receipt fingerprint".to_string());
            }
            match (&self.action, &item.destination) {
                (
                    RecoveryActionKind::RenameBack
                    | RecoveryActionKind::MoveBack
                    | RecoveryActionKind::BatchRenameBack,
                    RecoveryDestinationCondition::RestoreTo { path, condition },
                ) => {
                    if *path == item.target.path {
                        return Err("recovery destination equals current target".to_string());
                    }
                    if matches!(condition, DestinationCondition::VerifiedExisting { .. }) {
                        return Err("invalid recovery destination condition".to_string());
                    }
                }
                (
                    RecoveryActionKind::TrashCopiedTargets,
                    RecoveryDestinationCondition::RetainOriginal { original },
                ) => {
                    if original.path == item.target.path {
                        return Err("retained original and copied target are identical".to_string());
                    }
                    if item.original_source != original.path {
                        return Err(
                            "retained original path differs from receipt source".to_string()
                        );
                    }
                }
                _ => return Err("recovery destination condition does not match action".to_string()),
            }
        }
        Ok(())
    }

    pub fn verify_receipt_binding(&self, journal_path: &Path) -> Result<(), String> {
        self.validate_shape()?;
        let receipts = super::journal::load_receipts(journal_path)
            .map_err(|e| format!("original journal receipt unavailable: {e}"))?;
        let receipt = receipts
            .iter()
            .rev()
            .find(|receipt| {
                receipt.job_id == self.receipt_job_id && receipt.kind == self.receipt_kind
            })
            .ok_or_else(|| {
                "original journal receipt is missing; recovery requires fresh verification"
                    .to_string()
            })?;
        for item in &self.items {
            let bound = receipt.items.iter().any(|receipt_item| {
                receipt_item.outcome.is_success()
                    && receipt_item.source == item.original_source
                    && receipt_item.target.as_deref() == Some(item.original_target.as_path())
                    && receipt_item.target_fingerprint.as_ref().is_some_and(|fp| {
                        fp.matches(&item.receipt_target_fingerprint)
                            && fp.matches(&item.target.identity)
                    })
                    && receipt_item
                        .target_content_fingerprint
                        .as_ref()
                        .is_some_and(|content| {
                            content == &item.receipt_target_content_fingerprint
                                && content == &item.target.content
                        })
            });
            if !bound {
                return Err(
                    "recovery authorization does not match original journal receipt".to_string(),
                );
            }
        }
        Ok(())
    }

    pub fn verify_filesystem(&self, cancelled: &dyn Fn() -> bool) -> Result<(), String> {
        self.validate_shape()?;
        let allowed: HashSet<PathBuf> = self
            .items
            .iter()
            .map(|item| item.target.path.clone())
            .collect();
        for item in &self.items {
            item.target.verify(cancelled)?;
            match &item.destination {
                RecoveryDestinationCondition::RestoreTo { path, condition } => {
                    condition.verify(path, &allowed, cancelled)?;
                }
                RecoveryDestinationCondition::RetainOriginal { original } => {
                    if original.path == item.target.path {
                        return Err("retained original is the copied target".to_string());
                    }
                    original.verify(cancelled)?;
                    let mut budget = item
                        .target
                        .content
                        .budget_hint()
                        .saturating_add(original.content.budget_hint())
                        .saturating_add(2)
                        .max(1);
                    verify_paths_content_equal(
                        &item.target.path,
                        &original.path,
                        &mut budget,
                        cancelled,
                    )
                    .map_err(|err| {
                        format!("retained original is no longer content-equal: {err}")
                    })?;
                }
            }
        }
        Ok(())
    }

    pub fn verify_item(&self, index: usize, cancelled: &dyn Fn() -> bool) -> Result<(), String> {
        self.validate_shape()?;
        let item = self
            .items
            .get(index)
            .ok_or_else(|| "recovery precondition item missing".to_string())?;
        item.target.verify(cancelled)?;
        match &item.destination {
            RecoveryDestinationCondition::RestoreTo { path, condition } => {
                let allowed: HashSet<PathBuf> = self
                    .items
                    .iter()
                    .map(|item| item.target.path.clone())
                    .collect();
                condition.verify(path, &allowed, cancelled)?;
            }
            RecoveryDestinationCondition::RetainOriginal { original } => {
                original.verify(cancelled)?;
                let mut budget = item
                    .target
                    .content
                    .budget_hint()
                    .saturating_add(original.content.budget_hint())
                    .saturating_add(2)
                    .max(1);
                verify_paths_content_equal(
                    &item.target.path,
                    &original.path,
                    &mut budget,
                    cancelled,
                )
                .map_err(|err| format!("retained original is no longer content-equal: {err}"))?;
            }
        }
        Ok(())
    }

    pub fn allowed_targets(&self) -> HashSet<PathBuf> {
        self.items
            .iter()
            .map(|item| item.target.path.clone())
            .collect()
    }

    /// Narrow a move-back authorization to the single item being submitted
    /// as its own move request (each move item has its own destination).
    pub fn for_single_item(&self, target: &Path, original_source: &Path) -> Option<Self> {
        let item = self
            .items
            .iter()
            .find(|item| item.target.path == target && item.original_source == original_source)?
            .clone();
        Some(Self {
            receipt_job_id: self.receipt_job_id,
            receipt_kind: self.receipt_kind,
            action: self.action,
            items: vec![item],
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompareTransferPreconditions {
    pub compare_request_id: u64,
    pub transfer_kind: OperationKind,
    pub source: VerifiedPath,
    pub destination_dir: PathBuf,
    pub destination_dir_identity: RecoveryFingerprint,
    pub target_path: PathBuf,
    pub target_condition: DestinationCondition,
}

impl CompareTransferPreconditions {
    pub fn validate_shape(&self) -> Result<(), String> {
        if !matches!(
            self.transfer_kind,
            OperationKind::Copy | OperationKind::Move
        ) {
            return Err("verified compare transfer must be Copy or Move".to_string());
        }
        let Some(name) = self.source.path.file_name() else {
            return Err("verified compare source has no filename".to_string());
        };
        if self.target_path != self.destination_dir.join(name) {
            return Err("verified compare destination target mismatch".to_string());
        }
        if let DestinationCondition::Absent { parent_identity } = &self.target_condition
            && !parent_identity.same_object(&self.destination_dir_identity)
        {
            return Err("verified compare destination parent condition mismatch".to_string());
        }
        if let DestinationCondition::ExistingSourceInPlan { .. } = self.target_condition {
            return Err("invalid destination condition for compare transfer".to_string());
        }
        Ok(())
    }

    pub fn verify_filesystem(&self, cancelled: &dyn Fn() -> bool) -> Result<(), String> {
        self.validate_shape()?;
        self.source.verify(cancelled)?;
        verify_parent_identity(
            &self.destination_dir,
            &self.destination_dir_identity,
            cancelled,
        )?;
        let allowed = HashSet::new();
        self.target_condition
            .verify(&self.target_path, &allowed, cancelled)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum OperationPreconditions {
    VerifiedBatchRename(BatchRenamePreconditions),
    VerifiedDuplicateCleanup(DuplicateCleanupPreconditions),
    VerifiedRecovery(RecoveryPreconditions),
    VerifiedCompareTransfer(Box<CompareTransferPreconditions>),
}

impl OperationPreconditions {
    pub fn normalize_paths(&self) -> Self {
        fn norm(path: &Path) -> PathBuf {
            fsops::lexical_absolute(path)
        }
        fn norm_verified(v: &VerifiedPath) -> VerifiedPath {
            let mut out = v.clone();
            out.path = norm(&out.path);
            out
        }
        fn norm_dest(c: &DestinationCondition) -> DestinationCondition {
            match c {
                DestinationCondition::Absent { parent_identity } => DestinationCondition::Absent {
                    parent_identity: parent_identity.clone(),
                },
                DestinationCondition::ExistingSourceInPlan { parent_identity } => {
                    DestinationCondition::ExistingSourceInPlan {
                        parent_identity: parent_identity.clone(),
                    }
                }
                DestinationCondition::VerifiedExisting { path } => {
                    DestinationCondition::VerifiedExisting {
                        path: norm_verified(path),
                    }
                }
            }
        }
        match self {
            Self::VerifiedBatchRename(pre) => {
                let mut out = pre.clone();
                for entry in &mut out.entries {
                    entry.source = norm_verified(&entry.source);
                    entry.target = norm(&entry.target);
                    entry.destination = norm_dest(&entry.destination);
                }
                Self::VerifiedBatchRename(out)
            }
            Self::VerifiedDuplicateCleanup(pre) => {
                let mut out = pre.clone();
                for item in &mut out.items {
                    item.target = norm_verified(&item.target);
                }
                for retained in &mut out.retained {
                    retained.copy = norm_verified(&retained.copy);
                }
                Self::VerifiedDuplicateCleanup(out)
            }
            Self::VerifiedRecovery(pre) => {
                let mut out = pre.clone();
                for item in &mut out.items {
                    item.original_source = norm(&item.original_source);
                    item.original_target = norm(&item.original_target);
                    item.target = norm_verified(&item.target);
                    item.destination = match &item.destination {
                        RecoveryDestinationCondition::RestoreTo { path, condition } => {
                            RecoveryDestinationCondition::RestoreTo {
                                path: norm(path),
                                condition: norm_dest(condition),
                            }
                        }
                        RecoveryDestinationCondition::RetainOriginal { original } => {
                            RecoveryDestinationCondition::RetainOriginal {
                                original: norm_verified(original),
                            }
                        }
                    };
                }
                Self::VerifiedRecovery(out)
            }
            Self::VerifiedCompareTransfer(pre) => {
                let mut out = pre.clone();
                out.source = norm_verified(&out.source);
                out.destination_dir = norm(&out.destination_dir);
                out.target_path = norm(&out.target_path);
                out.target_condition = norm_dest(&out.target_condition);
                Self::VerifiedCompareTransfer(out)
            }
        }
    }
}
