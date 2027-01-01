//! Exercise real GUI processes with synthetic pixels in a private test environment.
//! Nothing is presented to the user or sent to any other process.
use replay_engine::shot::{self, Shot};
use std::{
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::*,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};
use windows::core::BOOL;

fn until(mut f: impl FnMut() -> bool) {
    let start = Instant::now();
    while !f() {
        assert!(start.elapsed() < Duration::from_secs(12), "child did not complete its UI transition");
        std::thread::sleep(Duration::from_millis(15));
    }
}
struct Task(Child);
impl Drop for Task {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}

fn window(child: &mut Task, class: &str) -> HWND {
    struct Query<'a> {
        pid: u32,
        class: &'a str,
        result: HWND,
    }
    unsafe extern "system" fn find(h: HWND, l: LPARAM) -> BOOL {
        unsafe {
            let q = &mut *(l.0 as *mut Query);
            let mut id = 0;
            GetWindowThreadProcessId(h, Some(&mut id));
            if id == q.pid {
                let mut name = [0u16; 128];
                let n = GetClassNameW(h, &mut name) as usize;
                if String::from_utf16_lossy(&name[..n]) == q.class {
                    q.result = h;
                    return false.into();
                }
            }
            true.into()
        }
    }
    let mut query = Query { pid: child.0.id(), class, result: HWND::default() };
    until(|| {
        if let Some(exit) = child.0.try_wait().unwrap() {
            panic!("window {class} failed, process exited with {exit}");
        }
        let _ = unsafe { EnumWindows(Some(find), LPARAM(&mut query as *mut _ as isize)) };
        !query.result.is_invalid()
    });
    query.result
}

#[test]
fn frame_pipe_and_window_handoff() {
    let root = std::env::temp_dir().join(format!("replay-ui-pipe-{}", std::process::id()));
    let s = Shot { width: 688, height: 384, pixels: vec![191; 688 * 384 * 4] };
    for (mode, initial, key, next) in [
        ("--region", "RePlayRegion", Some(VK_E), "RePlayAnnotate"),
        ("--region", "RePlayRegion", Some(VK_P), "RePlayPinned"),
        ("--region", "RePlayRegion", Some(VK_W), "RePlayScroll"),
        ("--region", "RePlayRegion", Some(VK_W), "RePlayScrollEdit"),
        ("--region", "RePlayRegion", Some(VK_G), "RePlayGif"),
        ("--region", "RePlayRegion", Some(VK_T), "RePlayAnnotate"),
        ("--region", "RePlayRegion", None, ""),
        ("--markup", "RePlayAnnotate", None, ""),
        ("--pin", "RePlayPinned", None, ""),
        ("--pin", "RePlayPinned", Some(VK_E), "RePlayAnnotate"),
        ("--colour", "RePlayInspector", None, ""),
        ("--ruler", "RePlayInspector", None, ""),
    ] {
        let mut child = Task(
            Command::new(env!("CARGO_BIN_EXE_replay"))
                .args([mode, "Synthetic"])
                .env("REPLAY_HOME", &root)
                .env("REPLAY_NO_CLIPBOARD", "1")
                .env("REPLAY_TEST_SILENT", "1")
                .env("REPLAY_TEST_HIDDEN", "1")
                .stdin(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        shot::send(child.0.stdin.take().unwrap(), &s, (0, 0)).unwrap();
        let mut h = window(&mut child, initial);
        if mode == "--pin" {
            // Only send to this child. A transparent reference must not change the actual pixels.
            for (k, expected) in [(VK_DOWN, 230), (VK_0, 255)] {
                unsafe {
                    PostMessageW(Some(h), WM_KEYDOWN, WPARAM(k.0 as usize), LPARAM(0)).unwrap();
                    until(|| {
                        let mut alpha = 0;
                        GetLayeredWindowAttributes(h, None, Some(&mut alpha), None).is_ok() && alpha == expected
                    });
                }
            }
        }
        if let Some(key) = key {
            unsafe {
                PostMessageW(Some(h), WM_KEYDOWN, WPARAM(key.0 as usize), LPARAM(0)).unwrap();
                if mode == "--region" {
                    PostMessageW(Some(h), WM_KEYDOWN, WPARAM(VK_RETURN.0 as usize), LPARAM(0)).unwrap();
                }
            }
            let handoff = next == "RePlayScrollEdit";
            h = window(&mut child, if handoff { "RePlayScroll" } else { next });
            if handoff {
                unsafe {
                    PostMessageW(Some(h), WM_KEYDOWN, WPARAM(VK_RETURN.0 as usize), LPARAM(0)).unwrap();
                }
                h = window(&mut child, "RePlayAnnotate");
            }
        }
        unsafe {
            PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap();
        }
        until(|| child.0.try_wait().unwrap().is_some());
        assert!(child.0.wait().unwrap().success());
    }
    if root.is_dir() {
        assert!(
            !std::fs::read_dir(&root).unwrap().flatten().any(|p| matches!(p.path().extension().and_then(|s| s.to_str()), Some("raw" | "png" | "jpg" | "gif")))
        );
    }
}

#[path = "../../ui/tests/common/mod.rs"]
mod common;

#[test]
fn close_the_native_preview_via_the_caption_button() {
    let root = std::env::temp_dir().join(format!("replay-caption-{}-{}", std::process::id(), replay_core::files::unix_ms()));
    std::fs::create_dir(&root).unwrap();
    let _cleanup = cleanup::Owned(root.clone());
    let path = root.join("clips").join("Demo.mp4");
    common::clip(&path, 1, 3, &[]);
    std::fs::write(root.join("config.json"), r#"{"first_run_done":true,"updates":false,"output":{"folder":"./clips"}}"#).unwrap();
    for delay in [0, 40, 150, 360, 550] {
        let mut child = Task(
            Command::new(env!("CARGO_BIN_EXE_replay"))
                .arg("--clip")
                .arg(&path)
                .env("REPLAY_HOME", &root)
                .env("REPLAY_NO_CLIPBOARD", "1")
                .env("REPLAY_TEST_SILENT", "1")
                .env("REPLAY_TEST_HIDDEN", "1")
                .current_dir(&root)
                .spawn()
                .unwrap(),
        );
        let h = window(&mut child, "RePlayWindow");
        unsafe {
            assert!(!IsWindowVisible(h).as_bool());
            PostMessageW(Some(h), WM_KEYDOWN, WPARAM(VK_SPACE.0 as usize), LPARAM(0)).unwrap();
            PostMessageW(Some(h), WM_KEYUP, WPARAM(VK_SPACE.0 as usize), LPARAM(0)).unwrap();
        }
        std::thread::sleep(Duration::from_millis(delay));
        let begin = Instant::now();
        unsafe {
            for command in [WM_NCLBUTTONDOWN, WM_NCLBUTTONUP] {
                PostMessageW(Some(h), command, WPARAM(HTCLOSE as usize), LPARAM(0)).unwrap();
            }
        }
        until(|| child.0.try_wait().unwrap().is_some());
        assert!(child.0.wait().unwrap().success());
        println!("Closed after {delay} ms of preview: {:?}", begin.elapsed());
        assert!(begin.elapsed() < Duration::from_secs(3));
        assert!(replay_av::Reader::open(&path).is_ok());
    }
}
#[path = "../../engine/tests/cleanup/mod.rs"]
mod cleanup;

#[test]
#[ignore = "Short real desktop capture in memory, current display only. Requires consent."]
fn independent_native_shots_do_not_switch_the_live_capture_or_touch_disk() {
    use replay_core::{
        SECOND,
        config::{Crop, Method},
    };
    use replay_engine::{
        capture::{Got, Options, Signal, Source, Wanted},
        gpu,
    };
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint};

    replay_engine::keep_com();
    let _physical = gpu::physical_pixels();
    let monitor = unsafe {
        let mut pos = POINT::default();
        GetCursorPos(&mut pos).unwrap();
        MonitorFromPoint(pos, MONITOR_DEFAULTTOPRIMARY)
    };
    let gpu = gpu::Gpu::open(monitor).unwrap();
    let stop = Signal::new(true).unwrap();
    let options = Options { method: Method::Auto, cursor: false, fps: 60., hdr: true };
    let mut live = Source::open(&gpu, Wanted::Screen(monitor), &options).unwrap();
    let original = live.name();
    let (r, _, _) = gpu::info(monitor).unwrap();
    let size = ((r.right - r.left) as u32, (r.bottom - r.top) as u32);
    let mask = Crop::select(size, (20, 30, 321, 181)).unwrap();
    let mut first = false;
    let deadline = gpu::now() + SECOND;
    while gpu::now() < deadline {
        if let Got::New(_) = live.wait(0, gpu::now() + SECOND / 60, &stop).unwrap() {
            first = true;
            break;
        }
    }
    assert!(first);

    for (wanted, expected, cursor) in
        [(Wanted::Screen(monitor), size, false), (Wanted::Region(monitor, mask), (320, 180), false), (Wanted::Screen(monitor), size, true)]
    {
        let start = Instant::now();
        let job = std::thread::spawn(move || shot::separate::request(std::path::Path::new(env!("CARGO_BIN_EXE_replay")), wanted, cursor));
        while !job.is_finished() {
            live.wait(0, gpu::now() + SECOND / 60, &stop).unwrap();
            assert!(start.elapsed() < Duration::from_secs(10));
        }
        let frame = job.join().unwrap().unwrap();
        println!("{}x{} cursor={cursor} {:.1} ms ({original} -> {})", frame.width, frame.height, start.elapsed().as_secs_f64() * 1000., live.name());
        assert_eq!((frame.width, frame.height), expected);
        assert_eq!(frame.pixels.len(), (expected.0 * expected.1 * 4) as usize);
        let deadline = gpu::now() + SECOND / 4;
        while gpu::now() < deadline {
            live.wait(0, gpu::now() + SECOND / 60, &stop).unwrap();
            assert!(live.pointer().is_none());
        }
        assert_eq!(live.name(), original);
    }
}

#[test]
fn floating_controls_do_not_activate_or_open_the_primary_ui() {
    let root = std::env::temp_dir().join(format!("replay-mini-{}-{}", std::process::id(), replay_core::files::unix_ms()));
    std::fs::create_dir(&root).unwrap();
    let _cleanup = cleanup::Owned(root.clone());
    let mut child = Task(
        Command::new(env!("CARGO_BIN_EXE_replay"))
            .arg("--mini")
            .env("REPLAY_HOME", &root)
            .env("REPLAY_NO_CLIPBOARD", "1")
            .env("REPLAY_TEST_SILENT", "1")
            .env("REPLAY_TEST_HIDDEN", "1")
            .current_dir(&root)
            .spawn()
            .unwrap(),
    );
    let h = window(&mut child, "RePlayMini");
    unsafe {
        let required = WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
        until(|| GetWindowLongW(h, GWL_EXSTYLE) as u32 & required.0 == required.0);
        assert!(!IsWindowVisible(h).as_bool());
        let mut affinity = WINDOW_DISPLAY_AFFINITY(0);
        if GetWindowDisplayAffinity(h, &mut affinity.0).is_ok() {
            println!("OS reports mini control capture exclusion: {}", affinity == WDA_EXCLUDEFROMCAPTURE);
        } else {
            println!("Cross-process display affinity query unavailable for this hidden window");
        }
        let response = SendMessageW(h, WM_MOUSEACTIVATE, Some(WPARAM(0)), Some(LPARAM(0)));
        assert_eq!(response.0, MA_NOACTIVATE as isize);
        PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap();
    }
    until(|| child.0.try_wait().unwrap().is_some());
    assert!(child.0.wait().unwrap().success());
    assert!(!root.join("config.json").exists());
}
