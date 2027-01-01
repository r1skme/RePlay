//! Explicit opt-in, no-file desktop timing probe. Never opens audio endpoints,
//! sends input, prints pixels/positions or writes video. Only aggregate timings.
//! Usage: cargo run --release -p replay-engine --example desktop_probe -- --allow-desktop [fps] [seconds] [modes]
//! Modes: idle,auto,wgc,dxgi,clean,guide. Set REPLAY_AV to the local DLL folder.
use replay_core::{
    SECOND,
    config::{Config, Method},
};
use replay_engine::{
    capture::{Signal, Timer, Wanted},
    gpu,
    session::Session,
    store::Msg,
};
use std::{
    sync::{atomic::Ordering, mpsc},
    time::Duration,
};
use windows::Win32::UI::WindowsAndMessaging::{CURSORINFO, GetCursorInfo};

fn quantile(list: &mut [i64], p: f64) -> f64 {
    list.sort_unstable();
    list.get(((list.len() as f64) * p) as usize).or_else(|| list.last()).copied().unwrap_or(0) as f64 / 10_000.
}

fn run(mode: &str, fps: u32, seconds: i64) -> Result<(), String> {
    let (tx, rx) = mpsc::channel::<Msg>();
    let mut config = Config::default();
    config.audio.tracks.clear();
    config.video.method = match mode {
        "dxgi" => Method::Duplication,
        "wgc" | "clean" | "guide" => Method::Wgc,
        "auto" | "idle" => Method::Auto,
        _ => return Err(format!("Unknown mode: {mode}")),
    };
    config.video.cursor = mode != "clean";
    config.video.guide = mode == "guide";
    config.video.fps = fps;
    config.video.constant = true;
    let before = gpu::now();
    let mut active =
        if mode == "idle" { None } else { Some(Session::start(&config, Wanted::Screen(gpu::main_monitor()), "", 0, tx.clone(), Default::default())?) };
    drop(tx);
    let opened = gpu::now();
    let sink = std::thread::spawn(move || {
        let mut count = 0;
        let mut prev = None;
        let mut gaps = 0;
        let mut intervals = Vec::new();
        for msg in rx {
            if let Msg::Packet(p) = msg {
                let tick = gpu::now();
                if let Some((pts, t)) = prev {
                    if p.pts != pts + 1 {
                        gaps += 1;
                    }
                    intervals.push(tick - t);
                }
                count += 1;
                prev = Some((p.pts, tick));
            }
        }
        (count, gaps, quantile(&mut intervals, 0.99))
    });
    std::thread::sleep(Duration::from_millis(600));
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    let timer = Timer::new().map_err(|e| e.message())?;
    let stop = Signal::new(false).map_err(|e| e.message())?;
    let (cpu0, _) = replay_engine::usage();
    let start = gpu::now();
    let mut pointer = Vec::new();
    let mut wake = Vec::new();
    let mut info = CURSORINFO { cbSize: size_of::<CURSORINFO>() as u32, ..Default::default() };
    let mut target = start;
    while target < start + seconds * SECOND {
        target += SECOND / 250;
        timer.until(target, &stop);
        let t = gpu::now();
        let _ = unsafe { GetCursorInfo(&mut info) };
        pointer.push(gpu::now() - t);
        wake.push(t - target);
        if t > target + SECOND / 250 {
            target = t;
        }
    }
    let elapsed = gpu::now() - start;
    let (cpu1, mem) = replay_engine::usage();
    let cpu = (cpu1 - cpu0) as f64 * 100. / elapsed as f64 / threads as f64;
    let mut backend = String::from("-");
    let (mut total, mut repeats, mut lost) = (0, 0, 0);
    let mut ended = None;
    let stop_time = gpu::now();
    if let Some(s) = &mut active {
        s.stop();
        let a = &s.about;
        backend = format!("{} {} {}x{}@{}", a.source, a.encoder, a.width, a.height, a.fps);
        total = s.stats.total.load(Ordering::Relaxed);
        repeats = s.stats.repeated.load(Ordering::Relaxed);
        lost = s.stats.lost.load(Ordering::Relaxed);
        ended = s.ended();
    }
    let (frames, gaps, p99) = sink.join().map_err(|_| "packet thread stopped")?;
    let shutdown = (gpu::now() - stop_time) as f64 / 10_000.;
    println!(
        "{mode},{backend},{:.1},{:.1},{total},{frames},{repeats},{lost},{gaps},{cpu:.3},{:.1},{:.4},{:.4},{:.4},{:.4},{p99:.2}",
        (opened - before) as f64 / 10_000.,
        shutdown,
        mem as f64 / 1048576.,
        quantile(&mut pointer, 0.99),
        quantile(&mut pointer, 1.),
        quantile(&mut wake, 0.99),
        quantile(&mut wake, 1.)
    );
    if let Some(e) = ended {
        return Err(format!("Session interrupted: {e:?}"));
    }
    if mode != "idle" && (frames == 0 || gaps > 0 || lost != 0) {
        return Err(format!("{mode} has an incomplete frame stream"));
    }
    Ok(())
}
fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.first().map(String::as_str) != Some("--allow-desktop") {
        eprintln!("Pass --allow-desktop to run this local-only probe. Audio is always off.");
        return;
    }
    replay_engine::keep_com();
    let _scope = gpu::physical_pixels();
    let fps = args.get(1).and_then(|v| v.parse::<u32>().ok()).unwrap_or(60).clamp(5, 500);
    let seconds = args.get(2).and_then(|v| v.parse::<i64>().ok()).unwrap_or(4).clamp(1, 12);
    let modes = args.get(3).map(String::as_str).unwrap_or("idle,auto,clean,dxgi,guide");
    println!(
        "mode,backend,start_ms,stop_ms,total,packets,repeats,lost,timestamp_gaps,cpu_percent,private_mib,cursor_query_p99_ms,cursor_query_max_ms,wake_p99_ms,wake_max_ms,packet_interval_p99_ms"
    );
    let mut errors = 0;
    for mode in modes.split(',') {
        if let Err(e) = run(mode, fps, seconds) {
            eprintln!("{e}");
            errors += 1;
        }
    }
    if errors != 0 {
        std::process::exit(1);
    }
}
