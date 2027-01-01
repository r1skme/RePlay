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
    let path = folder.join("Урок.mp4");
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
            row[..320].fill(24);
            row[320..].fill(180);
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
        from: 0.65,
        to: 1.8,
        path:Default::default(),
        stamp: Stamp::new(Bitmap::solid([0, 0, 255, 255]), [0.05, 0.1, 0.2, 0.2]),
        fade: 0.,
        animation: Default::default(),
    });
    let path_of_mask=&mut effects.layers[0].path;
    for (time,x,width) in [(1.,0.15,0.2),(1.7,0.78,0.12)]{
        path_of_mask.put(replay_av::motion::Keyframe{at:(time-0.65)/1.15,centre:[x,0.2],size:[width,0.2]},0.);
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
            parts: vec![Part { path: path.clone(), from: 0., to: 3., speed: 1. }],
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
        let midway=luma(&mut source,1.35);
        let final_position=luma(&mut source,1.7);
        let end = luma(&mut source, 2.9);
        let side = 190 * 640 + 150;
        let label = 60 * 640 + 80;
        let centre = 190 * 640 + 500;
        println!("hardware requested {accelerated}: left {} -> {} -> {}, stamp {}, right {}", start[side], focus[side], end[side], focus[label], focus[centre]);
        assert!(start[side] < 38 && end[side] < 38 && focus[side] > 160);
        assert!((49..=80).contains(&focus[label]), "stamp missing");
        assert!(focus[centre] > 160);
        for (image,x) in [(&midway,298),(&final_position,500)] {
            assert!((49..=80).contains(&image[74*640+x]),"moving mask missing at {x}");
            assert!(image[label]>160 || image[label]<40,"mask trail");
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
        dip.parts = vec![Part { path: path.clone(), from: 0., to: 1.5, speed: 1. }, Part { path: path.clone(), from: 1.5, to: 3., speed: 1. }];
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
