//! Reproducible editor benchmark. Use a local, synthetic H.264/60 clip with two AAC tracks.
use replay_av::{Part, Reader, Render, Shape, cut, render};
use replay_core::config::{CodecWish, Container, Quality};
use std::{path::PathBuf, time::Instant};

fn main() {
    let path = PathBuf::from(std::env::args_os().nth(1).expect("input file"));
    let cases = std::env::var("REPLAY_BENCH_CASES").ok();
    let accelerated = !std::env::args_os().any(|arg| arg == "--memory");
    println!("D3D11: {accelerated}");
    let info = Reader::open(&path).unwrap().info().clone();
    let seconds = info.seconds.min(60.);
    let vendor = std::env::var("REPLAY_BENCH_VENDOR").ok().and_then(|s| u32::from_str_radix(&s, 16).ok()).unwrap_or(0x10de);
    for (name, size, shape, gains) in [
        ("trim", (info.width, info.height), Shape::Bars, vec![]),
        ("gain", (info.width, info.height), Shape::Bars, vec![0.7, 0.25]),
        ("720p", (1280, 720), Shape::Bars, vec![]),
        ("vertical", (608, 1080), Shape::Fill(0.5), vec![]),
        ("blur", (608, 1080), Shape::Blur, vec![]),
        ("encode", (info.width, info.height), Shape::Bars, vec![]),
    ] {
        if cases.as_ref().is_some_and(|only| !only.split(',').any(|c| c == name)) {
            continue;
        }
        let to = std::env::temp_dir().join(format!("replay-bench-{}-{name}.mp4", std::process::id()));
        assert!(!to.exists());
        let parts = vec![Part { hold: None, path: path.clone(), from: 0., to: seconds, speed: 1. }];
        let start = Instant::now();
        let mut go = |_: f64| true;
        if name == "trim" {
            cut(&parts, &to, Container::Mp4, &mut go).unwrap();
        } else {
            let job = Render {
                effects: Default::default(),
                parts,
                to: to.clone(),
                container: Container::Mp4,
                size,
                fps: (60, 1),
                shape,
                codec: CodecWish::H264,
                quality: Quality::High,
                most_bytes: 0,
                gains,
                kbps: 192,
                fade: 0.,
                vendor,
            };
            if accelerated {
                replay_engine::gpu::editing::render(&job, &mut go).unwrap();
            } else {
                render(&job, &mut go).unwrap();
            }
        }
        let elapsed = start.elapsed().as_secs_f64();
        let result = Reader::open(&to).unwrap().info().clone();
        println!(
            "{name}: {elapsed:.3}s ({:.2}x), {}x{}, {:.3}s, {} audio, {} bytes",
            seconds / elapsed,
            result.width,
            result.height,
            result.seconds,
            result.sound.len(),
            to.metadata().unwrap().len()
        );
        assert!((result.seconds - seconds).abs() < 0.12);
        assert_eq!((result.width, result.height), size);
        if !std::env::args_os().any(|arg| arg == "--keep") {
            std::fs::remove_file(to).unwrap();
        } else {
            println!("{}", to.display());
        }
    }
}
