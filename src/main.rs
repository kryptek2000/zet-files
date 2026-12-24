use std::path::PathBuf;
use std::time::Instant;

use winit::event_loop::{ControlFlow, EventLoop};

use zet_files::app::{App, AppOptions, CaptureMenu, CaptureOptions, OverlayChoice};
use zet_files::state::ViewMode;
use zet_files::theme::load_current_theme;

const HELP: &str = "ZET Files — native everyday file manager (ZF-04)

USAGE:
    zet-files [OPTIONS] [DIRECTORY]

Opens the native ZET Files window at DIRECTORY (default: $HOME, or restores the
previous session tabs when no DIRECTORY is given).

OPTIONS:
    --print-theme            Print the resolved Omarchy palette and fallback state, then exit
    --capture <PNG>          Render the real scene offscreen to PNG after the folder loads
    --capture-size <WxH>     Logical capture size (default 1440x900)
    --capture-scale <S>      Output scale for capture, e.g. 1.5 (default 1.5)
    --select-index <N>       Select the Nth visible entry for the capture
    --select-indices <A,B>   Select multiple visible entries for the capture
    --select-all             Select all visible entries for the capture
    --overlay <none|rail|inspector>  Open a responsive overlay drawer for the capture
    --capture-menu <entry|empty>     Open a context menu for the capture
    --capture-tab <DIR>      Open an additional tab for the capture (repeatable)
    --capture-search <TEXT>  Activate quick search with TEXT for the capture
    --capture-properties     Open properties for the capture
    --capture-archive <FILE> Open archive browser for the capture
    --capture-openwith <FILE> Open With chooser for the capture
    --view <list|grid>       Initial view for this session (saved preferences are
                             used by default; toggling in the UI persists them)
    --show-hidden            Show dotfiles for this session (Ctrl+H toggles)
    --benchmark-json <PATH>  Run the automated listing/idle/scroll/navigation benchmark,
                             write JSON metrics to PATH and exit
    --probe-clipboard-read   Read the Wayland clipboard through winit and print it, then exit
    --window-size <WxH>      Initial logical window size for live runs (default 1280x800)
    --copy-benchmark <SRC>   Headless copy benchmark: copy SRC into --copy-benchmark-dest
    --copy-benchmark-dest <DIR>  Destination folder for --copy-benchmark (must exist)
    --benchmark-zf04-json <PATH>  Headless ZF-04 preview/thumbnail/Navigator benchmark for
                             a disposable fixture directory (see tools/bench/bench_zf04.py)
    --benchmark-zf05-json <PATH>  Headless ZF-05 duplicate/storage/compare/collections benchmark
                             for a disposable fixture directory
    -h, --help               Show this help
    -V, --version            Show version

ENVIRONMENT:
    ZET_FILES_THEME_DIR      Read-only override pointing at an Omarchy theme directory
                             (default: $XDG_STATE_HOME/omarchy/current/theme)
    ZET_FILES_CONFIG_DIR     Override directory for app-owned preferences
                             (default: $XDG_CONFIG_HOME/zet-files/config.toml)

ZF-03 features include native tabs/session restore, bookmarks/recents, quick
filename search, XDG default-open/Open With, properties with async directory
sizes, device discovery/UDisks2 actions, bounded TAR/TGZ/ZIP browsing and safe
extraction through the ZF-02 operation engine, and a native desktop entry
(packaging/). Trash uses freedesktop semantics; permanent deletion is not
implemented. Omarchy/Hyprland configuration is never modified and ZET Files
never installs itself as a default file manager or changes global bindings.";

fn print_theme() {
    let theme = load_current_theme();
    let p = &theme.palette;
    println!("theme: {}", theme.label());
    println!("origin: {}", theme.origin_detail());
    println!("mode: {}", if p.is_light { "light" } else { "dark" });
    println!(
        "palette: window={} panel={} text={} muted={} accent={} accent2={} selection={} border={} error={}",
        p.window_bg.to_hex(),
        p.panel.to_hex(),
        p.text.to_hex(),
        p.text_muted.to_hex(),
        p.accent.to_hex(),
        p.accent_secondary.to_hex(),
        p.selection_left.to_hex(),
        p.panel_border.to_hex(),
        p.error.to_hex(),
    );
    if theme.is_fallback() {
        println!("fallback: true");
    } else {
        println!("fallback: false");
    }
}

fn parse_size_f64(value: &str) -> Result<(f64, f64), String> {
    let (w, h) = value
        .split_once(['x', 'X'])
        .ok_or_else(|| format!("expected WxH, got {value:?}"))?;
    let w: f64 = w.parse().map_err(|_| format!("invalid width {w:?}"))?;
    let h: f64 = h.parse().map_err(|_| format!("invalid height {h:?}"))?;
    if w <= 0.0 || h <= 0.0 {
        return Err("size must be positive".to_string());
    }
    Ok((w, h))
}

fn parse_size_u32(value: &str) -> Result<(u32, u32), String> {
    let (w, h) = parse_size_f64(value)?;
    Ok((w.round() as u32, h.round() as u32))
}

fn main() {
    let raw_args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if raw_args.get(1).and_then(|a| a.to_str()) == Some("--preview-worker") {
        let Some(path) = raw_args.get(2) else {
            eprintln!("--preview-worker requires a path");
            std::process::exit(2);
        };
        let page = raw_args
            .get(3)
            .and_then(|a| a.to_str())
            .and_then(|a| a.parse::<usize>().ok())
            .unwrap_or(1);
        let work_dir = raw_args.get(4).map(std::path::PathBuf::from);
        let code =
            zet_files::preview::worker_main(std::path::Path::new(path), page, work_dir.as_deref());
        std::process::exit(code);
    }
    if raw_args.get(1).and_then(|a| a.to_str()) == Some("--thumbnail-worker") {
        let Some(path) = raw_args.get(2) else {
            eprintln!("--thumbnail-worker requires a path");
            std::process::exit(2);
        };
        let max_dim = raw_args
            .get(3)
            .and_then(|a| a.to_str())
            .and_then(|a| a.parse::<u32>().ok())
            .unwrap_or(zet_files::thumbnail::THUMBNAIL_MAX_DIM);
        let work_dir = raw_args.get(4).map(std::path::PathBuf::from);
        let code = zet_files::thumbnail::worker_main(
            std::path::Path::new(path),
            max_dim,
            work_dir.as_deref(),
        );
        std::process::exit(code);
    }
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let mut options = AppOptions::default();
    let mut capture_path: Option<PathBuf> = None;
    let mut capture_width = 1440u32;
    let mut capture_height = 900u32;
    let mut capture_scale = 1.5f32;
    let mut select_index: Option<usize> = None;
    let mut select_indices: Vec<usize> = Vec::new();
    let mut select_all = false;
    let mut capture_menu: Option<CaptureMenu> = None;
    let mut capture_tabs: Vec<PathBuf> = Vec::new();
    let mut capture_search: Option<String> = None;
    let mut capture_properties = false;
    let mut capture_archive: Option<PathBuf> = None;
    let mut capture_openwith: Option<PathBuf> = None;
    let mut capture_commander = false;
    let mut capture_power: Option<zet_files::power::PowerTab> = None;
    let mut capture_commander_right: Option<PathBuf> = None;
    let mut capture_lens = false;
    let mut capture_lens_page: usize = 1;
    let mut capture_navigator: Option<String> = None;
    let mut capture_content: Option<String> = None;
    let mut capture_nav_root: Option<PathBuf> = None;
    let mut capture_palette: Option<String> = None;
    let mut capture_thumbnails = false;
    let mut benchmark_zf04_json: Option<PathBuf> = None;
    let mut benchmark_zf05_json: Option<PathBuf> = None;
    let mut overlay = OverlayChoice::None;
    let mut copy_benchmark: Option<PathBuf> = None;
    let mut copy_benchmark_dest: Option<PathBuf> = None;
    let mut positional: Option<PathBuf> = None;

    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        let Some(flag) = arg.to_str() else {
            if positional.is_none() {
                positional = Some(PathBuf::from(arg));
                continue;
            }
            eprintln!("zet-files: unexpected argument {:?}", arg);
            std::process::exit(2);
        };
        let mut need_value = |name: &str| -> std::ffi::OsString {
            match args.next() {
                Some(value) => value,
                None => {
                    eprintln!("zet-files: {name} requires a value");
                    std::process::exit(2);
                }
            }
        };
        match flag {
            "-h" | "--help" => {
                println!("{HELP}");
                return;
            }
            "-V" | "--version" => {
                println!("zet-files {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--print-theme" => {
                print_theme();
                return;
            }
            "--capture" => {
                capture_path = Some(PathBuf::from(need_value("--capture")));
            }
            "--capture-size" => {
                let value = need_value("--capture-size");
                match value.to_str().map(parse_size_u32) {
                    Some(Ok((w, h))) => {
                        capture_width = w;
                        capture_height = h;
                    }
                    _ => {
                        eprintln!("zet-files: invalid --capture-size {:?}", value);
                        std::process::exit(2);
                    }
                }
            }
            "--capture-scale" => {
                let value = need_value("--capture-scale");
                match value.to_str().and_then(|v| v.parse::<f32>().ok()) {
                    Some(scale) if scale > 0.0 && scale <= 8.0 => capture_scale = scale,
                    _ => {
                        eprintln!("zet-files: invalid --capture-scale {:?}", value);
                        std::process::exit(2);
                    }
                }
            }
            "--select-index" => {
                let value = need_value("--select-index");
                match value.to_str().and_then(|v| v.parse::<usize>().ok()) {
                    Some(index) => select_index = Some(index),
                    None => {
                        eprintln!("zet-files: invalid --select-index {:?}", value);
                        std::process::exit(2);
                    }
                }
            }
            "--select-indices" => {
                let value = need_value("--select-indices");
                let mut parsed = Vec::new();
                let Some(text) = value.to_str() else {
                    eprintln!("zet-files: invalid --select-indices {:?}", value);
                    std::process::exit(2);
                };
                for part in text.split(',').filter(|p| !p.is_empty()) {
                    match part.parse::<usize>() {
                        Ok(index) => parsed.push(index),
                        Err(_) => {
                            eprintln!("zet-files: invalid --select-indices {:?}", value);
                            std::process::exit(2);
                        }
                    }
                }
                if parsed.is_empty() {
                    eprintln!("zet-files: invalid --select-indices {:?}", value);
                    std::process::exit(2);
                }
                select_indices = parsed;
            }
            "--select-all" => select_all = true,
            "--capture-tab" => {
                capture_tabs.push(PathBuf::from(need_value("--capture-tab")));
            }
            "--capture-search" => {
                let value = need_value("--capture-search");
                match value.to_str() {
                    Some(text) => capture_search = Some(text.to_string()),
                    None => {
                        eprintln!("zet-files: --capture-search expects UTF-8 text");
                        std::process::exit(2);
                    }
                }
            }
            "--capture-properties" => capture_properties = true,
            "--capture-archive" => {
                capture_archive = Some(PathBuf::from(need_value("--capture-archive")));
            }
            "--capture-openwith" => {
                capture_openwith = Some(PathBuf::from(need_value("--capture-openwith")));
            }
            "--capture-power" => {
                let value = need_value("--capture-power");
                let Some(text) = value.to_str() else {
                    eprintln!("zet-files: invalid --capture-power value");
                    std::process::exit(2);
                };
                match zet_files::power::PowerTab::parse(text) {
                    Some(tab) => capture_power = Some(tab),
                    None => {
                        eprintln!("zet-files: invalid --capture-power {text:?}");
                        std::process::exit(2);
                    }
                }
            }
            "--capture-commander" => capture_commander = true,
            "--capture-commander-right" => {
                capture_commander = true;
                capture_commander_right =
                    Some(PathBuf::from(need_value("--capture-commander-right")));
            }
            "--capture-lens" => capture_lens = true,
            "--capture-lens-page" => {
                let value = need_value("--capture-lens-page");
                capture_lens_page = value
                    .to_str()
                    .and_then(|v| v.parse::<usize>().ok())
                    .filter(|v| *v > 0)
                    .unwrap_or_else(|| {
                        eprintln!("zet-files: invalid --capture-lens-page value");
                        std::process::exit(2);
                    });
            }
            "--capture-navigator" => {
                let value = need_value("--capture-navigator");
                match value.to_str() {
                    Some(text) => capture_navigator = Some(text.to_string()),
                    None => {
                        eprintln!("zet-files: --capture-navigator expects UTF-8 text");
                        std::process::exit(2);
                    }
                }
            }
            "--capture-content-search" => {
                let value = need_value("--capture-content-search");
                match value.to_str() {
                    Some(text) => capture_content = Some(text.to_string()),
                    None => {
                        eprintln!("zet-files: --capture-content-search expects UTF-8 text");
                        std::process::exit(2);
                    }
                }
            }
            "--capture-navigator-root" => {
                capture_nav_root = Some(PathBuf::from(need_value("--capture-navigator-root")));
            }
            "--capture-palette" => {
                let value = need_value("--capture-palette");
                match value.to_str() {
                    Some(text) => capture_palette = Some(text.to_string()),
                    None => {
                        eprintln!("zet-files: --capture-palette expects UTF-8 text");
                        std::process::exit(2);
                    }
                }
            }
            "--capture-thumbnails" => capture_thumbnails = true,
            "--benchmark-zf04-json" => {
                benchmark_zf04_json = Some(PathBuf::from(need_value("--benchmark-zf04-json")));
            }
            "--benchmark-zf05-json" => {
                benchmark_zf05_json = Some(PathBuf::from(need_value("--benchmark-zf05-json")));
            }
            "--capture-menu" => {
                let value = need_value("--capture-menu");
                capture_menu = match value.to_str() {
                    Some("entry") => Some(CaptureMenu::Entry),
                    Some("empty") => Some(CaptureMenu::Empty),
                    _ => {
                        eprintln!("zet-files: --capture-menu expects entry or empty");
                        std::process::exit(2);
                    }
                };
            }
            "--view" => {
                let value = need_value("--view");
                options.view_override = match value.to_str().and_then(ViewMode::parse) {
                    Some(view) => Some(view),
                    None => {
                        eprintln!("zet-files: --view expects list or grid");
                        std::process::exit(2);
                    }
                };
            }
            "--show-hidden" => options.show_hidden_override = Some(true),
            "--overlay" => {
                let value = need_value("--overlay");
                overlay = match value.to_str() {
                    Some("none") => OverlayChoice::None,
                    Some("rail") => OverlayChoice::Rail,
                    Some("inspector") => OverlayChoice::Inspector,
                    _ => {
                        eprintln!("zet-files: --overlay expects none, rail or inspector");
                        std::process::exit(2);
                    }
                };
            }
            "--benchmark-json" => {
                options.benchmark_json = Some(PathBuf::from(need_value("--benchmark-json")));
            }
            "--probe-clipboard-read" => options.probe_clipboard_read = true,
            "--copy-benchmark" => {
                copy_benchmark = Some(PathBuf::from(need_value("--copy-benchmark")));
            }
            "--copy-benchmark-dest" => {
                copy_benchmark_dest = Some(PathBuf::from(need_value("--copy-benchmark-dest")));
            }
            "--window-size" => {
                let value = need_value("--window-size");
                match value.to_str().map(parse_size_f64) {
                    Some(Ok((w, h))) => options.window_logical_size = Some((w, h)),
                    _ => {
                        eprintln!("zet-files: invalid --window-size {:?}", value);
                        std::process::exit(2);
                    }
                }
            }
            other if other.starts_with("--") => {
                eprintln!("zet-files: unknown option {other} (try --help)");
                std::process::exit(2);
            }
            _ => {
                if positional.is_none() {
                    positional = Some(PathBuf::from(arg));
                } else {
                    eprintln!("zet-files: unexpected argument {flag}");
                    std::process::exit(2);
                }
            }
        }
    }

    options.start_dir = positional;
    if let Some(path) = capture_path {
        options.capture = Some(CaptureOptions {
            path,
            width: capture_width,
            height: capture_height,
            scale: capture_scale,
            select_index,
            select_indices,
            select_all,
            overlay,
            menu: capture_menu,
            tabs: capture_tabs,
            search: capture_search,
            properties: capture_properties,
            archive: capture_archive,
            open_with: capture_openwith,
            commander: capture_commander,
            commander_right: capture_commander_right,
            lens: capture_lens,
            lens_page: capture_lens_page,
            navigator_query: capture_navigator.or(capture_content.clone()),
            navigator_content: capture_content.is_some(),
            navigator_root: capture_nav_root,
            palette_query: capture_palette,
            wait_thumbnails: capture_thumbnails,
            power: capture_power,
        });
    }

    if let Some(out_json) = benchmark_zf05_json {
        let Some(fixture) = options.start_dir.clone() else {
            eprintln!("zet-files: --benchmark-zf05-json requires a fixture directory");
            std::process::exit(2);
        };
        match zet_files::zf05_bench::run_zf05_benchmark(&out_json, &fixture) {
            Ok(()) => {
                println!("ZF05_BENCH ok path={}", out_json.display());
                std::process::exit(0);
            }
            Err(err) => {
                eprintln!("zet-files: ZF-05 benchmark failed: {err}");
                std::process::exit(1);
            }
        }
    }
    if let Some(out_json) = benchmark_zf04_json {
        let Some(fixture) = options.start_dir.clone() else {
            eprintln!("zet-files: --benchmark-zf04-json requires a fixture directory");
            std::process::exit(2);
        };
        match zet_files::zf04_bench::run_zf04_benchmark(&out_json, &fixture) {
            Ok(()) => {
                println!("ZF04_BENCH ok path={}", out_json.display());
                std::process::exit(0);
            }
            Err(err) => {
                eprintln!("zet-files: ZF-04 benchmark failed: {err}");
                std::process::exit(1);
            }
        }
    }

    if copy_benchmark.is_some() || copy_benchmark_dest.is_some() {
        let (Some(src), Some(dest)) = (copy_benchmark, copy_benchmark_dest) else {
            eprintln!(
                "zet-files: --copy-benchmark and --copy-benchmark-dest must be used together"
            );
            std::process::exit(2);
        };
        std::process::exit(run_copy_benchmark(src, dest));
    }

    let started = Instant::now();
    let event_loop = match EventLoop::new() {
        Ok(event_loop) => event_loop,
        Err(err) => {
            eprintln!("zet-files: could not initialize Wayland/X11 event loop: {err}");
            std::process::exit(1);
        }
    };
    event_loop.set_control_flow(ControlFlow::Wait);
    let proxy = event_loop.create_proxy();
    let app = App::new(options, proxy, started);
    if let Err(err) = event_loop.run_app(Box::new(app)) {
        eprintln!("zet-files: event loop error: {err}");
        std::process::exit(1);
    }
}

fn run_copy_benchmark(src: PathBuf, dest_dir: PathBuf) -> i32 {
    use zet_files::ops::{ConflictPolicy, OpEvent, OperationEngine, OperationRequest};
    let engine = OperationEngine::spawn(|| {});
    let request = OperationRequest::copy(vec![src.clone()], dest_dir.clone(), ConflictPolicy::Ask);
    let job_id = match engine.submit(request) {
        Ok(id) => id,
        Err(err) => {
            eprintln!("copy benchmark submit failed: {err}");
            return 1;
        }
    };
    let started = std::time::Instant::now();
    loop {
        engine.begin_drain();
        while let Some(event) = engine.try_recv() {
            match event {
                OpEvent::Conflict(prompt) => {
                    eprintln!(
                        "copy benchmark unexpected conflict at {}",
                        prompt.target_label
                    );
                    engine.cancel(job_id);
                }
                OpEvent::JobFinished(receipt) if receipt.job_id == job_id => {
                    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
                    let bytes = receipt.attempted_bytes;
                    let mib_s = if elapsed_ms > 0.0 {
                        (bytes as f64 / (1024.0 * 1024.0)) / (elapsed_ms / 1000.0)
                    } else {
                        0.0
                    };
                    let summary = receipt
                        .summary
                        .replace('\\', "\\\\")
                        .replace('"', "\\\"")
                        .replace('\n', " ");
                    println!(
                        "COPY_BENCH_JSON {{\"job_id\":{},\"state\":\"{:?}\",\"bytes\":{},\"elapsed_ms\":{:.3},\"mib_per_s\":{:.2},\"summary\":\"{}\"}}",
                        job_id, receipt.state, bytes, elapsed_ms, mib_s, summary
                    );
                    return if receipt.state == zet_files::ops::JobState::Succeeded {
                        0
                    } else {
                        1
                    };
                }
                _ => {}
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}
