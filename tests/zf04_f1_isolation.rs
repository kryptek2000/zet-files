//! ZF-04-F1 regression tests: kernel-enforced filesystem isolation for
//! preview/thumbnail workers, ffmpeg indirect-file rejection, PDF isolation
//! and fail-closed behavior when the private workspace/sandbox is unavailable.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tempfile::TempDir;
use zet_files::preview::{PreviewClient, PreviewData, PreviewEvent};
use zet_files::thumbnail::{THUMBNAIL_MAX_DIM, ThumbnailClient, ThumbnailEvent};

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct TestEnv {
    _guard: std::sync::MutexGuard<'static, ()>,
    _tmp: TempDir,
    root: PathBuf,
    state_dir: PathBuf,
    trash_dir: PathBuf,
    cache_dir: PathBuf,
}

impl TestEnv {
    fn new() -> Self {
        let guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("work");
        let state_dir = tmp.path().join("state");
        let trash_dir = tmp.path().join("trash");
        let cache_dir = tmp.path().join("cache");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&state_dir).unwrap();
        fs::create_dir_all(&trash_dir).unwrap();
        fs::create_dir_all(&cache_dir).unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&trash_dir, fs::Permissions::from_mode(0o700)).unwrap();
        unsafe {
            std::env::set_var("ZET_FILES_STATE_DIR", &state_dir);
            std::env::set_var("ZET_FILES_TRASH_DIR", &trash_dir);
            std::env::set_var("ZET_FILES_CACHE_DIR", &cache_dir);
        }
        Self {
            _guard: guard,
            _tmp: tmp,
            root,
            state_dir,
            trash_dir,
            cache_dir,
        }
    }
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        unsafe {
            std::env::remove_var("ZET_FILES_STATE_DIR");
            std::env::remove_var("ZET_FILES_TRASH_DIR");
            std::env::remove_var("ZET_FILES_CACHE_DIR");
        }
    }
}

fn worker_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_zet-files"))
}

fn decoder_available(name: &str) -> bool {
    ["/usr/bin", "/bin", "/usr/local/bin"]
        .iter()
        .any(|dir| Path::new(dir).join(name).is_file())
}

fn make_wav(sample_rate: u32, samples: &[i16]) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

fn generated_wav() -> Vec<u8> {
    let samples: Vec<i16> = (0..800)
        .map(|i| if (i / 8) % 2 == 0 { 9000 } else { -9000 })
        .collect();
    make_wav(8000, &samples)
}

fn make_pdf_two_pages() -> Vec<u8> {
    let objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 120] /Contents 4 0 R /Resources << /Font << /F1 6 0 R >> >> >>".to_vec(),
        {
            let stream = b"BT /F1 12 Tf 20 60 Td (Isolated PDF page one) Tj ET";
            let mut body = format!("<< /Length {} >>\nstream\n", stream.len()).into_bytes();
            body.extend_from_slice(stream);
            body.extend_from_slice(b"\nendstream");
            body
        },
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 120] /Contents 7 0 R /Resources << /Font << /F1 6 0 R >> >> >>".to_vec(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
        {
            let stream = b"BT /F1 12 Tf 20 60 Td (Isolated PDF page two) Tj ET";
            let mut body = format!("<< /Length {} >>\nstream\n", stream.len()).into_bytes();
            body.extend_from_slice(stream);
            body.extend_from_slice(b"\nendstream");
            body
        },
    ];
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
    out.extend_from_slice(b"0000000000 65535 f \n");
    for offset in &offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

fn wait_preview(client: &PreviewClient, want_id: u64) -> (PathBuf, Result<PreviewData, String>) {
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        assert!(Instant::now() < deadline, "preview timed out");
        client.begin_drain();
        while let Some(PreviewEvent::Loaded {
            request_id,
            path,
            result,
            ..
        }) = client.try_recv()
        {
            if request_id == want_id {
                return (path, result);
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wait_thumbnail(client: &ThumbnailClient, want_id: u64) -> ThumbnailEvent {
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        assert!(Instant::now() < deadline, "thumbnail timed out");
        client.begin_drain();
        while let Some(event) = client.try_recv() {
            let id = match &event {
                ThumbnailEvent::Ready(ready) => ready.request_id,
                ThumbnailEvent::Failed { request_id, .. } => *request_id,
            };
            if id == want_id {
                return event;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn parse_wire(bytes: &[u8]) -> serde_json::Value {
    assert!(bytes.len() >= 4, "worker produced no wire data");
    let len = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    assert!(
        len <= bytes.len().saturating_sub(4),
        "invalid wire header length"
    );
    serde_json::from_slice(&bytes[4..4 + len]).expect("valid worker wire JSON")
}

#[test]
fn ffmpeg_concat_cannot_read_sibling_absolute_or_symlink_files() {
    let env = TestEnv::new();
    if !decoder_available("ffprobe") {
        eprintln!("skipping ffmpeg concat assertions: ffprobe not installed");
        return;
    }
    let root = &env.root;
    fs::write(root.join("secret.wav"), generated_wav()).unwrap();
    std::os::unix::fs::symlink("secret.wav", root.join("link.wav")).unwrap();
    let secret_abs = root.join("secret.wav");
    let write = |name: &str, body: String| fs::write(root.join(name), body).unwrap();
    write(
        "evil-sibling.mp4",
        "ffconcat version 1.0\nfile 'secret.wav'\n".to_string(),
    );
    write(
        "evil-symlink.mp4",
        "ffconcat version 1.0\nfile 'link.wav'\n".to_string(),
    );
    write(
        "evil-absolute.mp4",
        format!(
            "ffconcat version 1.0\nfile '{}'\n",
            secret_abs.to_string_lossy()
        ),
    );
    write(
        "evil-fileurl.mp4",
        format!(
            "ffconcat version 1.0\nfile 'file://{}'\n",
            secret_abs.to_string_lossy()
        ),
    );

    let client = PreviewClient::spawn(|| {}, worker_bin());
    for (index, name) in [
        "evil-sibling.mp4",
        "evil-symlink.mp4",
        "evil-absolute.mp4",
        "evil-fileurl.mp4",
    ]
    .iter()
    .enumerate()
    {
        let request_id = index as u64 + 1;
        client.request(request_id, root.join(name), 1).unwrap();
        let (_, result) = wait_preview(&client, request_id);
        match result {
            Err(err) => {
                assert!(
                    err.contains("Permission denied")
                        || err.contains("Operation not permitted")
                        || err.contains("Unsafe file name"),
                    "unexpected isolation error for {name}: {err}"
                );
            }
            Ok(PreviewData::Unsupported { reason, .. }) => {
                assert!(reason.contains("decoder unavailable"), "{reason}");
            }
            Ok(other) => panic!("{name} escaped isolation and decoded: {other:?}"),
        }
    }

    // The selected input itself still previews normally (selected WAV).
    let request_id = 99;
    client
        .request(request_id, root.join("secret.wav"), 1)
        .unwrap();
    let (_, result) = wait_preview(&client, request_id);
    match result {
        Ok(PreviewData::Media {
            metadata, waveform, ..
        }) => {
            assert_eq!(metadata.format, "wav");
            assert!(!waveform.is_empty());
        }
        other => panic!("selected input preview failed under sandbox: {other:?}"),
    }
}

#[test]
fn thumbnail_and_pdf_workers_inherit_filesystem_isolation() {
    let env = TestEnv::new();
    let root = &env.root;

    // PDF preview under Landlock: poppler's runtime resources remain usable,
    // while the decoder shares the worker's restricted filesystem domain.
    let pdf = root.join("two-pages.pdf");
    fs::write(&pdf, make_pdf_two_pages()).unwrap();
    let client = PreviewClient::spawn(|| {}, worker_bin());
    client.request(101, pdf.clone(), 2).unwrap();
    let (_, result) = wait_preview(&client, 101);
    let has_poppler = decoder_available("pdfinfo") && decoder_available("pdftoppm");
    match result {
        Ok(PreviewData::Pdf {
            page, page_count, ..
        }) => {
            assert!(has_poppler);
            assert_eq!(page, 2);
            assert!(page_count >= 2);
        }
        Ok(PreviewData::Unsupported { reason, .. }) if !has_poppler => {
            assert!(reason.contains("decoder unavailable"), "{reason}");
        }
        other => panic!("isolated PDF preview failed unexpectedly: {other:?}"),
    }

    if decoder_available("ffmpeg") && decoder_available("ffprobe") {
        let secret_mp4 = root.join("secret-video.mp4");
        let generated = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=160x90:rate=8",
                "-t",
                "0.5",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&secret_mp4)
            .arg("-y")
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if generated && secret_mp4.is_file() {
            let evil = root.join("evil-video.mp4");
            fs::write(&evil, "ffconcat version 1.0\nfile 'secret-video.mp4'\n").unwrap();
            // Preview must fail through ffprobe's denied indirect open.
            client.request(102, evil.clone(), 1).unwrap();
            let (_, result) = wait_preview(&client, 102);
            assert!(
                result.is_err(),
                "video concat must not read sibling video: {result:?}"
            );
            // Thumbnail worker must not decode the sibling video poster.
            let thumbs = ThumbnailClient::spawn(|| {}, worker_bin());
            thumbs
                .request(
                    1,
                    1,
                    evil,
                    OsString::from("evil-video.mp4"),
                    THUMBNAIL_MAX_DIM,
                )
                .unwrap();
            let event = wait_thumbnail(&thumbs, 1);
            assert!(
                matches!(event, ThumbnailEvent::Failed { .. }),
                "evil concat thumbnail unexpectedly succeeded: {event:?}"
            );
        }
    }
    let _ = (&env.state_dir, &env.trash_dir, &env.cache_dir);
}

#[test]
fn workers_fail_closed_without_a_valid_private_workspace() {
    let env = TestEnv::new();
    let source = env.root.join("secret-source.txt");
    fs::write(&source, "must-not-be-decoded-without-isolation").unwrap();
    let bad_work = env.root.join("world-readable-work");
    fs::create_dir(&bad_work).unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&bad_work, fs::Permissions::from_mode(0o755)).unwrap();

    let output = Command::new(worker_bin())
        .arg("--preview-worker")
        .arg(&source)
        .arg("1")
        .arg(&bad_work)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "worker should emit an honest unsupported wire notice: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let wire = parse_wire(&output.stdout);
    assert_eq!(wire["kind"], "unsupported");
    let message = wire["message"].as_str().unwrap_or("");
    assert!(
        message.contains("Filesystem isolation unavailable"),
        "expected isolation failure notice, got: {message}"
    );
    assert!(
        wire["lines"]
            .as_array()
            .is_none_or(|lines| lines.is_empty()),
        "worker must not silently decode input when isolation fails"
    );

    let thumb = Command::new(worker_bin())
        .arg("--thumbnail-worker")
        .arg(&source)
        .arg("128")
        .arg(&bad_work)
        .output()
        .unwrap();
    assert!(!thumb.status.success(), "thumbnail worker must fail closed");
    let stderr = String::from_utf8_lossy(&thumb.stderr);
    assert!(
        stderr.contains("Filesystem isolation unavailable"),
        "thumbnail fail-closed message missing: {stderr}"
    );
    assert!(thumb.stdout.is_empty(), "no decoded payload may be emitted");
}
