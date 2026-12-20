use std::path::PathBuf;
use std::time::Instant;

use winit::event_loop::{ControlFlow, EventLoop};

use zet_files::app::{App, AppOptions, CaptureOptions, OverlayChoice};
use zet_files::theme::load_current_theme;

const HELP: &str = "ZET Files — native read-only foundation (ZF-00B)

USAGE:
    zet-files [OPTIONS] [DIRECTORY]

Opens the read-only native ZET Files window at DIRECTORY (default: $HOME).

OPTIONS:
    --print-theme            Print the resolved Omarchy palette and fallback state, then exit
    --capture <PNG>          Render the real scene offscreen to PNG after the folder loads
    --capture-size <WxH>     Logical capture size (default 1440x900)
    --capture-scale <S>      Output scale for capture, e.g. 1.5 (default 1.5)
    --select-index <N>       Select the Nth listed entry for the capture
    --overlay <none|rail|inspector>  Open a responsive overlay drawer for the capture
    --benchmark-json <PATH>  Run the automated listing/idle/scroll/navigation benchmark,
                             write JSON metrics to PATH and exit
    --probe-clipboard-read   Read the Wayland clipboard through winit and print it, then exit
    --window-size <WxH>      Initial logical window size for live runs (default 1280x800)
    -h, --help               Show this help
    -V, --version            Show version

ENVIRONMENT:
    ZET_FILES_THEME_DIR      Read-only override pointing at an Omarchy theme directory
                             (default: $XDG_STATE_HOME/omarchy/current/theme)

This build is read-only: it never creates, modifies, moves or deletes browsed files,
never changes Omarchy/Hyprland configuration, and never installs itself as a default
file manager.";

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
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let mut options = AppOptions::default();
    let mut capture_path: Option<PathBuf> = None;
    let mut capture_width = 1440u32;
    let mut capture_height = 900u32;
    let mut capture_scale = 1.5f32;
    let mut select_index: Option<usize> = None;
    let mut overlay = OverlayChoice::None;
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
            overlay,
        });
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
