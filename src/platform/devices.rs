//! Mounted filesystem/device discovery and unprivileged UDisks2 actions.
//!
//! Discovery reads `/proc/self/mountinfo` and `/sys/class/block`; capacity comes
//! from `statvfs(3)`. Mount/unmount/eject invoke the standard `udisksctl`
//! client directly with argv (never a shell, never sudo/elevated helpers) and
//! report busy, authorization-denied and disappeared-device failures honestly.

use std::ffi::{CString, OsString};
use std::fs;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::thread::{self, JoinHandle};

pub const COMMAND_QUEUE_CAPACITY: usize = 16;
pub const RESULT_QUEUE_CAPACITY: usize = 64;
pub const MAX_DEVICES: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub device: PathBuf,
    pub name: String,
    pub mount_point: Option<PathBuf>,
    pub fstype: Option<String>,
    pub total_bytes: Option<u64>,
    pub available_bytes: Option<u64>,
    pub removable: bool,
    pub is_mounted: bool,
}

impl DeviceInfo {
    pub fn display_name(&self) -> String {
        if self.name.is_empty() {
            self.device
                .file_name()
                .map(crate::fs::sanitize_os_str)
                .unwrap_or_else(|| crate::fs::sanitize_os_str(self.device.as_os_str()))
        } else {
            self.name.clone()
        }
    }

    pub fn capacity_summary(&self) -> String {
        match (self.total_bytes, self.available_bytes) {
            (Some(total), Some(avail)) if self.is_mounted => format!(
                "{} free of {}",
                crate::fs::format_size_column(avail),
                crate::fs::format_size_column(total)
            ),
            (Some(total), _) => format!("{} total", crate::fs::format_size_column(total)),
            _ => "Capacity unknown".to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceActionKind {
    Mount,
    Unmount,
    Eject,
}

impl DeviceActionKind {
    pub fn verb(self) -> &'static str {
        match self {
            Self::Mount => "Mount",
            Self::Unmount => "Unmount",
            Self::Eject => "Eject",
        }
    }
}

#[derive(Debug)]
pub enum DeviceEvent {
    List {
        request_id: u64,
        devices: Vec<DeviceInfo>,
    },
    ActionResult {
        request_id: u64,
        kind: DeviceActionKind,
        device: PathBuf,
        result: Result<String, String>,
    },
}

enum DeviceCommand {
    Refresh {
        request_id: u64,
    },
    Action {
        request_id: u64,
        kind: DeviceActionKind,
        device: PathBuf,
        mount_point: Option<PathBuf>,
    },
}

pub struct DeviceClient {
    commands: SyncSender<DeviceCommand>,
    results: Receiver<DeviceEvent>,
    wake_pending: Arc<AtomicBool>,
    _worker: JoinHandle<()>,
}

impl DeviceClient {
    pub fn spawn(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (cmd_tx, cmd_rx) = sync_channel::<DeviceCommand>(COMMAND_QUEUE_CAPACITY);
        let (res_tx, res_rx) = sync_channel::<DeviceEvent>(RESULT_QUEUE_CAPACITY);
        let wake_pending = Arc::new(AtomicBool::new(false));
        let worker_wake_pending = Arc::clone(&wake_pending);
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let worker = thread::Builder::new()
            .name("zet-files-devices".to_string())
            .spawn(move || {
                let send = |event: DeviceEvent| {
                    if res_tx.send(event).is_ok()
                        && !worker_wake_pending.swap(true, Ordering::AcqRel)
                    {
                        wake();
                    }
                };
                while let Ok(command) = cmd_rx.recv() {
                    match command {
                        DeviceCommand::Refresh { request_id } => {
                            let devices = discover_devices();
                            send(DeviceEvent::List {
                                request_id,
                                devices,
                            });
                        }
                        DeviceCommand::Action {
                            request_id,
                            kind,
                            device,
                            mount_point,
                        } => {
                            let result = run_device_action(kind, &device, mount_point.as_deref());
                            send(DeviceEvent::ActionResult {
                                request_id,
                                kind,
                                device,
                                result,
                            });
                        }
                    }
                }
            })
            .expect("spawn devices worker");
        Self {
            commands: cmd_tx,
            results: res_rx,
            wake_pending,
            _worker: worker,
        }
    }

    pub fn refresh(&self, request_id: u64) -> Result<(), String> {
        self.send(DeviceCommand::Refresh { request_id })
    }

    pub fn action(
        &self,
        request_id: u64,
        kind: DeviceActionKind,
        device: PathBuf,
        mount_point: Option<PathBuf>,
    ) -> Result<(), String> {
        self.send(DeviceCommand::Action {
            request_id,
            kind,
            device,
            mount_point,
        })
    }

    fn send(&self, command: DeviceCommand) -> Result<(), String> {
        match self.commands.try_send(command) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => Err("Device worker is busy; try again".to_string()),
            Err(TrySendError::Disconnected(_)) => Err("Device worker is unavailable".to_string()),
        }
    }

    pub fn begin_drain(&self) {
        self.wake_pending.store(false, Ordering::Release);
    }

    pub fn try_recv(&self) -> Option<DeviceEvent> {
        self.results.try_recv().ok()
    }
}

fn unescape_mountinfo_bytes(field: &str) -> Vec<u8> {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1..=i + 3]
                .iter()
                .all(|b| (b'0'..=b'7').contains(b))
        {
            let val =
                (bytes[i + 1] - b'0') * 64 + (bytes[i + 2] - b'0') * 8 + (bytes[i + 3] - b'0');
            out.push(val);
            i += 4;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

fn is_pseudo_fstype(fstype: &str) -> bool {
    matches!(
        fstype,
        "proc"
            | "sysfs"
            | "tmpfs"
            | "devtmpfs"
            | "devpts"
            | "cgroup"
            | "cgroup2"
            | "pstore"
            | "securityfs"
            | "tracefs"
            | "debugfs"
            | "configfs"
            | "fusectl"
            | "mqueue"
            | "hugetlbfs"
            | "rpc_pipefs"
            | "autofs"
            | "binfmt_misc"
            | "nsfs"
            | "overlay"
            | "squashfs"
            | "bpf"
    )
}

#[derive(Debug, Clone)]
struct MountRecord {
    device: PathBuf,
    mount_point: PathBuf,
    fstype: String,
}

fn parse_mount_records(mountinfo: &str) -> Vec<MountRecord> {
    let mut out = Vec::new();
    for line in mountinfo.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 10 {
            continue;
        }
        let Some(sep) = fields.iter().position(|f| *f == "-") else {
            continue;
        };
        if sep + 2 >= fields.len() {
            continue;
        }
        let mount_point = PathBuf::from(OsString::from_vec(unescape_mountinfo_bytes(fields[4])));
        let fstype = fields[sep + 1].to_string();
        let source = PathBuf::from(OsString::from_vec(unescape_mountinfo_bytes(
            fields[sep + 2],
        )));
        if is_pseudo_fstype(&fstype) {
            continue;
        }
        let source_bytes = source.as_os_str().as_bytes();
        let is_block = source_bytes.starts_with(b"/dev/");
        if !is_block {
            continue;
        }
        if !source_bytes.starts_with(b"/dev/") || mount_point.as_os_str().is_empty() {
            continue;
        }
        out.push(MountRecord {
            device: source,
            mount_point,
            fstype,
        });
    }
    out
}

fn statvfs_capacity(mount_point: &Path) -> Option<(u64, u64)> {
    let c = CString::new(mount_point.as_os_str().as_bytes()).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(c.as_ptr(), &mut stat) };
    if rc != 0 {
        return None;
    }
    let unit = if stat.f_frsize > 0 {
        stat.f_frsize as u64
    } else {
        stat.f_bsize as u64
    };
    let total = (stat.f_blocks as u64).saturating_mul(unit);
    let available = (stat.f_bavail as u64).saturating_mul(unit);
    Some((total, available))
}

fn sys_block_read_text(sys_block: &Path, name: &str, file: &str) -> Option<String> {
    let path = sys_block.join(name).join(file);
    fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

fn sys_block_model(sys_block: &Path, name: &str) -> Option<String> {
    if let Some(model) = sys_block_read_text(sys_block, name, "device/model")
        && !model.is_empty()
    {
        return Some(model);
    }
    // Partitions often expose model on their parent block directory.
    let link = sys_block.join(name);
    let canonical = fs::canonicalize(&link).ok()?;
    let parent = canonical.parent()?;
    let model = fs::read_to_string(parent.join("device/model")).ok()?;
    let model = model.trim();
    if model.is_empty() {
        None
    } else {
        Some(model.to_string())
    }
}

fn sys_block_removable(sys_block: &Path, name: &str) -> bool {
    if sys_block_read_text(sys_block, name, "removable").as_deref() == Some("1") {
        return true;
    }
    let link = sys_block.join(name);
    if let Ok(canonical) = fs::canonicalize(&link)
        && let Some(parent) = canonical.parent()
        && let Ok(text) = fs::read_to_string(parent.join("removable"))
    {
        return text.trim() == "1";
    }
    false
}

fn sys_block_size(sys_block: &Path, name: &str) -> Option<u64> {
    let text = sys_block_read_text(sys_block, name, "size")?;
    let sectors: u64 = text.parse().ok()?;
    if sectors == 0 {
        return None;
    }
    Some(sectors.saturating_mul(512))
}

/// Testable discovery over supplied mountinfo/sysfs data and a capacity source.
pub fn discover_devices_from(
    mountinfo: &str,
    sys_block: &Path,
    capacity_fn: &dyn Fn(&Path) -> Option<(u64, u64)>,
) -> Vec<DeviceInfo> {
    let records = parse_mount_records(mountinfo);
    let mut out: Vec<DeviceInfo> = Vec::new();
    let mut mounted_devices: Vec<PathBuf> = Vec::new();
    for record in records {
        if out.len() >= MAX_DEVICES {
            break;
        }
        let base = record
            .device
            .file_name()
            .map(crate::fs::sanitize_os_str)
            .unwrap_or_else(|| crate::fs::sanitize_os_str(record.device.as_os_str()));
        let model = sys_block_model(sys_block, &base);
        let name = match model {
            Some(model) if !model.is_empty() => format!("{model} · {base}"),
            _ => base.clone(),
        };
        let (total, available) = match capacity_fn(&record.mount_point) {
            Some((t, a)) => (Some(t), Some(a)),
            None => (None, None),
        };
        let removable = sys_block_removable(sys_block, &base);
        mounted_devices.push(record.device.clone());
        out.push(DeviceInfo {
            device: record.device,
            name,
            mount_point: Some(record.mount_point),
            fstype: Some(record.fstype),
            total_bytes: total,
            available_bytes: available,
            removable,
            is_mounted: true,
        });
    }
    if let Ok(read) = fs::read_dir(sys_block) {
        let mut extra = Vec::new();
        for entry in read.flatten() {
            let name = entry.file_name();
            let name_text = name.to_string_lossy().to_string();
            if name_text.starts_with("loop")
                || name_text.starts_with("ram")
                || name_text.starts_with("zram")
                || name_text.starts_with("dm-")
                || name_text.starts_with("md")
                || name_text.starts_with("sr")
            {
                continue;
            }
            let device = PathBuf::from("/dev").join(&name);
            if mounted_devices.contains(&device) || out.iter().any(|d| d.device == device) {
                continue;
            }
            let Some(total) = sys_block_size(sys_block, &name_text) else {
                continue;
            };
            let removable = sys_block_removable(sys_block, &name_text);
            let model = sys_block_model(sys_block, &name_text);
            let label = if model.is_some() || removable {
                match model {
                    Some(model) if !model.is_empty() => format!("{model} · {name_text}"),
                    _ => name_text.clone(),
                }
            } else if sys_block_read_text(sys_block, &name_text, "partition").is_some() {
                name_text.clone()
            } else {
                continue;
            };
            extra.push(DeviceInfo {
                device,
                name: label,
                mount_point: None,
                fstype: None,
                total_bytes: Some(total),
                available_bytes: None,
                removable,
                is_mounted: false,
            });
        }
        extra.sort_by(|a, b| a.device.cmp(&b.device));
        for device in extra {
            if out.len() >= MAX_DEVICES {
                break;
            }
            out.push(device);
        }
    }
    out.sort_by(|a, b| {
        b.is_mounted
            .cmp(&a.is_mounted)
            .then_with(|| a.device.cmp(&b.device))
    });
    out
}

pub fn discover_devices() -> Vec<DeviceInfo> {
    let mountinfo = fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    discover_devices_from(&mountinfo, Path::new("/sys/class/block"), &statvfs_capacity)
}

fn udisks_argv(kind: DeviceActionKind, device: &Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec![OsString::from(match kind {
        DeviceActionKind::Mount => "mount",
        DeviceActionKind::Unmount => "unmount",
        DeviceActionKind::Eject => "power-off",
    })];
    args.push(OsString::from("--block-device"));
    args.push(device.as_os_str().to_os_string());
    args.push(OsString::from("--no-user-interaction"));
    args
}

pub fn classify_udisks_failure(stderr: &str, device_present: bool) -> String {
    let lower = stderr.to_ascii_lowercase();
    if !device_present
        || lower.contains("not found")
        || lower.contains("does not exist")
        || lower.contains("no such object")
        || lower.contains("unknown object")
    {
        return "Device is no longer available (it may have been removed)".to_string();
    }
    if lower.contains("busy") || lower.contains("target is busy") || lower.contains("mounted") {
        return "Device is busy — close applications using it and try again".to_string();
    }
    if lower.contains("not authorized")
        || lower.contains("authorization")
        || lower.contains("authentication")
        || lower.contains("polkit")
        || lower.contains("permission denied")
    {
        return "Authorization denied — UDisks2/polkit did not authorize this action".to_string();
    }
    let trimmed = stderr.trim();
    if trimmed.is_empty() {
        "UDisks2 action failed".to_string()
    } else {
        let short: String = trimmed.chars().take(320).collect();
        format!("UDisks2 action failed: {short}")
    }
}

fn run_udisks_with(
    kind: DeviceActionKind,
    device: &Path,
    runner: &mut dyn FnMut(&[OsString]) -> std::io::Result<std::process::Output>,
    device_check: &dyn Fn() -> bool,
) -> Result<String, String> {
    if !device_check() {
        return Err("Device is no longer available (it may have been removed)".to_string());
    }
    let args = udisks_argv(kind, device);
    let output = runner(&args).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            "UDisks2 client (`udisksctl`) is not installed".to_string()
        } else {
            format!("Could not run udisksctl: {err}")
        }
    })?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if output.status.success() {
        let msg = if stdout.is_empty() {
            format!("{} completed", kind.verb())
        } else {
            stdout.lines().next().unwrap_or("").to_string()
        };
        Ok(msg)
    } else {
        let present = device_check();
        Err(classify_udisks_failure(&stderr, present))
    }
}

pub fn run_device_action(
    kind: DeviceActionKind,
    device: &Path,
    mount_point: Option<&Path>,
) -> Result<String, String> {
    let check_device = || {
        if kind == DeviceActionKind::Unmount {
            device.exists() || mount_point.is_some_and(|p| p.exists())
        } else {
            device.exists()
        }
    };
    if !check_device() {
        return Err("Device is no longer available (it may have been removed)".to_string());
    }
    let mut runner = |args: &[OsString]| {
        let mut command = Command::new("udisksctl");
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command.output()
    };
    run_udisks_with(kind, device, &mut runner, &check_device)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mountinfo_and_discovers_capacity_and_unmounted_devices() {
        let tmp = tempfile::tempdir().unwrap();
        let sys = tmp.path().join("sysblock");
        for (name, size, removable, model) in [
            ("sdb1", "2097152", "1", "USB Stick"),
            ("sdc", "4194304", "0", ""),
        ] {
            let dir = sys.join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("size"), format!("{size}\n")).unwrap();
            fs::write(dir.join("removable"), format!("{removable}\n")).unwrap();
            if name == "sdb1" {
                fs::write(dir.join("partition"), "1\n").unwrap();
            }
            if !model.is_empty() {
                fs::create_dir_all(dir.join("device")).unwrap();
                fs::write(dir.join("device/model"), format!("{model}\n")).unwrap();
            }
        }
        let mountinfo = "28 34 0:26 / /proc rw - proc proc rw\n\
                         99 34 8:17 / /media/usb rw - vfat /dev/sdb1 rw\n\
                         100 34 8:32 / /mnt/data rw - ext4 /dev/sdc rw\n";
        let capacity = |p: &Path| {
            if p == Path::new("/media/usb") {
                Some((1000, 400))
            } else {
                None
            }
        };
        let devices = discover_devices_from(mountinfo, &sys, &capacity);
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[0].device, PathBuf::from("/dev/sdb1"));
        assert!(devices[0].is_mounted);
        assert!(devices[0].removable);
        assert_eq!(
            devices[0].mount_point.as_deref(),
            Some(Path::new("/media/usb"))
        );
        assert_eq!(devices[0].available_bytes, Some(400));
        assert_eq!(devices[0].name, "USB Stick · sdb1");
        // /dev/sdc is mounted (mountinfo) and not duplicated as unmounted.
        assert_eq!(devices[1].device, PathBuf::from("/dev/sdc"));
        assert!(devices[1].mount_point.is_some());
    }

    #[test]
    fn unmatched_block_devices_are_available_and_filtered() {
        let tmp = tempfile::tempdir().unwrap();
        let sys = tmp.path().join("sysblock");
        for (name, size, removable) in [
            ("sdd1", "1000", "1"),
            ("loop0", "50", "0"),
            ("sde", "2500", "0"),
        ] {
            let dir = sys.join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("size"), format!("{size}\n")).unwrap();
            fs::write(dir.join("removable"), format!("{removable}\n")).unwrap();
            if name == "sdd1" {
                fs::write(dir.join("partition"), "1\n").unwrap();
            }
        }
        let devices = discover_devices_from("", &sys, &|_| None);
        assert_eq!(
            devices.len(),
            1,
            "removable partition included, loop filtered"
        );
        assert_eq!(devices[0].device, PathBuf::from("/dev/sdd1"));
        assert!(!devices[0].is_mounted);
        assert_eq!(devices[0].total_bytes, Some(1000 * 512));
        assert_eq!(devices[0].available_bytes, None);
    }

    #[test]
    fn udisks_actions_use_direct_safe_argv_and_classify_failures() {
        let dev = Path::new("/dev/sdz1");
        assert_eq!(
            udisks_argv(DeviceActionKind::Mount, dev),
            vec![
                OsString::from("mount"),
                OsString::from("--block-device"),
                OsString::from("/dev/sdz1"),
                OsString::from("--no-user-interaction")
            ]
        );
        assert_eq!(
            udisks_argv(DeviceActionKind::Unmount, dev)[0],
            OsString::from("unmount")
        );
        assert_eq!(
            udisks_argv(DeviceActionKind::Eject, dev)[0],
            OsString::from("power-off")
        );
        assert!(classify_udisks_failure("Error: target is busy", true).contains("busy"));
        assert!(
            classify_udisks_failure("Error: Not authorized to perform operation", true)
                .contains("Authorization denied")
        );
        assert!(
            classify_udisks_failure("Error: no such object", false).contains("no longer available")
        );
        // Unexpected device removal before the action is checked before running.
        let mut called = false;
        let mut runner = |_: &[OsString]| {
            called = true;
            Err(std::io::Error::other("should not run"))
        };
        let err =
            run_udisks_with(DeviceActionKind::Eject, dev, &mut runner, &|| false).unwrap_err();
        assert!(err.contains("no longer available"));
        assert!(!called);
        let mut success = |_: &[OsString]| {
            Ok(std::process::Output {
                status: std::os::unix::process::ExitStatusExt::from_raw(0),
                stdout: b"Mounted /dev/sdz1 at /media/x\n".to_vec(),
                stderr: Vec::new(),
            })
        };
        let msg = run_udisks_with(DeviceActionKind::Mount, dev, &mut success, &|| true).unwrap();
        assert!(msg.contains("Mounted"));
    }
}
