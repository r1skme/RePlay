//! Explicit, short local test. Uses physical displays, no sound devices.
//! The output and the cursor sidecars are discarded even on a failed assertion.
mod cleanup;
use replay_core::{
    config::*,
    ipc::{Answer, Command, DisplayAction, Status},
};
use replay_engine::control::{self, Act, Control, Handle, Outside};
use std::{
    path::Path,
    thread,
    time::{Duration, Instant},
};

struct Trial(Handle, Option<thread::JoinHandle<()>>);
impl Drop for Trial {
    fn drop(&mut self) {
        self.0.tell(Act::Quit);
        if let Some(t) = self.1.take() {
            let _ = t.join();
        }
    }
}
impl Trial {
    fn command(&self, c: Command) {
        assert_eq!(self.0.ask(c), Answer::Done);
    }
    fn wait(&self, test: impl Fn(&Status) -> bool) -> Status {
        let start = Instant::now();
        loop {
            let Answer::Status(s) = self.0.ask(Command::Status) else { panic!("missing response") };
            if test(&s) {
                return *s;
            }
            assert!(
                start.elapsed().as_secs() < 8,
                "session stalled: {} feeds, {} files, {} frames, {} {}",
                s.displays.len(),
                s.clips,
                s.total,
                s.problem,
                s.unavailable
            );
            thread::sleep(Duration::from_millis(50));
        }
    }
}

fn inspect(path: &Path) -> (u32, u32, f64, f64) {
    let mut r = replay_av::Reader::open(path).unwrap();
    let info = r.info().clone();
    assert_eq!(info.sound.len(), 3);
    assert!(info.chapters.iter().any(|(_, label)| label == "Together"));
    let mark = info.chapters.iter().find(|(_, label)| label == "Together").unwrap().0;
    let mut v = replay_av::VideoDecoder::open(&r, None, 2).unwrap();
    let mut ts = vec![];
    let mut last = [0.; 3];
    while let Some(p) = r.read().unwrap() {
        if p.stream == 0 {
            v.send(&p).unwrap();
            while let Some((_, t)) = v.receive().unwrap() {
                ts.push(t);
            }
        } else if let Some(n) = info.sound.iter().position(|a| a.stream == p.stream) {
            assert!(p.time >= last[n] - 0.01);
            last[n] = p.time;
        }
    }
    v.finish();
    while let Some((_, t)) = v.receive().unwrap() {
        ts.push(t);
    }
    let end = ts.last().copied().unwrap();
    println!("Decoded {}×{}: {} frames to {end:.4}s; marker {mark:.4}s; ends of silent tracks {last:?}", info.width, info.height, ts.len());
    assert!(end > 1.2);
    assert!(ts.windows(2).all(|w| w[1] > w[0] && w[1] - w[0] < 0.070));
    assert!(last.iter().all(|audio| (end - audio).abs() < 0.14));
    (info.width, info.height, end, mark)
}
fn movies(folder: &Path) -> Vec<std::path::PathBuf> {
    let mut items = std::fs::read_dir(folder).unwrap().flatten().map(|p| p.path()).filter(|p| p.extension().is_some_and(|v| v == "mp4")).collect::<Vec<_>>();
    items.sort();
    items
}
#[test]
#[ignore = "Requires explicit desktop capture permission and two connected monitors"]
fn simultaneous_independent_files() {
    let home = std::env::temp_dir().join(format!("replay-multi-{}-{}", std::process::id(), replay_core::files::unix_ms()));
    std::fs::create_dir(&home).unwrap();
    let _cleanup = cleanup::Owned(home.clone());
    unsafe {
        std::env::set_var("REPLAY_HOME", &home);
        std::env::set_var("REPLAY_NO_CLIPBOARD", "1");
        std::env::set_var("REPLAY_TEST_SILENT", "1");
    }
    let displays = replay_engine::gpu::screens().into_iter().take(2).map(|(_, s)| s).collect::<Vec<_>>();
    assert_eq!(displays.len(), 2, "This opt-in test requires two displays");
    let ids: Vec<String> = displays.iter().map(|s| s.id.clone()).collect();
    let mut c = Config::default();
    c.lang = Lang::En;
    c.output.folder = home.join("takes");
    c.output.by_game = false;
    c.video.target = Target::Screens(ids.clone());
    c.video.size = if std::env::var_os("REPLAY_DISPLAY_NATIVE").is_some() { Size::Native } else { Size::Height(540) };
    c.video.fps = 60;
    c.video.quality = Quality::Balanced;
    c.replay.run = Run::Manual;
    c.replay.keep = Keep::Disk;
    c.replay.folder = Some(home.join("ring"));
    c.notices.sound = 0;
    c.notices.show = false;
    c.shots.clipboard = false;
    c.audio.separate = true;
    c.audio.tracks.truncate(2);
    for t in &mut c.audio.tracks {
        t.on = true;
    }
    c.save().unwrap();
    assert_eq!(Config::load().video.target, c.video.target);
    let (handle, acts) = control::handle();
    let engine = Control::new(
        c.clone(),
        handle.clone(),
        Outside {
            capture_exe: None,
            frame: |_, _, _, _| Ok(()),
            open: |_| {},
            light: Box::new(|_, _| {}),
            keys: Box::new(|_| {}),
            settings: Box::new(|_| {}),
            quit: Box::new(|| {}),
        },
    );
    let run = Trial(handle, Some(thread::spawn(move || engine.run(acts))));
    let display = |n: usize, action| Command::Display { id: ids[n].clone(), action };
    let wait = |ms| thread::sleep(Duration::from_millis(ms));
    run.command(Command::Record);
    let status = run.wait(|s| s.displays.len() == 2 && s.displays.iter().all(|d| d.recorded_secs > 0.65));
    for d in &status.displays {
        println!("{} / {} · {}×{} at {} FPS, {}/{} dropped", d.source, d.encoder, d.width, d.height, d.fps, d.lost, d.total);
    }
    assert!(status.recording && !status.replay && status.lost == 0);
    run.command(Command::Pause);
    wait(170);
    let paused = run.wait(|s| s.paused);
    assert!(paused.displays.iter().all(|d| d.paused && d.fps == 0));
    wait(170);
    assert_eq!(run.wait(|s| s.paused).total, paused.total, "manual pause should release both screens");
    run.command(Command::Pause);
    wait(320);
    run.command(Command::Marker { text: Some("Together".into()) });
    wait(540);
    let st = run.wait(|s| s.displays.iter().all(|d| d.recorded_secs > 1.3));
    run.command(Command::Record);
    run.wait(|s| s.clips == 2 && !s.recording);
    assert_eq!(st.lost, 0);
    let list = movies(&c.output.folder);
    assert_eq!(list.len(), 2);
    let mut info = vec![];
    for (n, screen) in displays.iter().enumerate() {
        let tag = format!("Screen {}", n + 1);
        let item = inspect(list.iter().find(|p| p.file_name().unwrap().to_string_lossy().contains(&tag)).unwrap());
        assert_eq!((item.0, item.1), replay_engine::session::video_size((screen.width, screen.height), c.video.size));
        info.push(item);
    }
    let delta = (info[0].2 - info[1].2).abs();
    let mark = (info[0].3 - info[1].3).abs();
    println!("Difference after pause: tails {:.1} ms, markers {:.1} ms", delta * 1000., mark * 1000.);
    assert!(delta < 0.08 && mark < 0.08);

    c.video.guide = true;
    c.output.folder = home.join("replays");
    c.video.fps = 30;
    c.save().unwrap();
    run.command(Command::Reload);
    run.command(Command::Replay);
    let both = run.wait(|s| s.held_secs >= 1.1 && s.displays.len() == 2);
    assert!(both.on_disk && both.held_bytes == both.displays.iter().map(|d| d.held_bytes).sum::<u64>());
    run.command(Command::Record);
    wait(440);
    run.command(display(1, DisplayAction::Pause));
    wait(420);
    let mixed = run.wait(|s| s.displays[1].paused);
    assert!(mixed.recording && !mixed.paused && !mixed.displays[0].paused);
    run.command(display(1, DisplayAction::Resume));
    wait(420);
    run.command(display(1, DisplayAction::Finish));
    let one = run.wait(|s| s.clips == 3);
    assert!(one.recording && one.displays[0].recording && !one.displays[1].recording);
    run.command(display(1, DisplayAction::Save));
    let after = run.wait(|s| s.clips == 4);
    assert!(after.displays[1].held_secs > 1.7);
    run.command(display(1, DisplayAction::Start));
    wait(420);
    run.command(Command::Record);
    run.wait(|s| s.clips == 6);
    run.command(Command::KeepBeforeSwitch { ticket: 534 });
    let completed = run.wait(|s| s.checkpoint == Some((534, None)));
    assert_eq!(completed.clips, 8);
    assert_eq!(completed.lost, 0);
    let saved = movies(&c.output.folder);
    assert_eq!(saved.len(), 6);
    for file in &saved {
        let track = replay_core::guide::Track::read(file).unwrap();
        assert!(!track.is_empty());
    }
    let mut first = Vec::new();
    let mut second = Vec::new();
    for file in &saved {
        let length = replay_av::Reader::open(file).unwrap().info().seconds;
        if file.file_name().unwrap().to_string_lossy().contains("Screen 1") {
            first.push(length);
        } else {
            second.push(length);
        }
    }
    println!("Independent recording + single display replay + full checkpoint: {first:?} and {second:?}");
    assert_eq!((first.len(), second.len()), (2, 4));
    assert!(second.iter().any(|v| *v > 0.18 && *v < 0.8));
    assert!(first.iter().all(|v| *v > 1.25));
    run.command(Command::Replay);
    run.wait(|s| !s.recording && !s.replay);
    // A cold selection must not need Record All, or an encoder on
    // screen 1, before the user can start screen 2.
    c.video.guide = false;
    c.output.folder = home.join("join");
    c.save().unwrap();
    run.command(Command::Reload);
    let empty = run.wait(|s| s.displays.len() == 2 && !s.replay);
    assert!(empty.displays.iter().all(|d| d.encoder.is_empty() && d.fps == 0));
    run.command(display(1, DisplayAction::Start));
    let alone = run.wait(|s| s.recorded_secs > 0.38 && s.displays[1].recording);
    assert!(!alone.displays[0].recording && alone.displays[0].encoder.is_empty() && alone.displays[0].total == 0);
    assert_eq!(alone.width, alone.displays[1].width);
    assert!(!alone.encoder.is_empty() && alone.fps == 30);
    let delay = if std::env::var_os("REPLAY_LATE_JOIN").is_some() { 5300 } else { 740 };
    wait(delay);
    run.command(display(0, DisplayAction::Start));
    let joined = run.wait(|s| s.displays[0].recording && s.displays[0].recorded_secs > 0.31);
    assert!(joined.displays[1].recorded_secs > alone.recorded_secs + 0.6);
    assert!(joined.displays[0].recorded_secs < 0.85, "no frames from before the user started it");
    assert!(joined.displays.iter().all(|d| d.recording && d.fps == 30));
    run.command(Command::Marker { text: Some("Together".into()) });
    wait(1200);
    run.command(display(1, DisplayAction::Finish));
    let active = run.wait(|s| s.clips == 9);
    assert!(active.recording && active.displays[0].recording && !active.displays[1].recording);
    wait(320);
    run.command(display(0, DisplayAction::Finish));
    run.wait(|s| !s.recording && s.clips == 10);
    let partial = movies(&c.output.folder);
    assert_eq!(partial.len(), 2, "joining a recording must not split the other display");
    let short = inspect(partial.iter().find(|p| p.file_name().unwrap().to_string_lossy().contains("Screen 1")).unwrap());
    let long = inspect(partial.iter().find(|p| p.file_name().unwrap().to_string_lossy().contains("Screen 2")).unwrap());
    println!("Late join markers {:.3}, {:.3}, independent end times {:.3}, {:.3}", short.3, long.3, short.2, long.2);
    assert!(short.3 < 0.85 && long.3 - short.3 > 0.9 && (long.2 - short.2 - (long.3 - short.3) + 0.32).abs() < 0.35);
    // Starting replay mid-take should activate dormant displays. The
    // already recording screen remains in the same file.
    c.output.folder = home.join("enable");
    c.save().unwrap();
    run.command(Command::Reload);
    run.command(display(0, DisplayAction::Start));
    run.wait(|s| s.displays[0].recording && s.displays[0].recorded_secs > 0.35 && s.displays[1].encoder.is_empty());
    run.command(Command::Replay);
    let live = run.wait(|s| s.held_secs > 0.6);
    assert!(live.replay && live.recording && live.displays[0].recording && !live.displays[1].recording);
    assert!(live.displays.iter().all(|d| d.fps == 30 && !d.encoder.is_empty()));
    run.command(Command::Record);
    run.wait(|s| s.clips == 11);
    assert_eq!(movies(&c.output.folder).len(), 1);
    for ids in [vec![], vec![ids[0].clone(), ids[0].clone()], vec![ids[0].clone(), "disconnected".into()]] {
        c.video.target = Target::Screens(ids);
        c.save().unwrap();
        run.command(Command::Reload);
        let stopped = run.wait(|s| s.waiting && !s.unavailable.is_empty());
        assert!(stopped.width == 0 && stopped.held_secs == 0. && stopped.displays.is_empty());
        assert!(matches!(run.0.ask(Command::Record), Answer::Failed { .. }));
        assert!(matches!(run.0.ask(display(1, DisplayAction::Start)), Answer::Failed { .. }));
    }
    drop(run);
    assert_eq!(std::fs::read_dir(home.join("ring")).unwrap().count(), 0);
}
