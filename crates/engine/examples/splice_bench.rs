//! Synthetic capture and export. Only writes below the specified scratch directory.
//! cargo run --release -p replay-engine --example splice_bench -- PATH [--repeat] [--verify]
use replay_av::{AMD, FileOptions, INTEL, Muxer, NVIDIA, Out, Part, Reader, Render, Shape, VideoEncoder, Wish};
use replay_core::{
    config::{CodecWish, Container, Quality},
    ring::{Codec, Format, Packet},
};
use replay_engine::gpu::{self, Converter, Gpu, Look};
use std::{path::Path, time::Instant};
use windows::{Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM, core::Interface};

fn generate(gpu: &Gpu, path: &Path, codec: Codec, name: &str) {
    assert!(!path.exists());
    let w = Wish { vendor: gpu.vendor, ..Default::default() };
    let mut encoder = VideoEncoder::open_named(name, codec, &w, Some(gpu.device.as_raw())).unwrap();
    let format = Format { streams: vec![encoder.stream(None)], ..Default::default() };
    let options = FileOptions { container: Container::Mp4, survives: false, title: "Synthetic".into(), streams: vec![] };
    let mut mux = Muxer::create(path, &format, &options, 0).unwrap();
    let write = |o: Out<'_>| mux.write(&Packet { pointer: None, stream: 0, key: o.key, pts: o.pts, dts: o.dts, data: o.data }).unwrap();
    let mut write = write;
    let mut convert = Converter::new(gpu, (w.width, w.height), false, false, false, false).unwrap();
    let side = 512;
    let pixels: Vec<u8> = (0..side * side)
        .flat_map(|n: u32| {
            let (x, y) = (n % side, n / side);
            let block = ((x / 13) ^ (y / 11 * 43)).wrapping_mul(2_654_435_761);
            let pixel = if y % 47 < 3 {
                0x00ff_ffff
            } else if x % 79 < 20 {
                (x << 15) + (y << 7) + x / 2
            } else {
                block
            };
            (pixel | 0xff00_0000).to_le_bytes()
        })
        .collect();
    let texture = gpu.filled(side, side, DXGI_FORMAT_B8G8R8A8_UNORM, side * 4, &pixels).unwrap();
    let mut pool = encoder.pictures();
    for n in 0..720i64 {
        let mut frame = pool.next().unwrap();
        let x = ((n as f32 * 0.037).sin() * 97.0 + 98.0).round() as i32;
        let look = Look { whole: (side, side), part: (x, (n % 234) as i32, 310, 240), turn: 0, linear: false, white: 1., peak: 1. };
        convert.convert(&texture, &look, None, &mut frame).unwrap();
        encoder.send(&frame, n, n % 60 == 0).unwrap();
        encoder.receive(&mut write).unwrap();
    }
    encoder.finish().unwrap();
    encoder.receive(&mut write).unwrap();
    mux.finish().unwrap();
}

fn compare(input: &Path, output: &Path, from: usize, end: usize) -> usize {
    let mut a = Reader::open(input).unwrap();
    let mut b = Reader::open(output).unwrap();
    a.select(&[a.video.unwrap()]);
    b.select(&[b.video.unwrap()]);
    let mut same = 0;
    for i in 0..end {
        let original = a.read().unwrap().unwrap();
        if i < from {
            continue;
        }
        let exported = b.read().unwrap().expect("short export");
        if i == from {
            assert!(exported.key);
            assert_eq!(exported.time, 0.);
        }
        if exported.bytes() == original.bytes() {
            same += 1;
            assert!((exported.time - (i - from) as f64 / 60.).abs() < 0.0001);
        }
    }
    assert!(b.read().unwrap().is_none());
    same
}

fn main() {
    let dir = std::env::args_os().nth(1).map(std::path::PathBuf::from).expect("scratch directory");
    std::fs::create_dir_all(&dir).unwrap();
    let again = std::env::args_os().any(|a| a == "--repeat");
    let verify = std::env::args_os().any(|a| a == "--verify");
    let separate = std::env::args_os().any(|a| a == "--separate");
    let exercise = std::env::args_os().any(|a| a == "--exercise");
    let gpu = Gpu::open(gpu::main_monitor()).unwrap();
    let backend = match gpu.vendor {
        NVIDIA => "nvenc",
        AMD => "amf",
        INTEL => "qsv",
        _ => panic!("No supported encoder"),
    };
    for (codec, stem) in [(Codec::H264, "h264"), (Codec::Hevc, "hevc")] {
        let path = dir.join(format!("{stem}.mp4"));
        if !again {
            generate(&gpu, &path, codec, &format!("{stem}_{backend}"));
        }
        let (from, end) = (21usize, 703usize);
        let output = dir.join(format!("{stem}-{}.mp4", std::process::id()));
        assert!(!output.exists());
        let mut r = Render {
            parts: vec![Part { hold: None, path: path.clone(), from: from as f64 / 60., to: end as f64 / 60., speed: 1. }],
            to: output.clone(),
            container: Container::Mp4,
            size: (1920, 1080),
            fps: (60, 1),
            shape: Shape::Bars,
            codec: CodecWish::Auto,
            quality: Quality::High,
            most_bytes: 0,
            gains: vec![],
            kbps: 192,
            fade: 0.,
            vendor: gpu.vendor,
            effects: Default::default(),
        };
        if separate {
            r.effects.audio = replay_av::effects::AudioMode::Separate;
        }
        let t = Instant::now();
        gpu::editing::render(&r, &mut |_| true).unwrap();
        let seconds = t.elapsed().as_secs_f64();
        let result = Reader::open(&output).unwrap().info().clone();
        let same = compare(&path, &output, from, end);
        println!(
            "{stem} -> {}: {seconds:.4}s, {} frames, {same} bit-exact, {:.4}s video, {} audio, {}",
            result.codec,
            end - from,
            result.seconds,
            result.sound.len(),
            output.display()
        );
        if verify {
            assert!(same >= end - 60);
            assert_eq!(result.codec, Reader::open(&path).unwrap().info().codec);
        }
        if exercise {
            let mut job = r;
            let edits: [(usize, usize); 3] = [(462, 674), (0, 169), (221, 389)];
            job.parts = edits.iter().map(|&(a, b)| Part { hold: None, path: path.clone(), from: a as f64 / 60., to: b as f64 / 60., speed: 1. }).collect();
            job.to = dir.join(format!("{stem}-edit-{}.mp4", std::process::id()));
            assert!(!job.to.exists());
            for target in [0.0, 0.06, 0.4, 1.] {
                let mut cancelled = false;
                let error = gpu::editing::render(&job, &mut |p| {
                    assert!(!cancelled, "cancelled job restarted");
                    cancelled = p >= target;
                    !cancelled
                });
                assert!(cancelled && error.is_err() && !job.to.exists(), "cancellation at {target}");
            }
            let mut last = 0.;
            let started = Instant::now();
            gpu::editing::render(&job, &mut |p| {
                if verify {
                    assert!(p + 0.0001 >= last, "non-monotone progress {p} after {last}");
                }
                last = p;
                true
            })
            .unwrap();
            assert_eq!(last, 1.);
            let mut b = Reader::open(&job.to).unwrap();
            b.select(&[b.video.unwrap()]);
            let (mut frame, mut copied) = (0, 0);
            for (begin, end) in edits {
                let mut original = Reader::open(&path).unwrap();
                original.select(&[original.video.unwrap()]);
                for i in 0..end {
                    let a = original.read().unwrap().unwrap();
                    if i < begin {
                        continue;
                    }
                    let p = b.read().unwrap().expect("short montage");
                    if verify {
                        if i == begin {
                            assert!(p.key);
                        }
                        assert!((p.time - frame as f64 / 60.).abs() < 0.0001);
                        if i >= begin.div_ceil(60) * 60 {
                            assert!(a.bytes() == p.bytes(), "expected unmodified frame {i}, output {frame}");
                            copied += 1;
                        }
                    }
                    frame += 1;
                }
            }
            assert!(b.read().unwrap().is_none());
            println!("Multi {stem}: {frame} frames, {copied} preserved, {:.3}s including checks, {}", started.elapsed().as_secs_f64(), job.to.display());
        }
    }
}
