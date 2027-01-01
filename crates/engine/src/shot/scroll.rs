//! Short-lived capture of a user-selected scrolling region. Only the
//! selected rectangle leaves GPU memory. No hooks, keyboard simulation,
//! global input or cursor repositioning. The optional automatic mode
//! addresses exactly one verified wheel recipient and stops on changes.
use super::{
    Shot,
    select::selected,
    stitch::{Overlap, Problem, Strip},
};
use crate::{
    capture::{self, Got, Options, Signal, Source, Timer, Wanted},
    gpu::{self, Converter, Gpu, now},
};
use replay_core::{
    SECOND,
    config::{Method, WindowId},
    ipc::Selection,
    tr,
};
use std::{
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, POINT, RECT, WPARAM},
    UI::{
        Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL, VK_MENU, VK_SHIFT},
        WindowsAndMessaging::*,
    },
};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    Watch,
    Wheel,
}
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Finish {
    Stopped,
    Bottom,
    Idle,
    Limit,
}

fn target_lost() -> String {
    tr("Окно изменилось. Выберите область заново.", "Window changed. Select the area again.").into()
}
fn blocked() -> String {
    tr("Окно не прокручивается. Попробуйте ручную прокрутку.", "No scroll response. Try scrolling manually.").into()
}

struct Page {
    id: WindowId,
    receiver: HWND,
    point: POINT,
    rect: RECT,
    panel: HWND,
    thread: u32,
    process: u32,
    class: u32,
}
impl Page {
    fn at(s: Selection, panel: HWND) -> Result<Self, String> {
        let (x, y, w, h) = s.area;
        let point = POINT { x: s.origin.0 + (x + w / 2) as i32, y: s.origin.1 + (y + h / 2) as i32 };
        unsafe {
            let receiver = WindowFromPoint(point);
            let root = GetAncestor(receiver, GA_ROOT);
            if root.is_invalid() || root == panel {
                return Err(target_lost());
            }
            let id = capture::window::identify(root).ok_or_else(target_lost)?;
            let mut rect = RECT::default();
            GetWindowRect(root, &mut rect).map_err(|_| target_lost())?;
            let mut process = 0;
            let thread = GetWindowThreadProcessId(receiver, Some(&mut process));
            let class = GetClassLongW(receiver, GCW_ATOM);
            if thread == 0 || class == 0 || process == 0 {
                return Err(target_lost());
            }
            Ok(Self { id, receiver, point, rect, panel, thread, process, class })
        }
    }
    fn check(&self, wheel: bool) -> Result<(), String> {
        unsafe {
            let root = capture::window::resolve(self.id).ok_or_else(target_lost)?;
            let mut rect = RECT::default();
            let receiver = WindowFromPoint(self.point);
            if !IsWindowVisible(root).as_bool()
                || IsIconic(root).as_bool()
                || GetWindowRect(root, &mut rect).is_err()
                || rect != self.rect
                || GetAncestor(receiver, GA_ROOT) != root
            {
                return Err(target_lost());
            }
            if wheel {
                let mut process = 0;
                let foreground = GetForegroundWindow();
                if receiver != self.receiver
                    || GetWindowThreadProcessId(receiver, Some(&mut process)) != self.thread
                    || process != self.process
                    || GetClassLongW(receiver, GCW_ATOM) != self.class
                    || (foreground != self.panel && foreground != root)
                {
                    return Err(target_lost());
                }
                if [VK_CONTROL, VK_SHIFT, VK_MENU].into_iter().any(|key| GetAsyncKeyState(key.0 as i32) < 0) {
                    return Err(tr("Отпустите клавиши и продолжите прокрутку.", "Release modifier keys and resume scrolling.").into());
                }
            }
        }
        Ok(())
    }
    fn scroll(&self, height: u32, stop: &Signal) -> Result<(), String> {
        let (Ok(x), Ok(y)) = (i16::try_from(self.point.x), i16::try_from(self.point.y)) else { return Err(blocked()) };
        let position = LPARAM(((x as u16 as u32) | ((y as u16 as u32) << 16)) as isize);
        let delta = if height >= 620 { -240i16 } else { -120 };
        let wheel = WPARAM((delta as u16 as usize) << 16);
        self.check(true)?;
        #[cfg(test)]
        if self.process != std::process::id() || self.id.process != std::process::id() {
            return Err(target_lost());
        }
        if stop.is_set() {
            return Ok(());
        }
        let ok = unsafe { SendMessageTimeoutW(self.receiver, WM_MOUSEWHEEL, wheel, position, SMTO_ABORTIFHUNG | SMTO_BLOCK | SMTO_ERRORONEXIT, 180, None) };
        if ok.0 == 0 {
            return Err(blocked());
        }
        Ok(())
    }
}

// A small grid ignores isolated caret blinks and hover pixels, but
// waits out inertial scrolling before attempting a full alignment.
type Fingerprint = [u8; 4096];
fn sample(shot: &Shot) -> Box<Fingerprint> {
    let (w, h) = (shot.width as usize, shot.height as usize);
    Box::new(std::array::from_fn(|n| {
        let (x, y) = (((n % 64) * 2 + 1) * w / 128, ((n / 64) * 2 + 1) * h / 128);
        let p = &shot.pixels[(y * w + x) * 4..][..3];
        ((p[0] as u32 * 29 + p[1] as u32 * 150 + p[2] as u32 * 77) >> 8) as u8
    }))
}
fn same(a: &Fingerprint, b: &Fingerprint) -> bool {
    a.iter().zip(b).filter(|(a, b)| a.abs_diff(**b) > 9).take(32).count() < 32
}

#[derive(Default)]
struct Settled {
    seen: Option<Box<Fingerprint>>,
    ready: i64,
    next: Option<Shot>,
}
impl Settled {
    fn add(&mut self, s: Shot, t: i64) {
        let pixels = sample(&s);
        if self.seen.as_ref().is_none_or(|old| !same(old, &pixels)) {
            self.seen = Some(pixels);
            self.ready = t + SECOND / 5;
            self.next = Some(s);
        } else if self.next.is_some() {
            self.next = Some(s);
        }
    }
    fn take(&mut self, t: i64) -> Option<Shot> {
        if t < self.ready {
            return None;
        }
        self.next.take()
    }
}

// Page stores non-owning window identifiers. Revalidate before use, no
// UI object pointers or thread-local graphics resources cross threads.
unsafe impl Send for Page {}

pub struct Session {
    stop: Arc<Signal>,
    events: mpsc::Receiver<Overlap>,
    worker: Option<JoinHandle<Result<Finish, String>>>,
}
impl Session {
    pub fn start(sel: Selection, kind: Mode, panel: HWND, strip: Arc<Mutex<Strip>>, wake: impl Fn() + Send + 'static) -> Result<Self, String> {
        let _scale = gpu::physical_pixels();
        let (_, _, w, h) = sel.area;
        if !sel.valid() || w < 32 || h < 80 || !crate::picture::valid_size(w, h) {
            return Err(tr("Выделите область от 32 × 80 пикселей.", "Select a region of at least 32 × 80 pixels.").into());
        }
        selected(&sel)?;
        let page = Page::at(sel, panel)?;
        page.check(kind == Mode::Wheel)?;
        let stop = Arc::new(Signal::new(true).map_err(|e| e.message())?);
        let cancel = stop.clone();
        let (tx, events) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("Scrolling capture".into())
            .spawn(move || {
                crate::keep_com();
                let out = run(sel, page, kind, &strip, &cancel, |overlap| {
                    let _ = tx.send(overlap);
                    wake();
                });
                wake();
                out
            })
            .map_err(|e| e.to_string())?;
        Ok(Self { stop, events, worker: Some(worker) })
    }
    pub fn stop(&self) {
        self.stop.set();
    }
    pub fn update(&self) -> Option<Overlap> {
        self.events.try_iter().last()
    }
    pub fn poll(&mut self) -> Option<Result<Finish, String>> {
        if !self.worker.as_ref()?.is_finished() {
            return None;
        }
        Some(self.worker.take()?.join().unwrap_or_else(|_| Err(target_lost())))
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
        if let Some(job) = self.worker.take() {
            let _ = job.join();
        }
    }
}

fn run(sel: Selection, page: Page, kind: Mode, strip: &Mutex<Strip>, stop: &Signal, progress: impl Fn(Overlap)) -> Result<Finish, String> {
    let _scale = gpu::physical_pixels();
    let (x, y, width, height) = sel.area;
    let monitor = selected(&sel)?;
    let wheel = kind == Mode::Wheel;
    let err = |e: windows::core::Error| e.message();
    let gpu = Gpu::open(monitor).map_err(err)?;
    let mut converter = Converter::new(&gpu, (width, height), true, false, false, false).map_err(err)?;
    let options = Options { method: Method::Auto, cursor: false, fps: 10., hdr: true };
    let mut source = Source::open(&gpu, Wanted::Screen(monitor), &options).map_err(err)?;
    let timer = Timer::new().map_err(err)?;
    let start = now();
    let mut stable = Settled::default();
    let mut moved = None;
    let mut advances = 0;
    let mut activity = start;
    let mut tick = start;
    while !stop.is_set() && timer.until(tick, stop) {
        if selected(&sel)? != monitor {
            return Err(target_lost());
        }
        page.check(wheel)?;
        tick = now() + SECOND / 10;
        let got = source.wait(0, now() + SECOND / 40, stop).map_err(err)?;
        if stop.is_set() {
            break;
        }
        if matches!(got, Got::Changed) || source.look().whole != sel.size {
            return Err(target_lost());
        }
        if matches!(got, Got::New(_)) {
            let frame = source.picture().ok_or_else(target_lost)?;
            let mut view = source.look();
            view.part = (x as i32, y as i32, width, height);
            let out = converter.plain(frame, &view, None).map_err(err)?;
            let pixels = gpu.read(&out, 4).map_err(err)?;
            stable.add(Shot { width, height, pixels }, now());
        }
        if let Some(frame) = stable.take(now()) {
            page.check(wheel)?;
            if stop.is_set() {
                break;
            }
            let mut strip = strip.lock().map_err(|_| target_lost())?;
            let initial = moved.is_none() && advances == 0;
            let result = if same(&sample(strip.current()), &sample(&frame)) { Err(Problem::Static) } else { strip.push_stable(frame) };
            match result {
                Ok(join) => {
                    progress(join);
                    advances += 1;
                    moved = None;
                    activity = now();
                }
                Err(Problem::Static) => {}
                Err(Problem::Full) => return Ok(Finish::Limit),
                Err(e) => return Err(e.message().into()),
            }
            if !strip.room() {
                return Ok(Finish::Limit);
            }
            drop(strip);
            if wheel && (initial || moved.is_none()) {
                if stop.is_set() {
                    break;
                }
                page.scroll(height, stop)?;
                moved = Some(now());
            }
        }
        let t = now();
        if let Some(sent) = moved
            && t - sent > SECOND * 6 / 5
            && stable.next.is_none()
        {
            return if advances == 0 { Err(blocked()) } else { Ok(Finish::Bottom) };
        }
        if (stable.seen.is_none() && t - start > 3 * SECOND) || (wheel && t - activity > 5 * SECOND) {
            return Err(blocked());
        }
        if t - activity > 45 * SECOND || t - start > 180 * SECOND {
            return Ok(Finish::Idle);
        }
    }
    Ok(Finish::Stopped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
    use windows::{
        Win32::{Foundation::*, Graphics::Gdi::*},
        core::w,
    };

    const WIDTH: u32 = 329;
    const HEIGHT: u32 = 247;
    const ADVANCE: u32 = 71;
    static STEPS: AtomicU32 = AtomicU32::new(0);

    fn page(offset: u32, rows: u32) -> Shot {
        let mut pixels = Vec::new();
        for j in 0..rows {
            for i in 0..WIDTH {
                let n = if j < 11 || j >= rows - 13 { 27u32 } else { (j + offset) * 243 + i * 427 + 17251 };
                let f = (n.wrapping_mul(2_654_435_761) >> 22) as u8;
                let value = 35 + f % 185;
                pixels.extend([value, value, value, 255]);
            }
        }
        Shot { width: WIDTH, height: rows, pixels }
    }

    #[test]
    fn waits_for_scroll_inertia_ignores_a_blink_and_keeps_odd_edges() {
        let mut stable = Settled::default();
        let mut strip = Strip::new(page(0, HEIGHT));
        for n in 0..9 {
            let t = SECOND * n / 10;
            stable.add(page(8 * n as u32, HEIGHT), t);
            assert!(stable.take(t).is_none());
        }
        let t = SECOND;
        let frame = stable.take(t).unwrap();
        assert_eq!(strip.push_stable(frame).unwrap().advance, 64);
        let mut blink = page(64, HEIGHT);
        blink.pixels[2..6].fill(0);
        stable.add(blink, t);
        assert!(stable.take(2 * SECOND).is_none());
        for n in 1..=4 {
            let t = (n + 2) * SECOND;
            stable.add(page(64 + ADVANCE * n as u32, HEIGHT), t);
            assert_eq!(strip.push_stable(stable.take(t + SECOND).unwrap()).unwrap().advance, ADVANCE);
        }
        strip.undo();
        let merged = strip.flatten();
        assert!(merged.pixels == page(0, HEIGHT + 64 + ADVANCE * 3).pixels);
    }

    unsafe extern "system" fn procedure(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if msg == WM_MOUSEWHEEL {
            if ((w.0 >> 16) as i16) < 0 {
                STEPS.fetch_add(1, SeqCst);
            }
            return LRESULT(0);
        }
        unsafe { DefWindowProcW(h, msg, w, l) }
    }

    #[test]
    #[ignore = "Local display test on an owned, non-activating window. No stored images."]
    fn scrolling_own_surface_captures_four_stops_without_global_input() {
        crate::keep_com();
        let _pixels = gpu::physical_pixels();
        let (rect, _, _) = gpu::info(gpu::main_monitor()).unwrap();
        let selection = Selection {
            origin: (rect.left, rect.top),
            size: ((rect.right - rect.left) as u32, (rect.bottom - rect.top) as u32),
            area: (82, 82, WIDTH, HEIGHT),
        };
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
            let panel = GetForegroundWindow();
            let h = CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!("RePlay scrolling test"),
                WS_POPUP,
                rect.left + 82,
                rect.top + 82,
                WIDTH as i32,
                HEIGHT as i32,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            struct Close(HWND);
            impl Drop for Close {
                fn drop(&mut self) {
                    let _ = unsafe { DestroyWindow(self.0) };
                }
            }
            let _window = Close(h);
            SetWindowLongPtrW(h, GWLP_WNDPROC, procedure as *const () as isize);
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            if !IsWindowVisible(h).as_bool() {
                let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            }
            let mut msg = MSG::default();
            let draw = |y| {
                let data = page(y, HEIGHT);
                let dc = GetDC(Some(h));
                let (w, hgt) = (WIDTH as i32, HEIGHT as i32);
                StretchDIBits(dc, 0, 0, w, hgt, 0, 0, w, hgt, Some(data.pixels.as_ptr().cast()), &info, DIB_RGB_COLORS, SRCCOPY);
                ReleaseDC(Some(h), dc);
                let _ = windows::Win32::Graphics::Dwm::DwmFlush();
            };
            for mode in [Mode::Wheel, Mode::Watch] {
                STEPS.store(0, SeqCst);
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&msg);
                }
                draw(0);
                assert_eq!(Page::at(selection, panel).unwrap().receiver, h);
                let strip = Arc::new(Mutex::new(Strip::new(page(0, HEIGHT))));
                let mut session = Session::start(selection, mode, panel, strip.clone(), || {}).unwrap();
                let start = now();
                let mut pos = 0;
                let end = loop {
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        DispatchMessageW(&msg);
                    }
                    let t = now() - start;
                    let requested = if mode == Mode::Wheel { STEPS.load(SeqCst) } else { (t / (SECOND * 8 / 10)) as u32 };
                    if requested != pos {
                        pos = requested;
                        draw(pos.min(4) * ADVANCE);
                    }
                    if let Some(link) = session.update() {
                        println!("{mode:?} · +{} px · {}%", link.advance, link.confidence);
                        assert_eq!(link.advance, ADVANCE);
                        if mode == Mode::Watch && strip.lock().unwrap().count() == 5 {
                            session.stop();
                        }
                    }
                    if let Some(result) = session.poll() {
                        break result.unwrap();
                    }
                    assert!(t < 12 * SECOND);
                    std::thread::sleep(std::time::Duration::from_millis(6));
                };
                let steps = STEPS.load(SeqCst);
                if mode == Mode::Wheel {
                    assert_eq!((steps, end), (5, Finish::Bottom));
                } else {
                    assert_eq!((steps, end), (0, Finish::Stopped));
                }
                drop(session);
                let assembled = Arc::try_unwrap(strip).ok().unwrap().into_inner().unwrap().flatten();
                assert_eq!(assembled.height, HEIGHT + 4 * ADVANCE);
                let expected = page(0, assembled.height);
                let mismatch = expected.pixels.iter().zip(assembled.pixels).filter(|(a, b)| a.abs_diff(*b) > 3).count();
                println!("{mode:?} · 5 frames · {}×{} · {mismatch} channels differ > 3", expected.width, expected.height);
                assert!(mismatch < expected.pixels.len() / 200);
            }
        }
    }
}
