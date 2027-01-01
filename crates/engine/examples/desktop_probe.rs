//! Explicit opt-in, no-file desktop timing probe. Never opens audio endpoints,
//! sends input, prints pixels/positions or writes video. Only aggregate timings.
//! Usage: cargo run --release -p replay-engine --example desktop_probe -- --allow-desktop [fps] [seconds] [modes] [shorter side px] [--display=N]
//! Displays are numbered from 1, primary first. Keep --allow-desktop first.
//! Modes: idle,auto,sparse,wgc,dxgi,clean,guide,guide-auto,poll. The last mode simulates legacy monitor enumeration. Set REPLAY_AV to the local DLL folder.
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

// QueryProcessCycleTime has finer granularity than GetProcessTimes. Do not
// translate the cycle count into seconds, nor compare across machines.
fn cycles() -> u64 {
    use windows::Win32::System::{Threading::GetCurrentProcess, WindowsProgramming::QueryProcessCycleTime};
    let mut value = 0;
    unsafe {
        let _ = QueryProcessCycleTime(GetCurrentProcess(), &mut value);
    }
    value
}

fn run(mode: &str, fps: u32, seconds: i64, height: Option<u32>, display: usize) -> Result<(), String> {
    let (tx, rx) = mpsc::channel::<Msg>();
    let mut config = Config::default();
    config.audio.tracks.clear();
    config.video.method = match mode {
        "dxgi" => Method::Duplication,
        "wgc" | "clean" | "guide" => Method::Wgc,
        "auto" | "sparse" | "idle" | "poll" | "guide-auto" => Method::Auto,
        _ => return Err(format!("Unknown mode: {mode}")),
    };
    config.video.cursor = mode != "clean";
    config.video.guide = matches!(mode, "guide" | "guide-auto");
    config.video.fps = fps;
    if let Some(h) = height {
        config.video.size = replay_core::config::Size::Height(h);
    }
    config.video.constant = mode != "sparse";
    let main = gpu::main_monitor();
    let mut monitors = gpu::monitors();
    monitors.sort_by_key(|m| *m != main);
    let Some(&monitor) = display.checked_sub(1).and_then(|n| monitors.get(n)) else {
        return Err("Display unavailable".to_owned());
    };
    let faster = std::env::var("REPLAY_BENCH_FASTER").ok().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0).min(5);
    let before = gpu::now();
    let mut active = if mode == "idle" { None } else { Some(Session::start(&config, Wanted::Screen(monitor), "", faster, tx.clone(), Default::default())?) };
    drop(tx);
    let opened = gpu::now();
    let sink = std::thread::spawn(move || {
        let mut count = 0;
        let mut tail = 0;
        let mut first_ms = 0.;
        let mut reverse = 0;
        let mut prev = None;
        let mut gaps = 0;
        let mut intervals = Vec::new();
        for msg in rx {
            if let Msg::Packet(p) = msg {
                let tick = gpu::now();
                tail = p.pts;
                if count == 0 {
                    first_ms = (tick - opened) as f64 / 10_000.;
                }
                if let Some((pts, t)) = prev {
                    if p.pts <= pts {
                        reverse += 1;
                    }
                    if p.pts != pts + 1 {
                        gaps += 1;
                    }
                    intervals.push(tick - t);
                }
                count += 1;
                prev = Some((p.pts, tick));
            }
        }
        (count, gaps, quantile(&mut intervals, 0.99), tail, first_ms, reverse)
    });
    std::thread::sleep(Duration::from_millis(600));
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    let timer = Timer::new().map_err(|e| e.message())?;
    let stop = Signal::new(false).map_err(|e| e.message())?;
    let ticks0 = cycles();
    let (cpu0, _) = replay_engine::usage();
    let start = gpu::now();
    let polling = (mode == "poll").then(|| {
        std::thread::spawn(move || {
            let mut duration = Vec::new();
            while gpu::now() < start + seconds * SECOND - SECOND / 4 {
                let t = gpu::now();
                std::hint::black_box(gpu::screens());
                let elapsed = gpu::now() - t;
                duration.push(elapsed);
                std::thread::sleep(Duration::from_micros(((SECOND / 2 - elapsed).max(0) / 10) as u64));
            }
            quantile(&mut duration, 0.95)
        })
    });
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
    let ticks = cycles().saturating_sub(ticks0) as f64 * SECOND as f64 / elapsed as f64 / 1e6;
    let query = polling.and_then(|j| j.join().ok()).unwrap_or(0.);
    let cpu = (cpu1 - cpu0) as f64 * 100. / elapsed as f64 / threads as f64;
    let mut backend = String::from("-");
    let (mut total, mut repeats, mut lost, mut rendered) = (0, 0, 0, 0);
    let mut ended = None;
    let stop_time = gpu::now();
    if let Some(s) = &mut active {
        s.stop();
        let a = &s.about;
        backend = format!("{} {} {}x{}@{}", s.stats.source().0, a.encoder, a.width, a.height, a.fps);
        total = s.stats.total.load(Ordering::Relaxed);
        repeats = s.stats.repeated.load(Ordering::Relaxed);
        rendered = s.stats.fresh.load(Ordering::Relaxed);
        lost = s.stats.lost.load(Ordering::Relaxed);
        ended = s.ended();
    }
    let (frames, gaps, p99, tail, first_ms, reverse) = sink.join().map_err(|_| "packet thread stopped")?;
    let tail_s = (tail + 1) as f64 / fps as f64;
    let shutdown = (gpu::now() - stop_time) as f64 / 10_000.;
    println!(
        "{mode},{backend},{:.1},{:.1},{total},{frames},{repeats},{lost},{gaps},{cpu:.3},{:.1},{:.4},{:.4},{:.4},{:.4},{p99:.2},{ticks:.1},{rendered},{query:.3},{first_ms:.2},{tail_s:.3}",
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
    if mode != "idle" && (frames == 0 || (config.video.constant && gaps > 0) || reverse > 0 || lost != 0) {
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
        "mode,backend,start_ms,stop_ms,total,packets,repeats,lost,timestamp_gaps,cpu_percent,private_mib,cursor_query_p99_ms,cursor_query_max_ms,wake_p99_ms,wake_max_ms,packet_interval_p99_ms,million_cycles_sec,converted,screens_p95_ms,first_packet_ms,encoded_seconds"
    );
    let height = args.get(4).and_then(|v| v.parse::<u32>().ok()).map(|h| h.clamp(144, 8640));
    let display = args.iter().find_map(|v| v.strip_prefix("--display=")).map_or(1, |v| v.parse().unwrap_or(0));
    let mut errors = 0;
    for mode in modes.split(',') {
        if let Err(e) = run(mode, fps, seconds, height, display) {
            eprintln!("{e}");
            errors += 1;
        }
    }
    if errors != 0 {
        std::process::exit(1);
    }
}
