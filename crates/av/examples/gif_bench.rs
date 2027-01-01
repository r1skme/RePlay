//! One GIF export per process so peak memory can be measured externally.
//! cargo run --release -p replay-av --example gif_bench -- pattern.mp4 test.gif 800 30
use replay_av::{Part, Reader, gif, inset::Video};
use std::path::PathBuf;
use std::time::Instant;

fn main() {
    let mut args = std::env::args_os().skip(1);
    let path = PathBuf::from(args.next().expect("video path"));
    let target = PathBuf::from(args.next().expect("new GIF path"));
    assert!(!target.exists(), "a new file is required");
    let width = args.next().map(|s| s.to_string_lossy().parse().unwrap()).unwrap_or(800);
    let fps = args.next().map(|s| s.to_string_lossy().parse().unwrap()).unwrap_or(30);
    let input = Reader::open(&path).unwrap();
    let span = input.info().seconds.min(60.);
    let part = Part { hold: None, path, from: 0., to: span, speed: 1. };
    let started = Instant::now();
    let bytes = gif(&[part], &target, width, fps, &mut |_| true).unwrap();
    let elapsed = started.elapsed().as_secs_f64();
    let file = Video::open(target).unwrap();
    println!("GIF {}x{} {fps}fps {:.3}s -> {:.3}s {bytes} bytes, export {:.3}s", file.size.0, file.size.1, span, file.duration, elapsed);
    assert!((file.duration - span).abs() <= 1.0 / f64::from(fps) + 0.011);
}
