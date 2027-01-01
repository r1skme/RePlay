//! Deterministic motion for desktop_probe. Only draws in its own temporary,
//! non-activating test window. Doesn't record, control input or play sound.
//! Run separately so the recorder's CPU figures don't include the animator.
use replay_core::SECOND;
use replay_engine::{
    capture::{Signal, Timer},
    gpu,
};
use windows::{
    Win32::{Graphics::Gdi::*, UI::WindowsAndMessaging::*},
    core::{Result, w},
};

const WIDTH: usize = 320;
const HEIGHT: usize = 180;

fn frame(data: &mut [u32], n: usize) {
    let x0 = (n % 560).abs_diff(280) + 20;
    let y0 = ((n * 2) % 280).abs_diff(140) + 20;
    for (y, row) in data.chunks_exact_mut(WIDTH).enumerate() {
        for (x, p) in row.iter_mut().enumerate() {
            let radius = x.abs_diff(x0).pow(2) + y.abs_diff(y0).pow(2);
            *p = if radius < 17 * 17 {
                0x65ead5
            } else if (x + n) % 48 < 2 || (y + n / 2) % 36 < 2 {
                0x385176
            } else if y < 8 && (n >> (x / 20)) & 1 != 0 {
                0xe48b5c
            } else {
                0x172335
            };
        }
    }
}

fn main() -> Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.first().map(String::as_str) != Some("--show-pattern") {
        eprintln!("Pass --show-pattern [seconds] [fps] to show a temporary moving 640×360 test frame.");
        return Ok(());
    }
    let seconds = args.get(1).and_then(|v| v.parse::<i64>().ok()).unwrap_or(12).clamp(1, 60);
    let fps = args.get(2).and_then(|v| v.parse::<i64>().ok()).unwrap_or(144).clamp(5, 360);
    let _coordinates = gpu::physical_pixels();
    let timer = Timer::new()?;
    let stop = Signal::new(true)?;
    let mut bits = vec![0u32; WIDTH * HEIGHT];
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: WIDTH as i32,
            biHeight: -(HEIGHT as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    unsafe {
        let window = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_TRANSPARENT,
            w!("STATIC"),
            w!("RePlay • Motion test"),
            WS_POPUP,
            64,
            64,
            640,
            360,
            None,
            None,
            None,
            None,
        )?;
        let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
        if !IsWindowVisible(window).as_bool() {
            let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
        }
        assert!(IsWindowVisible(window).as_bool());
        let dc = GetDC(Some(window));
        let start = gpu::now();
        let mut frame_id = 0;
        let mut drawn = 0;
        let mut msg = MSG::default();
        while frame_id < seconds * fps {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
            if !IsWindow(Some(window)).as_bool() {
                break;
            }
            frame(&mut bits, frame_id as usize);
            StretchDIBits(dc, 0, 0, 640, 360, 0, 0, WIDTH as i32, HEIGHT as i32, Some(bits.as_ptr().cast()), &info, DIB_RGB_COLORS, SRCCOPY);
            drawn += 1;
            frame_id = ((gpu::now() - start) * fps / SECOND + 1).max(frame_id + 1);
            timer.until(start + frame_id * SECOND / fps, &stop);
        }
        ReleaseDC(Some(window), dc);
        let _ = DestroyWindow(window);
        println!("Drawn {drawn} of {} pattern frames", seconds * fps);
    }
    Ok(())
}
