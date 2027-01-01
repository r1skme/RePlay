//! A real, non-activating test surface, owned by this test. No system input.
use super::*;
use replay_engine::capture::window;
use std::sync::mpsc;
use windows::{
    Win32::{
        Foundation::{COLORREF, RECT},
        Graphics::Gdi::*,
        UI::WindowsAndMessaging::*,
    },
    core::w,
};

enum Action {
    Resize,
    Finish,
}

fn pattern(id: mpsc::Sender<WindowId>, rx: mpsc::Receiver<Action>) {
    let _px = replay_engine::gpu::physical_pixels();
    unsafe {
        let win =
            CreateWindowExW(WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, w!("STATIC"), w!("RePlay window test"), WS_POPUP, 120, 120, 480, 270, None, None, None, None)
                .unwrap();
        let _ = ShowWindow(win, SW_SHOWNOACTIVATE);
        if !IsWindowVisible(win).as_bool() {
            let _ = ShowWindow(win, SW_SHOWNOACTIVATE);
        }
        let key = window::identify(win).unwrap();
        assert!(window::selectable(win));
        assert_eq!(window::size(key), Some((480, 270)));
        let brush = CreateSolidBrush(COLORREF(0x009D7622));
        let tile = CreateSolidBrush(COLORREF(0x000075E0));
        let mut msg = MSG::default();
        for n in 0..600 {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
            let dc = GetDC(Some(win));
            let x = n % 380;
            FillRect(dc, &RECT { left: 0, top: 0, right: 700, bottom: 420 }, brush);
            FillRect(dc, &RECT { left: x, top: 110, right: x + 48, bottom: 150 }, tile);
            ReleaseDC(Some(win), dc);
            if n == 0 && id.send(key).is_err() {
                break;
            }
            match rx.recv_timeout(Duration::from_millis(25)) {
                Ok(Action::Resize) => SetWindowPos(win, None, 0, 0, 640, 360, SWP_NOMOVE | SWP_NOACTIVATE | SWP_NOZORDER).unwrap(),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                _ => break,
            }
        }
        let _ = DeleteObject(brush.into());
        let _ = DeleteObject(tile.into());
        DestroyWindow(win).unwrap();
    }
}

pub fn exercise(c: &mut Config, home: &std::path::Path) {
    let first = status().clips;
    let (send, receive) = mpsc::channel();
    let (control, rx) = mpsc::channel();
    let worker = std::thread::spawn(move || pattern(send, rx));
    let key = receive.recv_timeout(Duration::from_secs(4)).unwrap();
    c.output.folder = home.join("one-window");
    c.video.target = Target::Window(key);
    c.video.size = Size::Native;
    c.video.fps = 30;
    c.video.cursor = false;
    c.audio.tracks = vec![Track { source: Source::Window, ..Default::default() }, Track { source: Source::Game, volume: 0, ..Default::default() }];
    c.save().unwrap();
    assert_eq!(ask(&Command::Reload).unwrap(), Answer::Done);
    let running = until("window frames", 6, |s| s.total >= 12 && s.width == 480 && s.height == 270);
    assert_eq!(running.source_size, (480, 270));
    assert_eq!(running.source, "WGC");
    assert_eq!(running.inputs.len(), 2);
    assert_eq!(running.inputs[0].state, replay_core::ipc::InputState::Waiting);
    assert_eq!(running.inputs[1].state, replay_core::ipc::InputState::Muted);
    assert_eq!(ask(&Command::Shot { region: false }).unwrap(), Answer::Done);
    until("one-window picture", 5, |s| s.clips > first);
    assert_eq!(ask(&Command::Record).unwrap(), Answer::Done);
    std::thread::sleep(Duration::from_millis(850));
    control.send(Action::Resize).unwrap();
    std::thread::sleep(Duration::from_millis(950));
    let resized = until("capture resized", 3, |s| s.source_size == (640, 360));
    assert!(resized.recording);
    assert_eq!((resized.width, resized.height), (480, 270));
    control.send(Action::Finish).unwrap();
    worker.join().unwrap();
    assert!(window::resolve(key).is_none());
    let end = until("finalize after closing selected window", 6, |s| !s.recording && s.clips == first + 2);
    assert!(end.waiting && !end.unavailable.is_empty() && end.width == 0);
    assert!(matches!(ask(&Command::Record).unwrap(), Answer::Failed { .. }));
    let paths = clips(&c.output.folder);
    let pic = paths.iter().find(|n| n.ends_with(".png")).unwrap();
    let (w, h, bgra) = replay_engine::picture::load(&c.output.folder.join(pic)).unwrap();
    assert_eq!((w, h), (480, 270));
    let pixel = &bgra[(40 * w as usize + 240) * 4..][..4];
    assert!(pixel[0] > pixel[1] && pixel[1] > pixel[2], "{pixel:?}");
    let movie = paths.iter().find(|n| n.ends_with(".mp4")).unwrap();
    let info = replay_av::Reader::open(&c.output.folder.join(movie)).unwrap().info().clone();
    assert_eq!((info.width, info.height), (480, 270));
    assert_eq!(info.sound.len(), 3);
    assert!(matches!(info.sound[1].title.as_str(), "Window app" | "Приложение окна"));
    assert!((1.4..3.5).contains(&info.seconds), "{:.2}", info.seconds);
    // The window has disappeared, so a future packet will never arrive.
    // Queued saves must keep the outstanding replay across an immediate stop.
    assert!(end.held_secs > 0.5);
    assert_eq!(ask(&Command::Save { seconds: Some(1), title: Some("Last window".into()) }).unwrap(), Answer::Done);
    assert_eq!(ask(&Command::Replay).unwrap(), Answer::Done);
    until("pending save before replay stops", 5, |s| !s.replay && s.clips == first + 3);
    let sealed = clips(&c.output.folder).into_iter().find(|n| n.contains("Last window")).unwrap();
    let clip = replay_av::Reader::open(&c.output.folder.join(sealed)).unwrap().info().clone();
    assert!(clip.seconds >= 0.5 && clip.width == 480 && clip.height == 270);
}

pub fn at_exit(c: &mut Config, home: &std::path::Path) -> impl FnOnce() + use<> {
    let (send, receive) = mpsc::channel();
    let (control, rx) = mpsc::channel();
    let worker = std::thread::spawn(move || pattern(send, rx));
    let key = receive.recv_timeout(Duration::from_secs(4)).unwrap();
    c.output.folder = home.join("on-exit");
    c.video.target = Target::Window(key);
    c.save().unwrap();
    assert_eq!(ask(&Command::Reload).unwrap(), Answer::Done);
    if !status().replay {
        assert_eq!(ask(&Command::Replay).unwrap(), Answer::Done);
    }
    until("on exit replay", 6, |s| s.width == 480 && s.held_secs > 1.2);
    move || {
        let _ = control.send(Action::Finish);
        worker.join().unwrap();
    }
}
