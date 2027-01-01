//! Clips that were really encoded, and a window without a screen. With `REPLAY_LOOKS` its pictures are kept in that
//! folder. `REPLAY_AV` points to the DLLs.

#![allow(dead_code)]

use replay_av::*;
use replay_core::config::{self, Config, Lang, Quality};
use replay_core::i18n;
use replay_core::ipc::{Devices, Encoder, Screen, Status};
use replay_core::ring::{Codec, Format, Packet};
use replay_ui::app::Main;
use replay_ui::library::{Library, scan};
use replay_ui::link::Link;
use replay_ui::window::{Stage, Waker};
use std::path::{Path, PathBuf};

/// A little landscape, so that the pictures look like something.
fn paint(f: &mut Frame, n: i64, mood: usize) {
    let g = f.get_mut();
    let (w, h) = (g.width as usize, g.height as usize);
    let (sky, cb, cr) = [(150.0, 150u8, 110u8), (110.0, 118, 158), (70.0, 146, 124), (170.0, 108, 128)][mood % 4];
    let t = n as f32 / 30.0;
    // Where each of the three hills begins in every column.
    let hills: Vec<[f32; 3]> = (0..w)
        .map(|x| {
            let u = x as f32 / h as f32;
            [(0.55, 0.10), (0.68, 0.08), (0.82, 0.06)].into_iter().enumerate().fold([0.0; 3], |mut all, (k, (base, size))| {
                all[k] = base + size * ((u * (2.0 + k as f32) + t * 0.2 * (k + 1) as f32 + mood as f32).sin() + 0.4 * (u * 9.0 + k as f32).sin());
                all
            })
        })
        .collect();
    let (sx, sy) = (0.4 + 0.25 * t.sin() + mood as f32 * 0.2, 0.3);
    for y in 0..h {
        let v = y as f32 / h as f32;
        let row = unsafe { std::slice::from_raw_parts_mut(g.data[0].add(y * g.linesize[0] as usize), w) };
        for (x, p) in row.iter_mut().enumerate() {
            let hill = &hills[x];
            let l = if v > hill[2] {
                sky * 0.3
            } else if v > hill[1] {
                sky * 0.5
            } else if v > hill[0] {
                sky * 0.75
            } else {
                let (dx, dy) = (x as f32 / h as f32 - sx, v - sy);
                sky + 60.0 * v + 50.0 / (1.0 + 400.0 * (dx * dx + dy * dy))
            };
            *p = l as u8;
        }
    }
    for y in 0..h / 2 {
        for c in unsafe { std::slice::from_raw_parts_mut(g.data[1].add(y * g.linesize[1] as usize), w) }.chunks_exact_mut(2) {
            (c[0], c[1]) = (cb, cr);
        }
    }
}

pub fn clip(path: &Path, mood: usize, seconds: i64, markers: &[f64]) {
    clip_with_tracks(path, mood, seconds, markers, &["Mix", "System", "Microphone"]);
}

pub fn clip_with_tracks(path: &Path, mood: usize, seconds: i64, markers: &[f64], titles: &[&str]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let wish = Wish { width: 640, height: 360, fps: (30, 1), quality: Quality::Balanced, ..Default::default() };
    let mut video = VideoEncoder::open_named("h264_mf", Codec::H264, &wish, None).unwrap();
    let mut sound: Vec<SoundEncoder> = (0..titles.len()).map(|_| SoundEncoder::open(config::SoundCodec::Aac, 128, 0).unwrap()).collect();
    let mut packets: Vec<(u8, bool, i64, i64, Vec<u8>)> = Vec::new();
    for n in 0..seconds * 30 {
        let mut f = video.picture().unwrap();
        paint(&mut f, n, mood);
        video.send(&f, n, n % 30 == 0).unwrap();
        video.receive(|o| packets.push((0, o.key, o.pts, o.dts, o.data.to_vec()))).unwrap();
        for (k, e) in sound.iter_mut().enumerate() {
            let loud = 0.05 + 0.5 * ((n as f32 * 0.11 * (k + 1) as f32).sin() * (n as f32 * 0.037).cos()).abs();
            let tone: Vec<f32> = (0..1600).flat_map(|i| [((n * 1600 + i) as f32 * 0.05 * (k + 1) as f32).sin() * loud; 2]).collect();
            e.push(&tone, |o| packets.push((k as u8 + 1, true, o.pts, o.dts, o.data.to_vec()))).unwrap();
        }
    }
    for (n, encoder) in sound.iter_mut().enumerate() {
        encoder.finish(|o| packets.push((n as u8 + 1, true, o.pts, o.dts, o.data.to_vec()))).unwrap();
    }
    video.finish().unwrap();
    video.receive(|o| packets.push((0, o.key, o.pts, o.dts, o.data.to_vec()))).unwrap();
    let keyframe = packets.iter().find(|p| p.0 == 0 && p.1).unwrap().4.clone();
    let streams = std::iter::once(video.stream(Some(&keyframe))).chain(sound.iter().zip(titles).map(|(e, t)| e.stream(t))).collect();
    let format = Format { streams, began: 0, game: "Test".into() };
    let mut m =
        Muxer::create(path, &format, &FileOptions { container: config::Container::Mp4, survives: false, title: "Test".into(), streams: vec![] }, 0).unwrap();
    for t in markers {
        m.chapter((t * 1e6) as i64, "Ace");
    }
    for (stream, key, pts, dts, data) in &packets {
        m.write(&Packet { pointer: None, stream: *stream, key: *key, pts: *pts, dts: *dts, data }).unwrap();
    }
    m.finish().unwrap();
}

pub fn keep(stage: &Stage, name: &str) {
    if let Some(folder) = std::env::var_os("REPLAY_LOOKS") {
        let (w, h, mut pixels) = stage.read().unwrap();
        replay_engine::picture::save(&Path::new(&folder).join(format!("{name}.png")), w, h, &mut pixels).unwrap();
    }
}

pub fn status() -> Status {
    Status {
        replay: true,
        held_secs: 43.0,
        held_bytes: 268 << 20,
        game: "Counter-Strike 2".into(),
        source: "WGC".into(),
        encoder: "hevc_nvenc".into(),
        hardware: true,
        width: 2560,
        height: 1440,
        fps: 120,
        fresh: 119.8,
        total: 25_310,
        mbps: 52.0,
        cpu: 0.7,
        memory: 61 << 20,
        disk_free: 412 << 30,
        mic_on: true,
        mic_level: 0.3,
        sound_level: 0.6,
        ..Default::default()
    }
}

pub fn devices() -> Devices {
    let encoder = |name: &str, codec, ten_bit, max_width| Encoder { name: name.into(), codec, hardware: true, ten_bit, max_width };
    Devices {
        tested: true,
        screens: vec![
            Screen { origin: (0, 0), id: "a".into(), name: "XG27AQ".into(), width: 2560, height: 1440, hz: 165, main: true, hdr: false },
            Screen { origin: (2560, -280), id: "b".into(), name: "VG248".into(), width: 1920, height: 1080, hz: 144, main: false, hdr: true },
        ],
        microphones: vec![("m".into(), "HyperX QuadCast".into()), ("n".into(), "Arctis 7".into())],
        outputs: vec![("o".into(), "Arctis 7".into())],
        encoders: vec![encoder("hevc_nvenc", Codec::Hevc, true, 8192), encoder("h264_nvenc", Codec::H264, false, 4096)],
        card: "NVIDIA GeForce RTX 3090".into(),
    }
}

/// Lets the other threads do their work until something is true.
pub fn until(stage: &mut Stage, m: &mut Main, what: &str, mut done: impl FnMut(&Main) -> bool) {
    for _ in 0..600 {
        stage.frame(m);
        if done(m) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("{what} did not happen");
}

pub fn settle(stage: &mut Stage, m: &mut Main) {
    for _ in 0..8 {
        std::thread::sleep(std::time::Duration::from_millis(6));
        stage.frame(m);
    }
}

pub struct Place {
    pub root: PathBuf,
    pub folder: PathBuf,
}

impl Drop for Place {
    fn drop(&mut self) {
        // The player may still be closing its file.
        for _ in 0..50 {
            if std::fs::remove_dir_all(&self.root).is_ok() || !self.root.exists() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(40));
        }
    }
}

/// A folder with four clips of three games, for one test alone.
pub fn clips(name: &str) -> Place {
    static HOME: std::sync::Once = std::sync::Once::new();
    let root = std::env::temp_dir().join(format!("replay-pages-{}-{name}", std::process::id()));
    HOME.call_once(|| {
        let home = Path::new(env!("CARGO_TARGET_TMPDIR")).join("replay-home").join(env!("CARGO_CRATE_NAME"));
        std::fs::create_dir_all(&home).unwrap();
        unsafe { std::env::set_var("REPLAY_HOME", home) };
    });
    let folder = root.join("clips");
    let files = [
        folder.join("Counter-Strike 2").join("Counter-Strike 2 - Ace 2026-12-31 18-30-05.mp4"),
        folder.join("Counter-Strike 2").join("Counter-Strike 2 - 4 kills 2026-12-31 18-12-44.mp4"),
        folder.join("Dota 2").join("Dota 2 - Rampage 2026-12-30 22-01-10.mp4"),
        folder.join("The Witcher 3").join("The Witcher 3 2026-12-28 20-15-00.mp4"),
    ];
    for (n, f) in files.iter().enumerate() {
        clip(f, n, [12, 3, 3, 3][n], [&[3.0, 9.5][..], &[], &[2.0], &[]][n]);
        let t = std::time::SystemTime::now() - std::time::Duration::from_secs([0u64, 1100, 90_000, 260_000][n]);
        std::fs::File::options().write(true).open(f).unwrap().set_modified(t).unwrap();
    }
    Place { root, folder }
}

/// The window with these clips and a recorder that runs on a good PC.
pub fn window(p: &Place, lang: Lang) -> (Stage, Main, Link) {
    i18n::set(lang);
    let mut c = Config { lang, theme: config::Theme::Dark, first_run_done: true, ..Default::default() };
    c.output.folder = p.folder.clone();
    let link = Link::fixed(Some(status()), Some(devices()));
    let mut stage = Stage::new((1080.0, 720.0), 1.0).unwrap();
    let mut m = Main::new(Waker::NONE, link.clone(), Library::fixed(scan(&p.folder)), c, |_| {});
    // Programs that really run here are no business of the test.
    until(&mut stage, &mut m, "the look for other recorders", |m| m.s.looked);
    m.s.rivals.clear();
    until(&mut stage, &mut m, "the thumbnails", |m| m.s.thumbs.are_quiet());
    (stage, m, link)
}
