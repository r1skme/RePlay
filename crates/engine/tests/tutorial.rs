//! Synthetic tutorial recorded in memory. Exercises real files and encoded
//! pixels without a display, mouse, microphone or clipboard.
use replay_av::{effects::*, *};
use replay_core::config::{CodecWish, Container, Quality};
use replay_core::guide::{self, Point, Track};
use replay_core::ring::{Codec, Format, Packet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

struct Fixture(PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        if self.0.parent() == Some(std::env::temp_dir().as_path()) && self.0.file_name().unwrap().to_string_lossy().starts_with("replay-tutorial-") {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

fn scene(folder: &Path) -> (PathBuf, Effects) {
    make_scene(folder, false)
}

fn make_scene(folder: &Path, changes: bool) -> (PathBuf, Effects) {
    let path = folder.join(if changes { "Вставка.mp4" } else { "Урок.mp4" });
    let wish = Wish { width: 640, height: 360, fps: (30, 1), quality: Quality::Balanced, ..Default::default() };
    let mut encoder = VideoEncoder::open_named("h264_mf", Codec::H264, &wish, None).unwrap();
    let mut packets = Vec::new();
    let mut collect = |o: Out| packets.push((o.key, o.pts, o.dts, o.data.to_owned()));
    let mut track = guide::Writer::default();
    for slot in 0..90 {
        let mut picture = encoder.picture().unwrap();
        let f = picture.get_mut();
        for y in 0..360 {
            let row = unsafe { std::slice::from_raw_parts_mut(f.data[0].add(y * f.linesize[0] as usize), 640) };
            let flip = changes && slot >= 45;
            row[..320].fill(if flip { 180 } else { 24 });
            row[320..].fill(if flip { 24 } else { 180 });
        }
        for y in 0..180 {
            unsafe { std::slice::from_raw_parts_mut(f.data[1].add(y * f.linesize[1] as usize), 640) }.fill(128);
        }
        encoder.send(&picture, slot, slot % 30 == 0).unwrap();
        encoder.receive(&mut collect).unwrap();
        let down = if (30..32).contains(&slot) { guide::LEFT } else { 0 };
        track.push(&path, slot * 1_000_000 / 30, Some(Point::at(0.8, 0.5, down)));
    }
    encoder.finish().unwrap();
    encoder.receive(collect).unwrap();
    let format = Format { streams: vec![encoder.stream(Some(&packets[0].3))], began: 0, game: "Demo".into() };
    let mut mux = Muxer::create(&path, &format, &FileOptions::default(), 0).unwrap();
    mux.chapter(1_000_000, "Click");
    for (key, pts, dts, data) in packets {
        mux.write(&Packet { pointer: None, stream: 0, key, pts, dts, data: &data }).unwrap();
    }
    mux.finish().unwrap();
    track.finish(path.metadata().unwrap().len()).unwrap();
    let track = Arc::new(Track::read(&path).unwrap());
    let mut style = guide::Style { power: 2., scale: 2., ..Default::default() };
    style.suggest(&track, 3.);
    assert_eq!(style.zooms.len(), 1);
    let mut effects = Effects::default();
    effects.guides.insert(path.clone(), Guide { track, style });
    effects.layers.push(Layer {
        treatment: Treatment::Artwork,
        video: None,
        from: 0.65,
        to: 1.8,
        path: Default::default(),
        stamp: Stamp::new(Bitmap::solid([0, 0, 255, 255]), [0.05, 0.1, 0.2, 0.2]),
        fade: 0.,
        animation: Default::default(),
    });
    let path_of_mask = &mut effects.layers[0].path;
    for (time, x, width) in [(1., 0.15, 0.2), (1.7, 0.78, 0.12)] {
        path_of_mask.put(replay_av::motion::Keyframe { at: (time - 0.65) / 1.15, centre: [x, 0.2], size: [width, 0.2] }, 0.);
    }
    (path, effects)
}

fn luma(source: &mut PictureSource, time: f64) -> Vec<u8> {
    let f = source.at(time + 0.003).unwrap().unwrap().get();
    let mut pixels = Vec::new();
    for y in 0..f.height as usize {
        let row = unsafe { std::slice::from_raw_parts(f.data[0].add(y * f.linesize[0] as usize), f.width as usize) };
        pixels.extend_from_slice(row);
    }
    pixels
}

#[test]
fn click_zoom_mask_and_return_are_visible_in_export() {
    let dir = std::env::temp_dir().join(format!("replay-tutorial-{}-{}", std::process::id(), replay_core::files::unix_ms()));
    std::fs::create_dir(&dir).unwrap();
    let fixture = Fixture(dir);
    let (path, effects) = scene(&fixture.0);
    for accelerated in [false, true] {
        let to = fixture.0.join(format!("output-{accelerated}.mp4"));
        let job = Render {
            parts: vec![Part { hold: None, path: path.clone(), from: 0., to: 3., speed: 1. }],
            to: to.clone(),
            container: Container::Mp4,
            size: (640, 360),
            fps: (30, 1),
            shape: Shape::Bars,
            codec: CodecWish::H264,
            quality: Quality::High,
            most_bytes: 0,
            gains: vec![],
            kbps: 96,
            fade: 0.,
            vendor: 0,
            effects: effects.clone(),
        };
        let run = if accelerated { replay_engine::gpu::editing::render } else { render };
        run(&job, &mut |_| true).unwrap();
        assert!(!guide::sidecar(&to).exists());
        let info = Reader::open(&to).unwrap().info().clone();
        assert!(info.chapters.iter().any(|(t, label)| (*t - 1.).abs() < 0.02 && label == "Click"), "{:?}", info.chapters);
        let mut source = PictureSource::open(&to, 0.).unwrap();
        let start = luma(&mut source, 0.2);
        let focus = luma(&mut source, 1.);
        let midway = luma(&mut source, 1.35);
        let final_position = luma(&mut source, 1.7);
        let end = luma(&mut source, 2.9);
        let side = 190 * 640 + 150;
        let label = 60 * 640 + 80;
        let centre = 190 * 640 + 500;
        println!("hardware requested {accelerated}: left {} -> {} -> {}, stamp {}, right {}", start[side], focus[side], end[side], focus[label], focus[centre]);
        assert!(start[side] < 38 && end[side] < 38 && focus[side] > 160);
        assert!((49..=80).contains(&focus[label]), "stamp missing");
        assert!(focus[centre] > 160);
        for (image, x) in [(&midway, 298), (&final_position, 500)] {
            assert!((49..=80).contains(&image[74 * 640 + x]), "moving mask missing at {x}");
            assert!(image[label] > 160 || image[label] < 40, "mask trail");
        }
        let arrow = (180..212).any(|y| focus[y * 640 + 382..y * 640 + 409].iter().any(|v| *v > 215));
        assert!(arrow, "missing bright mouse pointer");
        if !accelerated {
            let gif = fixture.0.join("guide.gif");
            gif_edited(&job.parts, &gif, (320, 180), 12, Shape::Bars, &effects, &mut |_| true).unwrap();
            assert!(gif.metadata().unwrap().len() > 1000);
        }
        let mut dip = job.clone();
        dip.to = fixture.0.join(format!("dip-{accelerated}.mp4"));
        dip.parts =
            vec![Part { hold: None, path: path.clone(), from: 0., to: 1.5, speed: 1. }, Part { hold: None, path: path.clone(), from: 1.5, to: 3., speed: 1. }];
        dip.effects = Effects::default();
        dip.effects.joins = replay_av::effects::Joins::between(&dip.parts, 0.6);
        run(&dip, &mut |_| true).unwrap();
        let info = Reader::open(&dip.to).unwrap().info().clone();
        assert!((info.seconds - 3.).abs() < 0.05 && info.sound.is_empty());
        let mut d = PictureSource::open(&dip.to, 0.).unwrap();
        let before = luma(&mut d, 1.1);
        let join = luma(&mut d, 1.5);
        let after = luma(&mut d, 1.9);
        assert!(before.iter().any(|v| *v > 150) && after.iter().any(|v| *v > 150));
        assert!(join.iter().all(|v| *v < 27), "missing dip to black");
        let pixels = still(&dip.parts[1], 1.5, 1.5, 3., dip.size, dip.shape, &dip.effects).unwrap();
        assert!(pixels.chunks_exact(4).all(|px| px[1] < 9));
    }
}

#[test]
fn two_moving_insets_reuse_frames_at_different_times_without_changing_the_background() {
    let dir = std::env::temp_dir().join(format!("replay-tutorial-{}-inset-{}", std::process::id(), replay_core::files::unix_ms()));
    std::fs::create_dir(&dir).unwrap();
    let fixture = Fixture(dir);
    let (path, _) = scene(&fixture.0);
    let (source, _) = make_scene(&fixture.0, true);
    let mut effects = Effects::default();
    let video = inset::Video::open(source.clone()).unwrap();
    for n in 0..2 {
        let input = inset::Video { start: 0.25, speed: if n == 0 { 1. } else { 0.5 }, frame: inset::Frame::Circle, mirror: n == 0, ..video.clone() };
        effects.layers.push(Layer {
            treatment: Treatment::Artwork,
            from: 0.5,
            to: 2.75,
            stamp: Stamp::new(Bitmap::solid([0; 4]), [0.05 + 0.25 * n as f32, 0.15, 0.225, 0.4]),
            path: Default::default(),
            video: Some(input),
            fade: 0.,
            animation: Default::default(),
        });
    }
    let mut samples = inset::Frames::default();
    let part = Part { hold: None, path: path.clone(), from: 0., to: 3., speed: 1. };
    for at in [1., 2., 1.2, 2.5] {
        let s = effects.at(&path, (640, 360), at, at, 3., (640, 360), Shape::Bars);
        let images = samples.decode(&s.inserts, &mut || true).unwrap().unwrap();
        let again = samples.decode(&s.inserts, &mut || true).unwrap().unwrap();
        assert!(Arc::ptr_eq(&images[0], &again[0]));
        let patch = |i: usize| {
            let img = &images[i];
            img.pixels[(img.width * img.height / 2 + img.width / 4) as usize * 4]
        };
        assert_eq!(patch(0) > 140, at < 1.75);
        assert!(patch(1) < 40);
        let still = still(&part, at, at, 3., (640, 360), Shape::Bars, &effects).unwrap();
        assert_eq!(still[(640 * 120 + 70) * 4] > 140, at < 1.75);
        assert!(still[(640 * 56 + 34) * 4] < 40);
        assert!(still[(640 * 120 + 300) * 4] > 140);
    }
    for accelerated in [false, true] {
        let to = fixture.0.join(format!("overlay-{accelerated}.mp4"));
        let job = Render {
            parts: vec![part.clone()],
            to: to.clone(),
            container: Container::Mp4,
            size: (640, 360),
            fps: (30, 1),
            shape: Shape::Bars,
            codec: CodecWish::H264,
            quality: Quality::High,
            most_bytes: 0,
            gains: vec![],
            kbps: 96,
            fade: 0.,
            vendor: 0,
            effects: effects.clone(),
        };
        let run = if accelerated { replay_engine::gpu::editing::render } else { render };
        run(&job, &mut |_| true).unwrap();
        let mut reader = PictureSource::open(&to, 0.).unwrap();
        for at in [0.1, 0.9, 1.7, 1.8, 2.6, 2.9] {
            let pixels = luma(&mut reader, at);
            let visible = (0.5..2.75).contains(&at);
            let a = pixels[120 * 640 + 70];
            let b = pixels[120 * 640 + 300];
            println!("accelerated={accelerated} at={at} overlay luma {a} {b}");
            assert_eq!(a > 140, visible && at < 1.75);
            assert_eq!(b > 140, visible);
            assert!(pixels[56 * 640 + 34] < 45);
        }
    }
    let gif = fixture.0.join("overlay.gif");
    gif_edited(std::slice::from_ref(&part), &gif, (640, 360), 12, Shape::Bars, &effects, &mut |_| true).unwrap();
    let animation = inset::Video::open(gif).unwrap();
    assert!((animation.duration - 3.).abs() < 0.03, "{}", animation.duration);
    let mut frames = inset::Frames::default();
    for at in [1., 2., 4.0] {
        let request = inset::Request { video: animation.clone(), time: animation.source_time(at), layer: 0, stamp: 0, bounds: (640, 360) };
        let frame = frames.decode(&[request], &mut || true).unwrap().unwrap();
        let blue = frame[0].pixels[(120 * 640 + 70) * 4];
        assert_eq!(blue > 120, at != 2.);
    }
    // Broken references must fail the export and never emit an old poster.
    drop(frames);
    drop(samples);
    std::fs::rename(&source, fixture.0.join("moved.mp4")).unwrap();
    let failed = fixture.0.join("missing.gif");
    assert!(gif_edited(&[part], &failed, (320, 180), 12, Shape::Bars, &effects, &mut |_| true).is_err());
    assert!(!failed.exists());
}

#[test]
fn long_gifs_coalesce_holds_keep_their_clock_and_cancel_cleanly() {
    let dir = std::env::temp_dir().join(format!("replay-tutorial-{}-gif-{}", std::process::id(), replay_core::files::unix_ms()));
    std::fs::create_dir(&dir).unwrap();
    let fixture = Fixture(dir);
    let (path, _) = scene(&fixture.0);
    let parts = vec![Part { hold: None, path: path.clone(), from: 0., to: 3., speed: 1. }; 4];
    let gif = fixture.0.join("twelve.gif");
    let mut effects = Effects::default();
    // Boundaries deliberately fall both inside and across palette batches.
    effects.layers.push(Layer {
        treatment: Treatment::Artwork,
        video: None,
        from: 3.75,
        to: 9.2,
        path: Default::default(),
        stamp: Stamp::new(Bitmap::solid([0, 0, 255, 255]), [0.1, 0.2, 0.22, 0.5]),
        fade: 0.,
        animation: Animation::Still,
    });
    let mut last = 0.;
    let bytes = gif_edited(&parts, &gif, (400, 224), 24, Shape::Bars, &effects, &mut |p| {
        assert!(p >= last && p <= 1.);
        last = p;
        true
    })
    .unwrap();
    assert_eq!(last, 1.);
    assert!(bytes < 100_000, "{bytes} bytes for a mostly stationary background");
    let animation = inset::Video::open(gif.clone()).unwrap();
    assert!((animation.duration - 12.).abs() < 0.01);
    let mut frames = inset::Frames::default();
    let mut sky = None;
    for time in [0., 2.7, 3.6, 3.85, 5.95, 7., 9.1, 9.3, 11.7, 13.] {
        let request = inset::Request { time: animation.source_time(time), layer: 0, stamp: 0, video: animation.clone(), bounds: (400, 224) };
        let list = frames.decode(&[request], &mut || true).unwrap().unwrap();
        let bgra = |x: usize, y: usize| {
            let n = (400 * y + x) * 4;
            list[0].pixels[n..n + 4].to_vec()
        };
        let bg = bgra(330, 126);
        if let Some(ref old) = sky {
            assert_eq!(&bg, old, "background changed at {time}")
        }
        sky = Some(bg);
        let patch = bgra(76, 110);
        assert_eq!(patch[2] > 180 && patch[0] < 50, (3.75..9.2).contains(&time), "{patch:?} at {time}");
    }
    let files = || std::fs::read_dir(&fixture.0).unwrap().count();
    let before = files();
    for threshold in [0.15, 0.78, 0.9999] {
        let file = fixture.0.join("aborted.gif");
        assert!(gif_edited(&parts, &file, (320, 180), 15, Shape::Bars, &effects, &mut |p| p < threshold).is_err());
        assert!(!file.exists());
        assert_eq!(files(), before);
    }
    assert!(gif_edited(&parts, &gif, (160, 90), 12, Shape::Bars, &effects, &mut |_| true).is_err());
    assert_eq!(gif.metadata().unwrap().len(), bytes);
}

#[test]
fn overlapping_spotlights_and_keyframed_mosaic_use_the_same_picture_grid() {
    let dir = std::env::temp_dir().join(format!("replay-tutorial-{}-spots-{}", std::process::id(), replay_core::files::unix_ms()));
    std::fs::create_dir(&dir).unwrap();
    let fixture = Fixture(dir);
    let (path, _) = scene(&fixture.0);
    let part = Part { hold: None, path: path.clone(), from: 0., to: 3., speed: 1. };
    let mut effects = Effects::default();
    for (treatment, rect) in
        [(Treatment::Mosaic(90), [0.375, 0.4, 0.25, 0.2]), (Treatment::Focus, [0.35, 0.24, 0.26, 0.54]), (Treatment::Focus, [0.57, 0.27, 0.2, 0.42])]
    {
        let mut stamp = Stamp::new(Bitmap::solid([0, 0, 0, 255]), rect);
        if treatment == Treatment::Focus {
            stamp.opacity = 0.6;
        }
        effects.layers.push(Layer { treatment, video: None, from: 0.5, to: 2.5, path: Default::default(), stamp, fade: 0., animation: Animation::Still });
    }
    for (at, x) in [(0., 0.5), (0.4, 0.5), (0.85, 0.8)] {
        effects.layers[0].path.put(motion::Keyframe { at, centre: [x, 0.5], size: [0.25, 0.2] }, 0.);
    }
    for accelerated in [false, true] {
        let to = fixture.0.join(format!("regions-{accelerated}.mp4"));
        let job = Render {
            parts: vec![part.clone()],
            to: to.clone(),
            container: Container::Mp4,
            size: (640, 360),
            fps: (30, 1),
            shape: Shape::Bars,
            codec: CodecWish::H264,
            quality: Quality::High,
            most_bytes: 0,
            gains: vec![],
            kbps: 96,
            fade: 0.,
            vendor: 0,
            effects: effects.clone(),
        };
        let run = if accelerated { replay_engine::gpu::editing::render } else { render };
        run(&job, &mut |_| true).unwrap();
        let mut reader = PictureSource::open(&to, 0.).unwrap();
        for time in [0.15, 1., 2.35, 2.85] {
            let image = luma(&mut reader, time);
            let sample = |x: usize| image[178 * 640 + x];
            let pixels = [312, 327, 350, 380, 415, 550].map(sample);
            println!("tiles accelerated={accelerated} t={time} {pixels:?}");
            let r = if time == 1. { [102, 102] } else { [24, 180] };
            let expected = [r[0], r[1], 180, 180, 180, if (0.5..2.5).contains(&time) { 82 } else { 180 }];
            for (v, expected) in pixels.into_iter().zip(expected) {
                assert!(v.abs_diff(expected) < 12, "{v} expected {expected}");
            }
        }
    }
    let pixels = still(&part, 1., 1., 3., (640, 360), Shape::Bars, &effects).unwrap();
    let check = |pixels: &[u8]| {
        let pixel = |x: usize| pixels[(178 * 640 + x) * 4];
        assert!(pixel(312).abs_diff(pixel(327)) < 4 && (80..120).contains(&pixel(312)));
        assert!(pixel(380) > 160 && pixel(415) > 160 && pixel(550) < 96);
    };
    check(&pixels);
    let gif = fixture.0.join("focus.gif");
    gif_edited(&[part], &gif, (640, 360), 12, Shape::Bars, &effects, &mut |_| true).unwrap();
    let video = inset::Video::open(gif).unwrap();
    let request = inset::Request { video, time: 1., layer: 0, stamp: 0, bounds: (640, 360) };
    let frame = inset::Frames::default().decode(&[request], &mut || true).unwrap().unwrap();
    check(&frame[0].pixels);
}
