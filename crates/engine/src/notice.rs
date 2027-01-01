//! Small messages in a corner of the screen and the sounds that go with them. They never take the keyboard from a game,
//! never get into a video, and everything they need is loaded for a few seconds only.

use crate::gpu::{self, now, scale_of};
use replay_core::SECOND;
use replay_core::config::Corner;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::Audio::{PlaySoundW, SND_MEMORY, SND_NODEFAULT, SND_SYNC};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, Result, w};
use windows_numerics::Vector2;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mark {
    Saved,
    Recording,
    Stopped,
    Shot,
    Info,
    Trouble,
}

#[derive(Clone, Debug)]
pub struct Notice {
    pub mark: Mark,
    pub title: String,
    pub text: String,
    pub corner: Corner,
    /// What opens when somebody clicks on it.
    pub path: Option<PathBuf>,
}

static LINE: Mutex<Option<Sender<Notice>>> = Mutex::new(None);

/// Returns at once. `open` is called for a click.
pub fn show(n: Notice, open: fn(PathBuf)) {
    let mut line = LINE.lock().unwrap_or_else(|e| e.into_inner());
    let Err(n) = (match &*line {
        Some(s) => s.send(n).map_err(|e| e.0),
        None => Err(n),
    }) else {
        return;
    };
    let (send, receive) = channel();
    let _ = send.send(n);
    *line = Some(send);
    let _ = std::thread::Builder::new().name("notices".into()).spawn(move || {
        if let Err(e) = run(receive, open) {
            replay_core::log!("Notices: {} ({:#010x})", e.message(), e.code().0);
        }
    });
}

const WIDTH: f32 = 340.0;
const HEIGHT: f32 = 64.0;
const MARGIN: f32 = 20.0;
const LENGTH: i64 = 4 * SECOND;
const FADE: i64 = SECOND / 6;

struct Toast {
    window: HWND,
    notice: Notice,
    born: i64,
    picture: Picture,
}

/// A picture with transparency that a window can show.
struct Picture {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    size: (i32, i32),
}

impl Drop for Picture {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

thread_local! {
    static CLICKED: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
}

unsafe extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match message {
        WM_LBUTTONUP => {
            CLICKED.set(window.0 as isize);
            LRESULT(0)
        }
        // A click must not take the game out of the foreground.
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => unsafe { DefWindowProcW(window, message, w, l) },
    }
}

fn run(receive: Receiver<Notice>, open: fn(PathBuf)) -> Result<()> {
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: instance.into(),
            lpszClassName: w!("RePlayNotice"),
            hCursor: LoadCursorW(None, IDC_HAND)?,
            ..Default::default()
        };
        RegisterClassW(&class);
        let canvas = Canvas::new()?;
        let mut toasts: Vec<Toast> = Vec::new();
        let mut empty_since = now();
        loop {
            let moving = toasts.iter().any(|t| {
                let age = now() - t.born;
                !(FADE..=LENGTH - FADE).contains(&age)
            });
            let wait = if moving { 15 } else { 100 };
            match receive.recv_timeout(Duration::from_millis(wait)) {
                Ok(n) => {
                    // The same kind of news replaces the old one.
                    toasts.retain(|t| t.notice.mark != n.mark || close(t));
                    while toasts.len() >= 3 {
                        close(&toasts.remove(0));
                    }
                    toasts.push(Toast::new(&canvas, n)?);
                    empty_since = i64::MAX;
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            let mut m = MSG::default();
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
            let clicked = CLICKED.replace(0);
            let t = now();
            let count = toasts.len();
            toasts.retain(|toast| {
                let hit = toast.window.0 as isize == clicked;
                if hit && let Some(p) = &toast.notice.path {
                    open(p.clone());
                }
                !hit && t - toast.born < LENGTH || close(toast)
            });
            for (n, toast) in toasts.iter().rev().enumerate() {
                toast.place(n as f32, t);
            }
            if toasts.is_empty() {
                if count > 0 || empty_since == i64::MAX {
                    empty_since = t;
                }
                if t - empty_since > SECOND / 2 {
                    // Everything goes away until the next one.
                    let mut line = LINE.lock().unwrap_or_else(|e| e.into_inner());
                    match receive.try_recv() {
                        Ok(n) => {
                            toasts.push(Toast::new(&canvas, n)?);
                            empty_since = i64::MAX;
                        }
                        Err(_) => {
                            *line = None;
                            break;
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

fn close(t: &Toast) -> bool {
    let _ = unsafe { DestroyWindow(t.window) };
    false
}

impl Toast {
    unsafe fn new(canvas: &Canvas, notice: Notice) -> Result<Self> {
        unsafe {
            let monitor = MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY);
            let picture = canvas.draw(&notice, scale_of(monitor))?;
            let style = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            let window = CreateWindowExW(
                style,
                w!("RePlayNotice"),
                w!("RePlay"),
                WS_POPUP,
                0,
                0,
                picture.size.0,
                picture.size.1,
                None,
                None,
                Some(GetModuleHandleW(None)?.into()),
                None,
            )?;
            // Windows 10 2004 and newer leave it out of every recording.
            let _ = SetWindowDisplayAffinity(window, WDA_EXCLUDEFROMCAPTURE);
            let t = Toast { window, notice, born: now(), picture };
            t.place(0.0, t.born);
            let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
            Ok(t)
        }
    }

    unsafe fn place(&self, n: f32, t: i64) {
        unsafe {
            let monitor = MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY);
            let Some((r, _, _)) = gpu::info(monitor) else { return };
            let s = scale_of(monitor);
            let age = t - self.born;
            let part = (age as f32 / FADE as f32).min((LENGTH - age) as f32 / FADE as f32).clamp(0.0, 1.0);
            let ease = 1.0 - (1.0 - part) * (1.0 - part);
            let (w, h) = self.picture.size;
            let (edge, step) = ((MARGIN * s) as i32, ((HEIGHT + 8.0) * s * n) as i32);
            let slide = ((1.0 - ease) * 14.0 * s) as i32;
            let c = self.notice.corner;
            let x = if matches!(c, Corner::TopLeft | Corner::BottomLeft) { r.left + edge - slide } else { r.right - edge - w + slide };
            let y = if matches!(c, Corner::TopLeft | Corner::TopRight) { r.top + edge + step } else { r.bottom - edge - h - step };
            let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: (ease * 255.0) as u8, AlphaFormat: AC_SRC_ALPHA as u8 };
            let _ = UpdateLayeredWindow(
                self.window,
                None,
                Some(&POINT { x, y }),
                Some(&SIZE { cx: w, cy: h }),
                Some(self.picture.dc),
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    }
}

struct Canvas {
    target: ID2D1DCRenderTarget,
    factory: ID2D1Factory,
    title: IDWriteTextFormat,
    text: IDWriteTextFormat,
}

fn colour(hex: u32) -> D2D1_COLOR_F {
    let part = |n: u32| (hex >> n & 255) as f32 / 255.0;
    D2D1_COLOR_F { r: part(16), g: part(8), b: part(0), a: 1.0 }
}

impl Canvas {
    unsafe fn new() -> Result<Self> {
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let about = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                ..Default::default()
            };
            let target = factory.CreateDCRenderTarget(&about)?;
            let write: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let format = |weight, size: f32| -> Result<IDWriteTextFormat> {
                let f = write.CreateTextFormat(w!("Segoe UI"), None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!(""))?;
                f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                let dots = write.CreateEllipsisTrimmingSign(&f)?;
                f.SetTrimming(&DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 }, &dots)?;
                Ok(f)
            };
            Ok(Canvas { target, title: format(DWRITE_FONT_WEIGHT_SEMI_BOLD, 14.0)?, text: format(DWRITE_FONT_WEIGHT_NORMAL, 12.5)?, factory })
        }
    }

    unsafe fn draw(&self, n: &Notice, scale: f32) -> Result<Picture> {
        unsafe {
            let size = ((WIDTH * scale) as i32, (HEIGHT * scale) as i32);
            let dc = CreateCompatibleDC(None);
            let about = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: size.0,
                    biHeight: -size.1,
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(Some(dc), &about, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let old = SelectObject(dc, bitmap.into());
            let picture = Picture { dc, bitmap, old, size };
            let t = &self.target;
            t.BindDC(dc, &RECT { left: 0, top: 0, right: size.0, bottom: size.1 })?;
            t.SetDpi(96.0 * scale, 96.0 * scale);
            t.BeginDraw();
            t.Clear(Some(&D2D1_COLOR_F::default()));
            t.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let brush = |hex| t.CreateSolidColorBrush(&colour(hex), None);
            let card = D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: 0.5, top: 0.5, right: WIDTH - 0.5, bottom: HEIGHT - 0.5 }, radiusX: 9.0, radiusY: 9.0 };
            t.FillRoundedRectangle(&card, &brush(0x17181A)?);
            t.DrawRoundedRectangle(&card, &brush(0x313336)?, 1.0, None);
            self.mark(n.mark, Vector2 { X: 32.0, Y: HEIGHT / 2.0 })?;
            let line = |text: &str, f: &IDWriteTextFormat, top: f32, bottom: f32, hex| -> Result<()> {
                let wide = HSTRING::from(text);
                t.DrawText(
                    &wide,
                    f,
                    &D2D_RECT_F { left: 60.0, top, right: WIDTH - 16.0, bottom },
                    &brush(hex)?,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                    DWRITE_MEASURING_MODE_NATURAL,
                );
                Ok(())
            };
            if n.text.is_empty() {
                line(&n.title, &self.title, 0.0, HEIGHT, 0xECEBE8)?;
            } else {
                line(&n.title, &self.title, 12.0, 32.0, 0xECEBE8)?;
                line(&n.text, &self.text, 32.0, 51.0, 0x9C9B96)?;
            }
            t.EndDraw(None, None)?;
            Ok(picture)
        }
    }

    unsafe fn mark(&self, m: Mark, c: Vector2) -> Result<()> {
        unsafe {
            let t = &self.target;
            let hex = match m {
                Mark::Saved | Mark::Shot | Mark::Info => 0xF5A524,
                Mark::Recording | Mark::Trouble => 0xE5484D,
                Mark::Stopped => 0x8F8E8A,
            };
            let b = t.CreateSolidColorBrush(&colour(hex), None)?;
            let round = |r| D2D1_ELLIPSE { point: c, radiusX: r, radiusY: r };
            let shape = |points: &[(f32, f32)]| -> Result<()> {
                let g = self.factory.CreatePathGeometry()?;
                let s = g.Open()?;
                let at = |p: &(f32, f32)| Vector2 { X: c.X + p.0, Y: c.Y + p.1 };
                s.BeginFigure(at(&points[0]), D2D1_FIGURE_BEGIN_FILLED);
                for p in &points[1..] {
                    s.AddLine(at(p));
                }
                s.EndFigure(D2D1_FIGURE_END_CLOSED);
                s.Close()?;
                t.FillGeometry(&g, &b, None);
                Ok(())
            };
            match m {
                Mark::Saved => {
                    t.DrawEllipse(&round(13.0), &b, 2.2, None);
                    shape(&[(-3.8, -5.6), (5.8, 0.0), (-3.8, 5.6)])?;
                }
                Mark::Recording => {
                    t.DrawEllipse(&round(13.0), &b, 2.2, None);
                    t.FillEllipse(&round(6.5), &b);
                }
                Mark::Stopped => {
                    t.DrawEllipse(&round(13.0), &b, 2.2, None);
                    shape(&[(-4.5, -4.5), (4.5, -4.5), (4.5, 4.5), (-4.5, 4.5)])?;
                }
                Mark::Shot => {
                    // The four corners of a viewfinder.
                    for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                        let corner = Vector2 { X: c.X + x * 11.0, Y: c.Y + y * 9.0 };
                        t.DrawLine(corner, Vector2 { X: corner.X - x * 6.0, Y: corner.Y }, &b, 2.2, None);
                        t.DrawLine(corner, Vector2 { X: corner.X, Y: corner.Y - y * 6.0 }, &b, 2.2, None);
                    }
                    t.FillEllipse(&round(3.0), &b);
                }
                Mark::Info | Mark::Trouble => {
                    t.DrawEllipse(&round(13.0), &b, 2.2, None);
                    let up = if m == Mark::Info { -1.0 } else { 1.0 };
                    t.FillEllipse(&D2D1_ELLIPSE { point: Vector2 { X: c.X, Y: c.Y + up * 5.5 }, radiusX: 1.5, radiusY: 1.5 }, &b);
                    t.DrawLine(Vector2 { X: c.X, Y: c.Y + up * 2.0 }, Vector2 { X: c.X, Y: c.Y - up * 6.0 }, &b, 2.4, None);
                }
            }
            Ok(())
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Tone {
    Save,
    Start,
    Stop,
    Shot,
    Mark,
    Trouble,
}

/// A soft sound made of a few sine waves. `volume` is 0 to 100.
pub fn play(tone: Tone, volume: u32) {
    if volume == 0 || std::env::var_os("REPLAY_TEST_SILENT").is_some() {
        return;
    }
    // Synchronous playback owns its WAV until the API returns. A second rapid
    // hotkey cannot replace/free the buffer or layer several tones on top.
    use std::sync::atomic::{AtomicBool, Ordering};
    static BUSY: AtomicBool = AtomicBool::new(false);
    if BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    let result = std::thread::Builder::new().name("notification".into()).spawn(move || {
        let bytes = wave(tone, volume);
        unsafe {
            let _ = PlaySoundW(PCWSTR(bytes.as_ptr().cast()), None, SND_MEMORY | SND_SYNC | SND_NODEFAULT);
        }
        BUSY.store(false, Ordering::Release);
    });
    if result.is_err() {
        BUSY.store(false, Ordering::Release);
    }
}

fn wave(tone: Tone, volume: u32) -> Vec<u8> {
    const RATE: f32 = 44_100.0;
    // Start in seconds, pitch, strength.
    let notes: &[(f32, f32, f32)] = match tone {
        Tone::Save => &[(0.0, 659.3, 0.8), (0.075, 987.8, 1.0)],
        Tone::Start => &[(0.0, 523.3, 0.8), (0.09, 784.0, 1.0)],
        Tone::Stop => &[(0.0, 784.0, 0.9), (0.09, 523.3, 0.9)],
        Tone::Shot => &[(0.0, 1318.5, 0.5), (0.03, 1975.5, 0.4)],
        Tone::Mark => &[(0.0, 1046.5, 0.6)],
        Tone::Trouble => &[(0.0, 311.1, 1.0), (0.14, 261.6, 1.0)],
    };
    let length = ((notes.last().unwrap().0 + 0.34) * RATE) as usize;
    let gain = (volume.min(100) as f32 / 100.0).powf(1.4) * 0.16;
    let mut out = Vec::with_capacity(44 + length * 2);
    let bytes = length as u32 * 2;
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + bytes).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    out.extend_from_slice(&(RATE as u32).to_le_bytes());
    out.extend_from_slice(&(RATE as u32 * 2).to_le_bytes());
    out.extend_from_slice(b"\x02\0\x10\0data");
    out.extend_from_slice(&bytes.to_le_bytes());
    for n in 0..length {
        let t = n as f32 / RATE;
        let mut x = 0.0;
        for (start, pitch, strength) in notes {
            let age = t - start;
            if age > 0.0 {
                let turn = std::f32::consts::TAU * pitch * age;
                let shape = (1.0 - (-age * 900.0).exp()) * (-age * 17.0).exp();
                x += (turn.sin() + 0.22 * (turn * 2.0).sin() * (-age * 30.0).exp()) * shape * strength;
            }
        }
        let end = ((length - 1 - n) as f32 / 400.0).min(1.0);
        out.extend_from_slice(&((x * gain * end).clamp(-1.0, 1.0) * 32_000.0).to_int().to_le_bytes());
    }
    out
}

trait ToInt {
    fn to_int(self) -> i16;
}

impl ToInt for f32 {
    fn to_int(self) -> i16 {
        self as i16
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tones_are_soft_and_short() {
        for tone in [Tone::Save, Tone::Start, Tone::Stop, Tone::Shot, Tone::Mark, Tone::Trouble] {
            let w = wave(tone, 100);
            assert_eq!(wave(tone, u32::MAX), w);
            assert_eq!(w.last(), Some(&0));
            let samples: Vec<i16> = w[44..].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
            let peak = samples.iter().map(|s| s.unsigned_abs()).max().unwrap();
            assert!((1_000..8_000).contains(&peak), "{tone:?} {peak}");
            assert!(samples.len() < 44_100 * 6 / 10);
            assert!(samples[0].abs() < 50 && samples.last().unwrap().abs() < 300, "{tone:?} clicks");
            assert_eq!(u32::from_le_bytes(w[40..44].try_into().unwrap()) as usize, w.len() - 44);
        }
    }

    /// Draws every kind into one picture that people can look at.
    #[test]
    fn looks() {
        unsafe {
            let c = Canvas::new().unwrap();
            let mut rows = Vec::new();
            let mut width = 0;
            for (mark, title, text) in [
                (Mark::Saved, "Повтор сохранён", "1 мин · Counter-Strike 2"),
                (Mark::Recording, "Запись идёт", ""),
                (Mark::Stopped, "Запись сохранена", "12 мин 40 с · 1,24 ГБ"),
                (Mark::Shot, "Скриншот", "В буфере обмена и в папке с длинным именем, которое не помещается"),
                (Mark::Info, "Кодирует процессор", "Видеокарта не умеет кодировать видео"),
                (Mark::Trouble, "Повтор не сохранён", "На диске нет места"),
            ] {
                let p = c.draw(&Notice { mark, title: title.into(), text: text.into(), corner: Corner::TopRight, path: None }, 1.5).unwrap();
                let mut about = BITMAPINFO::default();
                about.bmiHeader = BITMAPINFOHEADER { biSize: 40, biWidth: p.size.0, biHeight: -p.size.1, biPlanes: 1, biBitCount: 32, ..Default::default() };
                let mut data = vec![0u8; (p.size.0 * p.size.1 * 4) as usize];
                GetDIBits(p.dc, p.bitmap, 0, p.size.1 as u32, Some(data.as_mut_ptr() as _), &mut about, DIB_RGB_COLORS);
                width = p.size.0;
                rows.extend(data);
            }
            let height = rows.len() as i32 / 4 / width;
            assert!(rows.chunks_exact(4).filter(|p| p[2] > 200 && p[0] < 80).count() > 500, "no amber");
            if let Some(to) = std::env::var_os("REPLAY_LOOKS") {
                crate::picture::save(std::path::Path::new(&to).join("notices.png").as_path(), width as u32, height as u32, &mut rows).unwrap();
            }
        }
    }
}
