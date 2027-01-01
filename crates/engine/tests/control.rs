//! Runs the whole recorder the way the program does, and talks to it through its pipe. Needs `REPLAY_AV`.

mod capture_window;
mod cleanup;

use replay_core::config::*;
use replay_core::ipc::{Answer, Command, Selection, ShotMode, Status, ask};
use replay_core::moment::Moment;
use replay_engine::control::{self, Act, Control, Light, Outside};
use replay_engine::pipe::Server;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

static LIGHTS: Mutex<Vec<Light>> = Mutex::new(Vec::new());
static OPENED: Mutex<Vec<Vec<String>>> = Mutex::new(Vec::new());

fn status() -> Status {
    match ask(&Command::Status).unwrap() {
        Answer::Status(s) => *s,
        other => panic!("{other:?}"),
    }
}

fn until(what: &str, seconds: u64, mut ready: impl FnMut(&Status) -> bool) -> Status {
    let begin = Instant::now();
    loop {
        let s = status();
        if ready(&s) {
            return s;
        }
        assert!(begin.elapsed().as_secs() < seconds, "{what} did not happen: {s:?}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn clips(folder: &PathBuf) -> Vec<String> {
    let mut list: Vec<String> = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    list.sort();
    list
}

#[test]
#[ignore = "requires explicit desktop capture permission and a local interactive session"]
fn a_whole_evening() {
    let home = std::env::temp_dir().join(format!("replay-control-{}-{}", std::process::id(), replay_core::files::unix_ms()));
    std::fs::create_dir(&home).unwrap();
    let _cleanup = cleanup::Owned(home.clone());
    // Before any other thread exists.
    unsafe {
        std::env::set_var("REPLAY_HOME", &home);
        std::env::set_var("REPLAY_TEST_SILENT", "1");
        std::env::set_var("REPLAY_NO_CLIPBOARD", "1");
    }
    let mut c = Config::default();
    c.output.folder = home.join("clips");
    let monitor = replay_engine::gpu::screens().into_iter().find(|(_, s)| s.main).unwrap().1;
    {
        let _coord = replay_engine::gpu::physical_pixels();
        let (rect, _, _) = replay_engine::gpu::info(replay_engine::gpu::main_monitor()).unwrap();
        assert_eq!((monitor.width, monitor.height), ((rect.right - rect.left) as u32, (rect.bottom - rect.top) as u32));
    }
    c.video.target = Target::Screen(monitor.id.clone());
    c.video.size = Size::Height(360);
    c.video.fps = 30;
    c.video.quality = Quality::Light;
    c.replay.seconds = 20;
    c.notices.sound = 0;
    c.notices.show = false;
    // The clipboard belongs to whoever works on this PC.
    c.shots.clipboard = false;
    c.save().unwrap();

    let (handle, acts) = control::handle();
    let outside = Outside {
        capture_exe: None,
        frame: |mode, _, shot, origin| {
            let mut pipe = Vec::new();
            replay_engine::shot::send(&mut pipe, shot, origin)?;
            let (s, o) = replay_engine::shot::receive(&pipe[..])?;
            assert_eq!((s.pixels, o), (shot.pixels.clone(), origin));
            OPENED.lock().unwrap().push(vec![mode.to_string()]);
            Ok(())
        },
        open: |args| OPENED.lock().unwrap().push(args.to_vec()),
        light: Box::new(|l, _| LIGHTS.lock().unwrap().push(l)),
        keys: Box::new(|_| {}),
        settings: Box::new(|_| {}),
        quit: Box::new(|| {}),
    };
    let control = Control::new(Config::load(), handle.clone(), outside);
    let server = Server::new().unwrap();
    assert!(Server::new().is_err(), "a second recorder must not start");
    let answering = handle.clone();
    std::thread::spawn(move || server.run(move |c| answering.ask(c)));
    let engine = std::thread::spawn(move || control.run(acts));

    let s = until("the replay", 10, |s| s.held_secs > 3.0);
    println!("  > {s:?}");
    assert!(s.replay && !s.waiting && !s.recording);
    assert_eq!((s.height, s.fps, s.lost), (360, 30, 0));

    // A clip, a highlight and a marker.
    assert_eq!(ask(&Command::Marker { text: Some("Ace".into()) }).unwrap(), Answer::Done);
    assert_eq!(ask(&Command::Save { seconds: Some(3), title: None }).unwrap(), Answer::Done);
    until("the clip", 5, |s| s.clips == 1);
    handle.tell(Act::Moment(Moment { text: "Four kills".into(), began: 1.0, before: 1, after: 1, save: true }));
    until("the highlight", 6, |s| s.clips == 2);

    // A recording with a pause, while the settings of the video change.
    assert_eq!(ask(&Command::Record).unwrap(), Answer::Done);
    assert!(status().recording);
    let before = status().total;
    c.audio.tracks[0].volume = 83;
    c.audio.mic_gate = true;
    c.save().unwrap();
    assert_eq!(ask(&Command::Reload).unwrap(), Answer::Done);
    let adjusted = status();
    assert!(adjusted.total >= before && !adjusted.pending_settings);
    c.video.fps = 24;
    c.audio.tracks[2].on = true;
    c.save().unwrap();
    assert_eq!(ask(&Command::Reload).unwrap(), Answer::Done);
    let staged = status();
    assert!(staged.pending_settings && staged.recording && staged.total >= before);
    assert_eq!(staged.fps, 30);
    // A separate GIF must not restart the encoder or change the ring.
    let gif_path = home.join("alongside.gif");
    let selection = {
        let _pixels = replay_engine::gpu::physical_pixels();
        let (r, _, _) = replay_engine::gpu::info(replay_engine::gpu::main_monitor()).unwrap();
        Selection { origin: (r.left, r.top), size: (monitor.width, monitor.height), area: (13, 11, 641, 361) }
    };
    let mut gif = replay_engine::shot::movie::Capture::start(
        replay_engine::shot::movie::Settings { selection, longest: 480, fps: 12, seconds: 1, cursor: true },
        gif_path.clone(),
        || {},
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    let other = status();
    assert!(other.recording && other.replay && other.total > before && other.pending_settings && other.fps == 30);
    println!("GIF concurrent · primary {} frames, {} lost · GIF {} slots", other.total - before, other.lost, gif.slots());
    assert_eq!(ask(&Command::Pause).unwrap(), Answer::Done);
    assert!(status().paused);
    assert_eq!(ask(&Command::Pause).unwrap(), Answer::Done);
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(ask(&Command::Record).unwrap(), Answer::Done);
    let done = until("the recording", 5, |s| s.clips == 3);
    let saved = gif.poll().expect("GIF stopped automatically").unwrap().unwrap();
    assert_eq!(saved.slots, 12);
    assert_eq!(saved.path, gif_path);
    std::fs::remove_file(&gif_path).unwrap();
    assert_eq!(done.fps, 24);
    assert!(!done.pending_settings);

    // Recording goes on when the replay is switched off, and the chip rests when both are.
    assert_eq!(ask(&Command::Replay).unwrap(), Answer::Done);
    let s = until("the rest", 3, |s| s.encoder.is_empty());
    assert!(!s.replay);
    assert!(matches!(ask(&Command::Save { seconds: None, title: None }).unwrap(), Answer::Failed { .. }));
    assert_eq!(ask(&Command::Record).unwrap(), Answer::Done);
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(ask(&Command::Record).unwrap(), Answer::Done);
    until("the second recording", 5, |s| s.clips == 4);

    // New settings take effect at once.
    c.video.fps = 15;
    c.replay.run = Run::InGame;
    c.save().unwrap();
    assert_eq!(ask(&Command::Reload).unwrap(), Answer::Done);
    let s = status();
    assert!(s.replay, "a new choice turns it on");
    c.replay.run = Run::Always;
    c.save().unwrap();
    assert_eq!(ask(&Command::Reload).unwrap(), Answer::Done);
    until("15 FPS", 5, |s| s.fps == 15 && s.held_secs > 0.5);

    assert_eq!(ask(&Command::Capture { mode: ShotMode::Screen, delay_ms: 3000 }).unwrap(), Answer::Done);
    assert!(status().capture_in_ms > 0);
    assert_eq!(ask(&Command::CancelCapture).unwrap(), Answer::Done);
    assert_eq!(status().capture_in_ms, 0);
    assert!(matches!(ask(&Command::Capture { mode: ShotMode::Again, delay_ms: 0 }).unwrap(), Answer::Failed { .. }));
    assert_eq!(ask(&Command::Shot { region: false }).unwrap(), Answer::Done);
    until("the screenshot", 8, |s| s.clips == 5);
    assert_eq!(ask(&Command::Shot { region: true }).unwrap(), Answer::Done);
    let begin = Instant::now();
    while OPENED.lock().unwrap().is_empty() {
        assert!(begin.elapsed().as_secs() < 8);
        std::thread::sleep(Duration::from_millis(50));
    }
    let opened = OPENED.lock().unwrap()[0].clone();
    assert_eq!(opened[0], "--region");

    {
        let _scope = replay_engine::gpu::physical_pixels();
        let r = replay_engine::gpu::info(replay_engine::gpu::main_monitor()).unwrap().0;
        let selection = Selection { origin: (r.left, r.top), size: ((r.right - r.left) as u32, (r.bottom - r.top) as u32), area: (11, 10, 85, 62) };
        assert_eq!(ask(&Command::Remember { selection }).unwrap(), Answer::Done);
    }
    assert!(status().can_repeat);
    assert_eq!(ask(&Command::Capture { mode: ShotMode::Again, delay_ms: 120 }).unwrap(), Answer::Done);
    until("the delayed selection", 8, |s| s.clips == 6);
    // Lock is simulated. No actual power or desktop session changes.
    assert_eq!(ask(&Command::Capture { mode: ShotMode::Again, delay_ms: 3000 }).unwrap(), Answer::Done);
    handle.tell(Act::Sleep(true));
    let paused = until("capture suspended", 5, |s| s.waiting && s.width == 0);
    assert!(!paused.can_repeat && paused.capture_in_ms == 0);
    assert!(matches!(ask(&Command::Capture { mode: ShotMode::Screen, delay_ms: 0 }).unwrap(), Answer::Failed { .. }));
    assert!(matches!(ask(&Command::Record).unwrap(), Answer::Failed { .. }));
    c.video.target = Target::Screen("replay-fake-absent-monitor".into());
    c.save().unwrap();
    assert_eq!(ask(&Command::Reload).unwrap(), Answer::Done);
    handle.tell(Act::Sleep(false));
    let missing = until("disconnected display", 3, |s| !s.unavailable.is_empty());
    assert!(missing.waiting && missing.width == 0 && !missing.recording);
    assert!(matches!(ask(&Command::Record).unwrap(), Answer::Failed { .. }));
    assert!(matches!(ask(&Command::Shot { region: false }).unwrap(), Answer::Failed { .. }));
    c.video.target = Target::Screen(monitor.id.clone());
    c.save().unwrap();
    assert_eq!(ask(&Command::Reload).unwrap(), Answer::Done);
    until("waiting monitor restored", 6, |s| s.unavailable.is_empty() && s.fps == 15 && s.total > 4);
    // A different source must start with its own ring. A hotkey issued just
    // before switching still gets the original images and markers.
    until("old source has a replay", 5, |s| s.held_secs > 1.25);
    let original = c.output.folder.clone();
    let focused = home.join("focused");
    c.output.folder = focused.clone();
    c.output.by_game = false;
    c.save().unwrap();
    assert_eq!(ask(&Command::Reload).unwrap(), Answer::Done);
    assert_eq!(ask(&Command::Marker { text: Some("before selection".into()) }).unwrap(), Answer::Done);
    assert_eq!(ask(&Command::Save { seconds: Some(1), title: Some("previous".into()) }).unwrap(), Answer::Done);
    let crop = Crop::select((monitor.width, monitor.height), (31, 41, 321, 181)).unwrap();
    c.video.target = Target::Region { screen: monitor.id.clone(), crop };
    c.video.size = Size::Native;
    c.save().unwrap();
    assert_eq!(ask(&Command::Reload).unwrap(), Answer::Done);
    let new = until("new source active", 7, |s| s.width == 320 && s.height == 180 && s.held_secs > 0.2 && s.clips == 7);
    assert_eq!(new.markers, 0);
    assert_eq!(ask(&Command::Shot { region: false }).unwrap(), Answer::Done);
    until("cropped picture", 7, |s| s.clips == 8);
    assert_eq!(ask(&Command::Record).unwrap(), Answer::Done);
    std::thread::sleep(Duration::from_millis(1400));
    assert_eq!(ask(&Command::Record).unwrap(), Answer::Done);
    until("cropped video", 6, |s| s.clips == 9);
    assert_eq!(ask(&Command::KeepBeforeSwitch { ticket: 42 }).unwrap(), Answer::Done);
    let kept = until("cropped replay", 6, |s| s.checkpoint.is_some());
    assert_eq!(kept.clips, 10);
    assert_eq!(kept.checkpoint, Some((42, None)));
    // A path occupied by a regular file simulates an unwritable destination.
    let blocked = home.join("blocked");
    std::fs::write(&blocked, b"untouched").unwrap();
    c.output.folder = blocked.clone();
    c.save().unwrap();
    assert_eq!(ask(&Command::Reload).unwrap(), Answer::Done);
    assert_eq!(ask(&Command::KeepBeforeSwitch { ticket: 43 }).unwrap(), Answer::Done);
    let failed = until("save blocked", 6, |s| matches!(s.checkpoint, Some((43, Some(_)))));
    assert_eq!(failed.clips, 10);
    assert!(failed.held_secs >= kept.held_secs);
    assert_eq!(std::fs::read(&blocked).unwrap(), b"untouched");
    let autosaved = home.join("last-highlight");
    c.output.folder = autosaved.clone();
    c.save().unwrap();
    assert_eq!(ask(&Command::Reload).unwrap(), Answer::Done);
    handle.tell(Act::Moment(Moment { text: "Late ace".into(), began: 0.25, before: 2, after: 25, save: true }));
    c.video.target = Target::Region { screen: monitor.id, crop: Crop { display: (monitor.width + 100, monitor.height), ..crop } };
    c.save().unwrap();
    assert_eq!(ask(&Command::Reload).unwrap(), Answer::Done);
    until("wrong display resolution", 5, |s| s.width == 0 && s.held_secs == 0. && !s.unavailable.is_empty());
    assert!(matches!(ask(&Command::Record).unwrap(), Answer::Failed { .. }));
    assert!(matches!(ask(&Command::Shot { region: false }).unwrap(), Answer::Failed { .. }));
    c.video.target = Target::Window(WindowId { handle: 0, process: 0, thread: 0, created: 0, class: 0 });
    c.save().unwrap();
    assert_eq!(ask(&Command::Reload).unwrap(), Answer::Done);
    assert!(matches!(ask(&Command::Record).unwrap(), Answer::Failed { .. }));
    assert!(matches!(ask(&Command::Shot { region: false }).unwrap(), Answer::Failed { .. }));
    until("incomplete highlight before switch", 6, |s| s.clips == 11);
    let late = clips(&autosaved).into_iter().find(|n| n.contains("Late ace")).unwrap();
    let info = replay_av::Reader::open(&autosaved.join(late)).unwrap().info().clone();
    assert_eq!((info.width, info.height), (320, 180));
    assert!(info.seconds > 1.);
    capture_window::exercise(&mut c, &home);
    let close = capture_window::at_exit(&mut c, &home);
    handle.tell(Act::Moment(Moment { text: "Exit marker".into(), began: 0.2, before: 1, after: 25, save: true }));
    ask(&Command::Quit).unwrap();
    c.output.folder = original;
    let focused_list = clips(&focused);
    println!("  > {focused_list:?}");
    let png = focused_list.iter().find(|n| n.ends_with(".png")).unwrap();
    let (w, h, _) = replay_engine::picture::load(&focused.join(png)).unwrap();
    assert_eq!((w, h), (320, 180));
    assert_eq!(focused_list.iter().filter(|n| n.ends_with(".mp4")).count(), 3);
    for n in focused_list.iter().filter(|n| n.ends_with(".mp4")) {
        let info = replay_av::Reader::open(&focused.join(n)).unwrap().info().clone();
        if n.contains("previous") {
            assert_eq!(info.height, 360);
        } else {
            assert_eq!((info.width, info.height), (320, 180));
            assert!(info.chapters.is_empty());
        }
    }
    engine.join().unwrap();
    close();
    let folder = home.join("on-exit");
    let name = clips(&folder).into_iter().find(|n| n.contains("Exit marker")).unwrap();
    let saved = replay_av::Reader::open(&folder.join(name)).unwrap().info().clone();
    assert!(saved.seconds > 0.8 && saved.width == 480 && saved.height == 270);
    // Highlights have names of their own, but the folder is that of the game.
    assert_eq!(clips(&c.output.folder), ["Desktop"]);
    c.output.folder.push("Desktop");
    let list = clips(&c.output.folder);
    println!("  > {list:#?}");
    assert_eq!(list.iter().filter(|n| n.ends_with(".mp4")).count(), 4);
    assert_eq!(list.iter().filter(|n| n.contains("Four kills")).count(), 1);
    assert!(list.iter().filter(|n| n.ends_with(".png")).any(|n| {
        let (w, h, _) = replay_engine::picture::load(&c.output.folder.join(n)).unwrap();
        (w, h) == (85, 62)
    }));
    let mut durations = Vec::new();
    for n in list.iter().filter(|n| n.ends_with(".mp4")) {
        let i = replay_av::Reader::open(&c.output.folder.join(n)).unwrap().info().clone();
        println!("  > {n}: {:.2} s, {:?}", i.seconds, i.chapters);
        assert!((1.0..6.0).contains(&i.seconds), "{n}: {}", i.seconds);
        if i.sound.len() == 1 && i.chapters.is_empty() && !n.contains("Four kills") {
            durations.push(i.seconds);
        }
    }
    assert!(durations.iter().any(|&s| (2.65..3.5).contains(&s)), "one unbroken recording despite the format change and pause: {durations:?}");
    println!("  > {:?}", LIGHTS.lock().unwrap());
    drop(_cleanup);
}
