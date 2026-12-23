//! Probe-only virtual pointer injector (Hyprland / wlroots
//! zwlr_virtual_pointer_v1). Used to exercise real pointer events against
//! the native ZET Files window for ZF-00B evidence. Not part of the app.

use std::time::{Duration, Instant};

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_pointer::{Axis, AxisSource, ButtonState};
use wayland_client::protocol::wl_registry;
use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop};
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1,
    zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
};

struct State;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _state: &mut Self,
        _proxy: &wl_registry::WlRegistry,
        _event: wl_registry::Event,
        _data: &GlobalListContents,
        _conn: &Connection,
        _qhandle: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(State: ignore ZwlrVirtualPointerManagerV1);
delegate_noop!(State: ignore ZwlrVirtualPointerV1);

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!(
            "usage: zf-pointer move <x> <y> | down | up | click | right-click | drag <x1> <y1> <x2> <y2> [steps] | scroll <up|down> [notches] | sleep <ms>"
        );
        std::process::exit(2);
    }
    let conn = Connection::connect_to_env().expect("connect to Wayland");
    let (globals, mut queue) = registry_queue_init::<State>(&conn).expect("registry");
    let qh = queue.handle();
    let manager: ZwlrVirtualPointerManagerV1 = globals
        .bind(&qh, 1..=2, ())
        .expect("compositor lacks zwlr_virtual_pointer_manager_v1");
    let start = Instant::now();
    let mut state = State;
    queue.roundtrip(&mut state).expect("roundtrip");
    let pointer = manager.create_virtual_pointer(None, &qh, ());
    queue.roundtrip(&mut state).expect("roundtrip after create");

    let now_ms = || (start.elapsed().as_millis() as u32).max(1);
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "move" => {
                let x: u32 = args[i + 1].parse().expect("x");
                let y: u32 = args[i + 2].parse().expect("y");
                pointer.motion_absolute(now_ms(), x, y, 1920, 1080);
                pointer.frame();
                i += 3;
            }
            "down" => {
                pointer.button(now_ms(), BTN_LEFT, ButtonState::Pressed);
                pointer.frame();
                i += 1;
            }
            "up" => {
                pointer.button(now_ms(), BTN_LEFT, ButtonState::Released);
                pointer.frame();
                i += 1;
            }
            "click" => {
                pointer.button(now_ms(), BTN_LEFT, ButtonState::Pressed);
                pointer.frame();
                std::thread::sleep(Duration::from_millis(40));
                pointer.button(now_ms(), BTN_LEFT, ButtonState::Released);
                pointer.frame();
                i += 1;
            }
            "right-click" => {
                pointer.button(now_ms(), BTN_RIGHT, ButtonState::Pressed);
                pointer.frame();
                std::thread::sleep(Duration::from_millis(40));
                pointer.button(now_ms(), BTN_RIGHT, ButtonState::Released);
                pointer.frame();
                i += 1;
            }
            "drag" => {
                let x1: u32 = args[i + 1].parse().expect("x1");
                let y1: u32 = args[i + 2].parse().expect("y1");
                let x2: u32 = args[i + 3].parse().expect("x2");
                let y2: u32 = args[i + 4].parse().expect("y2");
                let parsed_steps: Option<u32> = args.get(i + 5).and_then(|s| s.parse().ok());
                let steps: u32 = parsed_steps.unwrap_or(20);
                pointer.motion_absolute(now_ms(), x1, y1, 1920, 1080);
                pointer.frame();
                flush(&conn, &mut queue, &mut state);
                std::thread::sleep(Duration::from_millis(60));
                pointer.button(now_ms(), BTN_LEFT, ButtonState::Pressed);
                pointer.frame();
                flush(&conn, &mut queue, &mut state);
                for step in 1..=steps {
                    let t = step as f32 / steps as f32;
                    let x = x1 as f32 + (x2 as f32 - x1 as f32) * t;
                    let y = y1 as f32 + (y2 as f32 - y1 as f32) * t;
                    pointer.motion_absolute(
                        now_ms(),
                        x.round() as u32,
                        y.round() as u32,
                        1920,
                        1080,
                    );
                    pointer.frame();
                    flush(&conn, &mut queue, &mut state);
                    std::thread::sleep(Duration::from_millis(25));
                }
                std::thread::sleep(Duration::from_millis(120));
                pointer.button(now_ms(), BTN_LEFT, ButtonState::Released);
                pointer.frame();
                i += if parsed_steps.is_some() { 6 } else { 5 };
            }
            "scroll" => {
                let up = args[i + 1] == "up";
                let notches: u32 = args.get(i + 2).and_then(|s| s.parse().ok()).unwrap_or(1);
                for _ in 0..notches {
                    let value = if up { -15.0 } else { 15.0 };
                    pointer.axis(now_ms(), Axis::VerticalScroll, f64::from(value));
                    pointer.frame();
                    flush(&conn, &mut queue, &mut state);
                    std::thread::sleep(Duration::from_millis(40));
                }
                i += 2 + usize::from(args.get(i + 2).is_some());
            }
            "scroll-pixel" => {
                // Emit high-resolution touchpad-style continuous axis deltas
                // (Wayland axis source Finger, no discrete/value120 steps), so
                // winit delivers PixelDelta events that accumulate over frames.
                let down = args[i + 1] == "down";
                let value: f64 = args.get(i + 2).and_then(|s| s.parse().ok()).unwrap_or(4.0);
                let count: u32 = args.get(i + 3).and_then(|s| s.parse().ok()).unwrap_or(1);
                let axis_value = if down { value } else { -value };
                pointer.axis_source(AxisSource::Finger);
                pointer.frame();
                flush(&conn, &mut queue, &mut state);
                for _ in 0..count {
                    pointer.axis(now_ms(), Axis::VerticalScroll, axis_value);
                    pointer.frame();
                    flush(&conn, &mut queue, &mut state);
                    std::thread::sleep(Duration::from_millis(25));
                }
                pointer.axis_stop(now_ms(), Axis::VerticalScroll);
                pointer.frame();
                i += 3 + usize::from(args.get(i + 3).is_some());
            }
            "sleep" => {
                let ms: u64 = args[i + 1].parse().unwrap_or(100);
                std::thread::sleep(Duration::from_millis(ms));
                i += 2;
            }
            other => {
                eprintln!("unknown command {other}");
                std::process::exit(2);
            }
        }
        flush(&conn, &mut queue, &mut state);
        std::thread::sleep(Duration::from_millis(20));
    }
    manager.destroy();
    pointer.destroy();
    let _ = conn.flush();
    std::thread::sleep(Duration::from_millis(30));
}

fn flush(conn: &Connection, queue: &mut wayland_client::EventQueue<State>, state: &mut State) {
    let _ = conn.flush();
    let _ = queue.roundtrip(state);
}
