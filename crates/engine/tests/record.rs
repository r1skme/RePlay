//! Records the real screen of this PC and looks at the files that come out. Needs `REPLAY_AV`.

mod cleanup;

use replay_av::{Reader, VideoDecoder};
use replay_core::config::*;
use replay_core::ring::Place;
use replay_engine::capture::Wanted;
use replay_engine::gpu::{main_monitor, now};
use replay_engine::session::Session;
use replay_engine::store::{Event, Msg, Record, Save, Store, plan};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

/// Two recorders at once do not happen on a real PC, and would only measure each other.
static ALONE: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn config(folder: &Path) -> Config {
    let mut c = Config::default();
    c.output.folder = folder.join("clips");
    c.output.by_game = false;
    c.video.size = Size::Height(540);
    c.video.fps = 30;
    c.video.quality = Quality::Light;
    c
}

fn home(name: &str) -> PathBuf {
    let f = std::env::temp_dir().join(format!("replay-record-{name}-{}-{}", std::process::id(), replay_core::files::unix_ms()));
    assert!(std::env::var_os("REPLAY_TEST_SILENT").is_some(), "Set REPLAY_TEST_SILENT=1 to test without opening audio inputs.");
    std::fs::create_dir(&f).unwrap();
    f
}

fn pictures(path: &Path) -> Vec<f64> {
    let mut r = Reader::open(path).unwrap();
    let mut v = VideoDecoder::open(&r, None, 2).unwrap();
    let mut list = Vec::new();
    while let Some(p) = r.read().unwrap() {
        if Some(p.stream) == Some(0) {
            v.send(&p).unwrap();
        }
        while let Some((_, t)) = v.receive().unwrap() {
            list.push(t);
        }
    }
    v.finish();
    while let Some((_, t)) = v.receive().unwrap() {
        list.push(t);
    }
    list
}

fn wait(events: &Receiver<Event>) -> Event {
    events.recv_timeout(Duration::from_secs(15)).expect("an event")
}

fn even(list: &[f64], fps: f64) {
    let worst = list.windows(2).map(|w| ((w[1] - w[0]) * fps - 1.0).abs()).fold(0.0, f64::max);
    assert!(worst < 0.1, "pictures are not evenly spaced: {worst}");
}

#[test]
#[ignore = "requires explicit desktop capture permission and a local interactive session"]
fn replay_and_recording() {
    both(Method::Wgc, false);
}

#[test]
#[ignore = "requires explicit desktop capture permission and a local interactive session"]
fn replay_and_recording_by_duplication() {
    both(Method::Duplication, false);
}

#[test]
#[ignore = "uses the desktop and opt-in mouse metadata"]
fn guide_record_and_replay() {
    both(Method::Wgc, true);
}

fn both(method: Method, guide: bool) {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let home = home("both");
    let _cleanup = cleanup::Owned(home.clone());
    let mut c = config(&home);
    c.video.method = method;
    c.video.guide = guide;
    let (send, events) = channel();
    let mut store = Store::start(move |e| drop(send.send(e)));
    store.send.send(Msg::Ring(Some(plan(&c, 5_000_000)))).unwrap();
    let mut s = Session::start(&c, Wanted::Screen(main_monitor()), "", 0, store.send.clone(), Default::default()).unwrap();
    println!("  > {:?}", s.about);

    std::thread::sleep(Duration::from_secs(3));
    // The recording begins two seconds in the past.
    store.send.send(Msg::Record(Record { ticket: 0, title: "Long".into(), output: c.output.clone(), audio: c.audio.clone(), lead_in: 2.0 })).unwrap();
    std::thread::sleep(Duration::from_secs(1));
    store.send.send(Msg::Marker("Here".into())).unwrap();
    store.send.send(Msg::Pause(true)).unwrap();
    std::thread::sleep(Duration::from_secs(2));
    store.send.send(Msg::Pause(false)).unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    store
        .send
        .send(Msg::Save(Save { ticket: None, seconds: Some(4.0), at: now(), title: "Replay".into(), output: c.output.clone(), audio: c.audio.clone() }))
        .unwrap();
    println!("  > {:?} {:?} ended {:?}", s.stats, store.stats, s.ended());
    let event = wait(&events);
    let Event::Saved { path, seconds, bytes } = event else { panic!("{event:?}") };
    assert_eq!(replay_core::guide::sidecar(&path).exists(), guide);
    if guide {
        assert!(!replay_core::guide::Track::read(&path).unwrap().is_empty());
    }
    let list = pictures(&path);
    println!("  > replay {seconds:.2} s, {bytes} bytes, {} pictures, {:?}", list.len(), path.file_name().unwrap());
    assert!((3.9..=5.2).contains(&seconds), "{seconds}");
    even(&list, 30.0);
    let info = Reader::open(&path).unwrap().info().clone();
    assert!(!info.sound.is_empty());
    assert_eq!(info.chapters.last().unwrap().1, "Here");

    store.send.send(Msg::StopRecord).unwrap();
    let Event::Recorded { path, seconds, .. } = wait(&events) else { panic!("not recorded") };
    assert_eq!(replay_core::guide::sidecar(&path).exists(), guide);
    if guide {
        assert!(!replay_core::guide::Track::read(&path).unwrap().is_empty());
    }
    let list = pictures(&path);
    println!("  > recording {seconds:.2} s, {} pictures", list.len());
    // 2 from before, 1 until the pause, and what came after the next keyframe.
    assert!((3.0..=6.2).contains(&seconds), "{seconds}");
    even(&list, 30.0);

    let (fresh, repeated, lost) = (&s.stats.fresh, &s.stats.repeated, &s.stats.lost);
    println!("  > {fresh:?} new, {repeated:?} repeated, {lost:?} lost, ended {:?}", s.ended());
    assert_eq!(s.ended(), None);
    s.stop();
    store.stop();
    drop(_cleanup);
}

#[test]
#[ignore = "requires explicit desktop capture permission and a local interactive session"]
fn a_crash_leaves_the_replay_on_the_drive() {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let home = home("crash");
    let _cleanup = cleanup::Owned(home.clone());
    let mut c = config(&home);
    c.replay.keep = Keep::Disk;
    c.replay.folder = Some(home.join("buffer"));
    let settings = plan(&c, 5_000_000);
    assert!(matches!(settings.place, Place::Disk(_)));
    let (send, events) = channel();
    let mut store = Store::start(move |e| drop(send.send(e)));
    store.send.send(Msg::Ring(Some(settings))).unwrap();
    let mut s = Session::start(&c, Wanted::Screen(main_monitor()), "Game", 0, store.send.clone(), Default::default()).unwrap();
    std::thread::sleep(Duration::from_secs(5));
    // What a crash leaves: the files as they are right now.
    let copy = home.join("copy");
    std::fs::create_dir_all(&copy).unwrap();
    for f in std::fs::read_dir(home.join("buffer")).unwrap().flatten() {
        std::fs::copy(f.path(), copy.join(f.file_name())).unwrap();
    }
    s.stop();
    store.stop();
    assert_eq!(std::fs::read_dir(home.join("buffer")).unwrap().count(), 0, "an ordinary end cleans up");

    let (send, recovered) = channel();
    let store = Store::start(move |e| drop(send.send(e)));
    store.send.send(Msg::Recover(copy, c.output.clone(), c.audio.clone())).unwrap();
    let Event::Saved { path, seconds, .. } = wait(&recovered) else { panic!("not recovered") };
    println!("  > {seconds:.2} s came back: {:?}", path.file_name().unwrap());
    assert!(seconds > 1.9);
    even(&pictures(&path), 30.0);
    drop((store, events));
    drop(_cleanup);
}

#[test]
#[ignore = "requires explicit desktop capture permission and a local interactive session"]
fn overload_preserves_the_take_and_its_audio_clock() {
    use std::sync::atomic::Ordering::Relaxed;
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let home = home("overload");
    let _cleanup = cleanup::Owned(home.clone());
    let mut c = config(&home);
    c.video.fps = 60;
    c.video.constant = true;
    let (tx, rx) = channel();
    let mut store = Store::start(move |e| drop(tx.send(e)));
    store.send.send(Msg::Ring(Some(plan(&c, 5_000_000)))).unwrap();
    store.send.send(Msg::Record(Record { ticket: 0, title: "Load".into(), output: c.output.clone(), audio: c.audio.clone(), lead_in: 0. })).unwrap();
    let mut s = Session::start(&c, Wanted::Screen(main_monitor()), "", 0, store.send.clone(), Default::default()).unwrap();
    // Inject only the pressure signal. Do not artificially saturate the GPU
    // or require a particular encoder model to exercise the rate switch.
    std::thread::sleep(Duration::from_millis(550));
    s.stats.lost.fetch_add(16, Relaxed);
    std::thread::sleep(Duration::from_millis(1100));
    let reduced = s.stats.sampling.load(Relaxed);
    assert!((5..60).contains(&reduced));
    store.send.send(Msg::Marker("After".into())).unwrap();
    std::thread::sleep(Duration::from_millis(1750));
    s.stop();
    store.send.send(Msg::StopRecord).unwrap();
    store.stop();
    let Event::Recorded { path, seconds, .. } = wait(&rx) else { panic!("recording missing") };
    assert!(rx.try_recv().is_err(), "a rate adjustment must not create a second file");
    let pts = pictures(&path);
    assert!(pts.windows(2).all(|t| t[1] > t[0]));
    assert!(pts.iter().filter(|&&t| t < 0.85).count() >= 45);
    let late = pts.iter().filter(|&&t| (1.75..2.75).contains(&t)).count() as i64;
    assert!((late - reduced as i64).abs() <= 2, "{late} frames vs target {reduced}");
    let mut reader = Reader::open(&path).unwrap();
    let (when, caption) = reader.info().chapters.last().unwrap();
    assert_eq!(caption, "After");
    assert!((1.40..1.9).contains(when), "{when}");
    let audio = reader.info().sound.first().unwrap().stream;
    let mut last = 0.;
    let mut keys = vec![];
    while let Some(p) = reader.read().unwrap() {
        if p.stream == audio {
            last = p.time;
        }
        if p.stream == 0 && p.key {
            keys.push(p.time);
        }
    }
    let video = *pts.last().unwrap();
    println!("60 -> {reduced} FPS: {seconds:.3} s, video ends {video:.3}, audio {last:.3}, IDRs {keys:?}");
    assert!((3.1..3.7).contains(&seconds));
    assert!((video - last).abs() < 0.08);
    assert!(keys.len() >= 3 && keys.windows(2).all(|ts| ts[1] - ts[0] < 1.12));
}

#[test]
#[ignore = "requires explicit desktop capture permission and a local interactive session"]
fn editor_trims_a_replay_and_a_crash_resistant_recording() {
    use replay_av::{Part, Render, Shape};
    use replay_engine::gpu::editing;
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let home = home("splice");
    let _cleanup = cleanup::Owned(home.clone());
    let mut c = config(&home);
    c.video = Video { size: Size::Height(1080), ..Default::default() };
    let (send, events) = channel();
    let mut store = Store::start(move |e| drop(send.send(e)));
    store.send.send(Msg::Ring(Some(plan(&c, 5_000_000)))).unwrap();
    store.send.send(Msg::Record(Record { ticket: 0, title: "Take".into(), output: c.output.clone(), audio: c.audio.clone(), lead_in: 0. })).unwrap();
    let mut s = Session::start(&c, Wanted::Screen(main_monitor()), "", 0, store.send.clone(), Default::default()).unwrap();
    std::thread::sleep(Duration::from_millis(1650));
    store.send.send(Msg::Marker("Point".into())).unwrap();
    std::thread::sleep(Duration::from_millis(1900));
    store
        .send
        .send(Msg::Save(Save { ticket: None, seconds: Some(4.), at: now(), title: "Replay".into(), output: c.output.clone(), audio: c.audio.clone() }))
        .unwrap();
    let Event::Saved { path: replay, .. } = wait(&events) else {
        panic!("missing replay");
    };
    s.stop();
    store.send.send(Msg::StopRecord).unwrap();
    store.stop();
    let Event::Recorded { path: take, .. } = wait(&events) else {
        panic!("missing recording");
    };
    for (kind, path) in [("replay", replay), ("recording", take)] {
        let mut original = Reader::open(&path).unwrap();
        let info = original.info().clone();
        assert!(info.seconds > 3.);
        let (start, end) = (21usize, 176usize);
        let cut = home.join(format!("{kind}-short.mp4"));
        let r = Render {
            parts: vec![Part { hold: None, path, from: start as f64 / 60., to: end as f64 / 60., speed: 1. }],
            to: cut.clone(),
            container: Container::Mp4,
            size: (info.width, info.height),
            fps: (60, 1),
            shape: Shape::Bars,
            codec: CodecWish::Auto,
            quality: Quality::High,
            most_bytes: 0,
            gains: vec![],
            kbps: 192,
            fade: 0.,
            vendor: 0,
            effects: Default::default(),
        };
        let before = std::time::Instant::now();
        editing::render(&r, &mut |_| true).unwrap();
        let time = before.elapsed();
        let mut output = Reader::open(&cut).unwrap();
        assert!((output.info().seconds - r.seconds()).abs() < 0.045);
        assert_eq!(output.info().chapters.last().unwrap().1, "Point");
        assert!((info.chapters.last().unwrap().0 - r.parts[0].from - output.info().chapters.last().unwrap().0).abs() < 0.02);
        original.select(&[original.video.unwrap()]);
        output.select(&[output.video.unwrap()]);
        let mut identical = 0;
        for i in 0..end {
            let original = original.read().unwrap().unwrap();
            if i < start {
                continue;
            }
            let edited = output.read().unwrap().unwrap();
            if original.bytes() == edited.bytes() {
                identical += 1;
            }
        }
        assert!(output.read().unwrap().is_none());
        let pts = pictures(&cut);
        assert_eq!(pts.len(), end - start);
        even(&pts, 60.);
        println!("{kind}: {} ({}) {}x{}, {} frames, {identical} reused in {time:?}", s.about.encoder, info.codec, info.width, info.height, pts.len());
        if std::env::var_os("REPLAY_EXPECT_SPLICE").is_some() {
            assert!(identical >= end - 61);
        }
    }
}

#[test]
#[ignore = "requires explicit desktop capture permission and a local interactive session"]
fn sparse_short_take_has_its_last_frame() {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let home = home("sparse");
    let _cleanup = cleanup::Owned(home.clone());
    let mut c = config(&home);
    c.video.constant = false;
    c.video.fps = 60;
    // Audio would extend the container past the final video packet.
    c.audio.tracks.clear();
    let (send, events) = channel();
    let mut store = Store::start(move |e| drop(send.send(e)));
    store.send.send(Msg::Record(Record { ticket: 0, title: "Sparse".into(), output: c.output.clone(), audio: c.audio.clone(), lead_in: 0. })).unwrap();
    let screen = replay_engine::gpu::monitors().into_iter().find(|m| *m != main_monitor()).unwrap_or_else(main_monitor);
    let mut session = Session::start(&c, Wanted::Screen(screen), "", 0, store.send.clone(), Default::default()).unwrap();
    let start = std::time::Instant::now();
    std::thread::sleep(Duration::from_millis(1930));
    let live = start.elapsed().as_secs_f64();
    session.stop();
    store.send.send(Msg::StopRecord).unwrap();
    let Event::Recorded { path, seconds, .. } = wait(&events) else { panic!("missing short take") };
    let timestamps = pictures(&path);
    let last = timestamps.last().copied().expect("missing last frame");
    println!("Sparse {live:.3}s real, {seconds:.3}s container, {} decoded frames, last {last:.3}s", timestamps.len());
    assert!(timestamps.windows(2).all(|t| t[0] < t[1]));
    assert!(timestamps[0].abs() < 0.02 && (live - last).abs() < 0.17);
    assert!(session.ended().is_none());
    store.stop();
}
