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
        ("--region", "RePlayRegion", Some(VK_T), "RePlayAnnotate"),
        ("--region", "RePlayRegion", None, ""),
        ("--markup", "RePlayAnnotate", None, ""),
        ("--pin", "RePlayPinned", None, ""),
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
        if let Some(key) = key {
            unsafe {
                PostMessageW(Some(h), WM_KEYDOWN, WPARAM(key.0 as usize), LPARAM(0)).unwrap();
                PostMessageW(Some(h), WM_KEYDOWN, WPARAM(VK_RETURN.0 as usize), LPARAM(0)).unwrap();
            }
            h = window(&mut child, next);
        }
        unsafe {
            PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap();
        }
        until(|| child.0.try_wait().unwrap().is_some());
        assert!(child.0.wait().unwrap().success());
    }
    if root.is_dir() {
        assert!(!std::fs::read_dir(&root).unwrap().flatten().any(|p| matches!(p.path().extension().and_then(|s| s.to_str()), Some("raw" | "png" | "jpg"))));
    }
}
