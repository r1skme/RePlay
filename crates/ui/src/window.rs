//! A window with its own title bar that still behaves like any other: snapping, shadows, double click, every DPI.

use crate::canvas::*;
use crate::ui::*;
use std::cell::RefCell;
use std::path::PathBuf;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::UI::Controls::{MARGINS, WM_MOUSELEAVE};
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING, Result, w};

pub const BAR: f32 = 44.0;
const WAKE: u32 = WM_APP + 20;
const OPEN: u32 = WM_APP + 21;
const DRAG_PIN: u32 = WM_APP + 22;
const SIZE_PIN: u32 = WM_APP + 23;
const WORK_DONE: u32 = WM_APP + 24;
const SHOW_MAIN: u32 = WM_APP + 25;
const ALPHA_PIN: u32 = WM_APP + 26;

pub trait App {
    fn frame(&mut self, ui: &mut Ui);
    fn theme(&self) -> Theme;
    /// A floating control strip must not take focus away from a game.
    fn passive(&self) -> bool {
        false
    }
    /// A selection in physical desktop coordinates has become stale.
    fn desktop_lost(&mut self) {}
    /// False keeps the window open.
    fn closing(&mut self) -> bool {
        true
    }
    /// A previously requested background export has drained its queue.
    fn work_completed(&mut self, _minimized: bool) -> bool {
        false
    }
    /// Files that were dropped here, or the words another start of the program was given.
    fn open(&mut self, _words: Vec<String>) {}
    /// Keys that are pressed for a new hotkey are not used for anything else.
    fn wants_keys(&self) -> bool {
        false
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Part {
    None,
    Small,
    Large,
    Close,
}

struct Window {
    handle: HWND,
    canvas: Canvas,
    state: State,
    input: Input,
    app: Box<dyn App>,
    dirty: bool,
    hot: Part,
    held: Part,
    tracking: bool,
    clicks: (i32, (i32, i32)),
    cover: bool,
}

thread_local! {
    static WINDOW: RefCell<Option<Window>> = const { RefCell::new(None) };
}

/// Lets other threads ask for a new picture.
#[derive(Clone, Copy, Debug)]
pub struct Waker(isize);

impl Waker {
    /// For pictures without a window.
    pub const NONE: Waker = Waker(0);

    pub fn wake(&self) {
        if self.0 != 0 {
            let _ = unsafe { PostMessageW(Some(HWND(self.0 as _)), WAKE, WPARAM(0), LPARAM(0)) };
        }
    }

    pub fn close(&self) {
        if self.0 != 0 {
            let _ = unsafe { PostMessageW(Some(HWND(self.0 as _)), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        }
    }

    pub(crate) fn minimize(self) {
        if self.0 != 0 {
            let _ = unsafe { PostMessageW(Some(self.handle()), WM_SYSCOMMAND, WPARAM(SC_MINIMIZE as usize), LPARAM(0)) };
        }
    }

    pub(crate) fn reveal(self) {
        if self.0 != 0 {
            let _ = unsafe { PostMessageW(Some(self.handle()), SHOW_MAIN, WPARAM(0), LPARAM(0)) };
        }
    }

    pub(crate) fn work_done(self) {
        if self.0 != 0 {
            let _ = unsafe { PostMessageW(Some(self.handle()), WORK_DONE, WPARAM(0), LPARAM(0)) };
        }
    }

    pub(crate) fn drag_pin(self) {
        if self.0 != 0 {
            let _ = unsafe { PostMessageW(Some(self.handle()), DRAG_PIN, WPARAM(0), LPARAM(0)) };
        }
    }

    pub(crate) fn size_pin(self, width: u32, height: u32) {
        if self.0 != 0 {
            let _ = unsafe { PostMessageW(Some(self.handle()), SIZE_PIN, WPARAM(width as usize), LPARAM(height as isize)) };
        }
    }

    pub(crate) fn alpha_pin(self, alpha: u8) {
        if self.0 != 0 {
            let _ = unsafe { PostMessageW(Some(self.handle()), ALPHA_PIN, WPARAM(alpha as usize), LPARAM(0)) };
        }
    }

    pub fn handle(&self) -> HWND {
        HWND(self.0 as _)
    }
}

pub struct Look {
    pub class: &'static str,
    pub title: String,
    pub size: (f32, f32),
    pub smallest: (f32, f32),
    pub resizable: bool,
    /// Covers this part of the desktop without a frame: left, top, width, height.
    pub cover: Option<(i32, i32, i32, i32)>,
}

/// Whether the program should be dark, as Windows is set.
pub fn system_is_dark() -> bool {
    use windows::Win32::System::Registry::*;
    let (mut value, mut size) = (1u32, 4u32);
    let found = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut value as *mut u32 as _),
            Some(&mut size),
        )
    };
    found.is_err() || value == 0
}

pub fn pasted() -> Option<String> {
    if std::env::var_os("REPLAY_NO_CLIPBOARD").is_some() {
        return None;
    }
    unsafe {
        OpenClipboard(None).ok()?;
        let text = GetClipboardData(13).ok().and_then(|h| {
            let p = GlobalLock(HGLOBAL(h.0)) as *const u16;
            if p.is_null() {
                return None;
            }
            let n = (0..(GlobalSize(HGLOBAL(h.0)) / 2).min(1 << 20)).take_while(|n| *p.add(*n) != 0).count();
            let text = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
            let _ = GlobalUnlock(HGLOBAL(h.0));
            Some(text)
        });
        let _ = CloseClipboard();
        text
    }
}

/// Hands the words to a window of this class that is already open.
pub fn pass_on(class: &str, words: &[String]) -> bool {
    unsafe {
        let Ok(h) = FindWindowW(&HSTRING::from(class), None) else { return false };
        let text: Vec<u16> = words.join("\n").encode_utf16().collect();
        let data = COPYDATASTRUCT { dwData: OPEN as usize, cbData: text.len() as u32 * 2, lpData: text.as_ptr() as _ };
        let mut process = 0;
        GetWindowThreadProcessId(h, Some(&mut process));
        let _ = AllowSetForegroundWindow(process);
        let mut answer = 0;
        SendMessageTimeoutW(h, WM_COPYDATA, WPARAM(0), LPARAM(&data as *const _ as isize), SMTO_ABORTIFHUNG, 3000, Some(&mut answer));
        answer == 1
    }
}

/// Shows a window until it is closed.
pub fn run(look: Look, make: impl FnOnce(Waker) -> Box<dyn App>) -> Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = HSTRING::from(look.class);
        let icon = LoadIconW(Some(instance), windows::core::PCWSTR(1 as _)).unwrap_or_default();
        let about = WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            lpszClassName: windows::core::PCWSTR(class.as_ptr()),
            hIcon: icon,
            ..Default::default()
        };
        RegisterClassW(&about);
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        if let Some(c) = look.cover {
            (p.x, p.y) = (c.0 + c.2 / 2, c.1 + c.3 / 2);
        }
        let monitor = MonitorFromPoint(p, MONITOR_DEFAULTTOPRIMARY);
        let mut m = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(monitor, &mut m);
        let scale = replay_engine::gpu::scale_of(monitor);
        let work = m.rcWork;
        let (w, h) = (((look.size.0 * scale) as i32).min(work.right - work.left - 20), ((look.size.1 * scale) as i32).min(work.bottom - work.top - 20));
        let (x, y) = (work.left + (work.right - work.left - w) / 2, work.top + (work.bottom - work.top - h) / 2);
        let mut style = WS_OVERLAPPEDWINDOW;
        if !look.resizable {
            style &= !(WS_THICKFRAME | WS_MAXIMIZEBOX);
        }
        let mut extra = WINDOW_EX_STYLE(0);
        let (mut x, mut y, mut w, mut h) = (x, y, w, h);
        if let Some(c) = look.cover {
            (x, y, w, h) = c;
            (style, extra) = (WS_POPUP, WS_EX_TOPMOST | WS_EX_TOOLWINDOW);
        }
        let handle = CreateWindowExW(extra, &class, &HSTRING::from(look.title.as_str()), style, x, y, w, h, None, None, Some(instance), None)?;
        let smallest = Box::new((look.smallest.0, look.smallest.1, look.resizable));
        SetWindowLongPtrW(handle, GWLP_USERDATA, Box::into_raw(smallest) as isize);
        let app = make(Waker(handle.0 as isize));
        let passive = app.passive();
        if passive {
            let style = GetWindowLongW(handle, GWL_EXSTYLE);
            SetWindowLongW(handle, GWL_EXSTYLE, style | WS_EX_NOACTIVATE.0 as i32);
        }
        let dark = BOOL::from(app.theme().dark);
        let _ = DwmSetWindowAttribute(handle, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as _, 4);
        // A line of the frame has to stay, or else Windows leaves the shadow out.
        if look.cover.is_none() {
            let _ = DwmExtendFrameIntoClientArea(handle, &MARGINS { cxLeftWidth: 0, cxRightWidth: 0, cyTopHeight: 1, cyBottomHeight: 0 });
        }
        let mut r = RECT::default();
        GetClientRect(handle, &mut r)?;
        let canvas = Canvas::new(Some(handle), (r.right.max(1) as u32, r.bottom.max(1) as u32), scale)?;
        let mut calm = BOOL(1);
        let _ = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut calm as *mut _ as _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
        let state = State::new(!calm.as_bool());
        WINDOW.set(Some(Window {
            handle,
            canvas,
            state,
            input: Input::default(),
            app,
            dirty: true,
            hot: Part::None,
            held: Part::None,
            tracking: false,
            clicks: (0, (0, 0)),
            cover: look.cover.is_some(),
        }));
        let _ = SetWindowPos(handle, None, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER);
        DragAcceptFiles(handle, true);
        paint(handle);
        // Integration tests exercise the real window and message pump off-screen.
        if std::env::var_os("REPLAY_HOME").is_none() || std::env::var_os("REPLAY_TEST_HIDDEN").is_none() {
            if passive {
                let _ = ShowWindow(handle, SW_SHOWNOACTIVATE);
            } else {
                let _ = ShowWindow(handle, SW_SHOW);
                let _ = SetForegroundWindow(handle);
            }
        }

        let mut m = MSG::default();
        loop {
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                if m.message == WM_QUIT {
                    WINDOW.take();
                    return Ok(());
                }
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
            if with(|w| w.dirty && !IsIconic(w.handle).as_bool()).unwrap_or(false) {
                paint(handle);
            } else {
                let _ = WaitMessage();
            }
        }
    }
}

fn with<T>(f: impl FnOnce(&mut Window) -> T) -> Option<T> {
    WINDOW.with(|w| w.try_borrow_mut().ok().and_then(|mut w| w.as_mut().map(f)))
}

/// Draws one frame. What was pressed since the last one is used up by it.
fn paint(handle: HWND) {
    let closed = with(|w| {
        let theme = w.app.theme();
        w.dirty = false;
        w.canvas.begin(theme.back);
        let input = w.input.clone();
        w.input.clear();
        let mut ui = Ui::new(&w.canvas, &input, &mut w.state, theme);
        w.app.frame(&mut ui);
        ui.finish();
        if !w.cover {
            buttons(w, theme);
        }
        let lost = w.canvas.end().is_err();
        if lost {
            // The driver was updated or crashed. Everything on the card is gone.
            match Canvas::new(Some(handle), w.canvas.size, w.canvas.scale) {
                Ok(c) => w.canvas = c,
                Err(_) => return true,
            }
        }
        w.dirty |= w.state.again || lost;
        if let Some(ms) = w.state.later {
            unsafe { SetTimer(Some(handle), 1, ms, None) };
        }
        unsafe { apply_pointer(w.state.pointer) };
        false
    });
    if closed == Some(true) {
        unsafe { PostQuitMessage(1) };
    }
}

unsafe fn apply_pointer(p: Pointer) {
    let name = match p {
        Pointer::Arrow => IDC_ARROW,
        Pointer::Hand => IDC_HAND,
        Pointer::Text => IDC_IBEAM,
        Pointer::Across => IDC_SIZEWE,
        Pointer::Move => IDC_SIZEALL,
        Pointer::Diagonal => IDC_SIZENWSE,
        Pointer::Opposite => IDC_SIZENESW,
        Pointer::Cross => IDC_CROSS,
    };
    unsafe {
        let mut at = POINT::default();
        let _ = GetCursorPos(&mut at);
        if let Ok(c) = LoadCursorW(None, name) {
            SetCursor(Some(c));
        }
    }
}

fn resizable(h: HWND) -> bool {
    let p = unsafe { GetWindowLongPtrW(h, GWLP_USERDATA) } as *const (f32, f32, bool);
    p.is_null() || unsafe { (*p).2 }
}

/// Minimize, maximize and close.
fn buttons(w: &Window, t: Theme) {
    let area = w.canvas.area();
    let large = unsafe { IsZoomed(w.handle) }.as_bool();
    let mut list = vec![(Part::Close, '\u{E8BB}')];
    if resizable(w.handle) {
        list.push((Part::Large, if large { '\u{E923}' } else { '\u{E922}' }));
    }
    list.push((Part::Small, '\u{E921}'));
    for (n, (part, glyph)) in list.into_iter().enumerate() {
        let r = rect(area.w - 46.0 * (n + 1) as f32, 0.0, 46.0, 34.0);
        let hot = w.hot == part;
        if hot {
            let c = if part == Part::Close { t.red } else { t.raised };
            w.canvas.fill(r, 0.0, if w.held == part { c.fade(0.8) } else { c });
        }
        w.canvas.icon(
            r,
            glyph,
            Style::IconSmall,
            if hot && part == Part::Close {
                hex(0xFFFFFF)
            } else if hot {
                t.text
            } else {
                t.muted
            },
        );
    }
}

fn part_at(x: f32, y: f32, width: f32, resizable: bool) -> Part {
    if !(0.0..34.0).contains(&y) || x > width {
        return Part::None;
    }
    match ((width - x) / 46.0) as i32 {
        0 => Part::Close,
        1 if resizable => Part::Large,
        1 | 2 if !resizable || x >= width - 138.0 => {
            if resizable || x >= width - 92.0 {
                Part::Small
            } else {
                Part::None
            }
        }
        _ => Part::None,
    }
}

fn caption_button(w: WPARAM) -> Part {
    match w.0 as u32 {
        HTCLOSE => Part::Close,
        HTMAXBUTTON => Part::Large,
        HTMINBUTTON => Part::Small,
        _ => Part::None,
    }
}

unsafe extern "system" fn procedure(h: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        let point = |l: LPARAM| ((l.0 & 0xFFFF) as i16 as i32, (l.0 >> 16 & 0xFFFF) as i16 as i32);
        match message {
            WM_NCCALCSIZE if w.0 != 0 => {
                let p = &mut *(l.0 as *mut NCCALCSIZE_PARAMS);
                let top = p.rgrc[0].top;
                let result = DefWindowProcW(h, message, w, l);
                // Only the title bar goes away. The frame at the other sides stays for resizing.
                p.rgrc[0].top = top;
                if IsZoomed(h).as_bool() {
                    let dpi = GetDpiForWindow(h);
                    p.rgrc[0].top += GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
                }
                return result;
            }
            WM_MOUSEACTIVATE if with(|w| w.app.passive()) == Some(true) => {
                return LRESULT(MA_NOACTIVATE as isize);
            }
            WM_NCHITTEST => {
                let usual = DefWindowProcW(h, message, w, l);
                if usual.0 != HTCLIENT as isize {
                    return usual;
                }
                let mut p = POINT { x: point(l).0, y: point(l).1 };
                let _ = ScreenToClient(h, &mut p);
                let free = resizable(h);
                return LRESULT(
                    with(|win| {
                        if win.cover {
                            return HTCLIENT;
                        }
                        let s = win.canvas.scale;
                        let (x, y) = (p.x as f32 / s, p.y as f32 / s);
                        if y < 5.0 && free && !IsZoomed(h).as_bool() {
                            return HTTOP;
                        }
                        match part_at(x, y, win.canvas.area().w, free) {
                            Part::Close => return HTCLOSE,
                            Part::Large => return HTMAXBUTTON,
                            Part::Small => return HTMINBUTTON,
                            Part::None => {}
                        }
                        if y < BAR && !win.state.solid.iter().any(|r| r.has((x, y))) && !win.state.has_popup() { HTCAPTION } else { HTCLIENT }
                    })
                    .unwrap_or(HTCLIENT) as isize,
                );
            }
            WM_NCMOUSEMOVE => {
                let part = caption_button(w);
                with(|win| {
                    if win.hot != part || win.input.inside {
                        win.hot = part;
                        win.input.inside = false;
                        win.dirty = true;
                    }
                });
                let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE | TME_NONCLIENT, hwndTrack: h, dwHoverTime: 0 };
                let _ = TrackMouseEvent(&mut t);
                return DefWindowProcW(h, message, w, l);
            }
            WM_NCMOUSELEAVE => {
                with(|win| {
                    win.hot = Part::None;
                    win.dirty = true;
                });
            }
            WM_NCLBUTTONDOWN if matches!(w.0 as u32, HTCLOSE | HTMAXBUTTON | HTMINBUTTON) => {
                with(|win| {
                    // Touch, pen and quick clicks can arrive without any hover message.
                    win.held = caption_button(w);
                    win.dirty = true;
                });
                return LRESULT(0);
            }
            WM_NCLBUTTONUP if matches!(w.0 as u32, HTCLOSE | HTMAXBUTTON | HTMINBUTTON) => {
                let part = with(|win| {
                    win.dirty = true;
                    let same = win.held == caption_button(w);
                    let part = win.held;
                    win.held = Part::None;
                    if same { part } else { Part::None }
                });
                match part {
                    Some(Part::Close) => drop(PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0))),
                    Some(Part::Large) => drop(ShowWindow(h, if IsZoomed(h).as_bool() { SW_RESTORE } else { SW_MAXIMIZE })),
                    Some(Part::Small) => drop(ShowWindow(h, SW_MINIMIZE)),
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_SIZE | WM_DPICHANGED => {
                if message == WM_DPICHANGED {
                    let r = &*(l.0 as *const RECT);
                    let _ = SetWindowPos(h, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                }
                let mut r = RECT::default();
                let _ = GetClientRect(h, &mut r);
                let scale = GetDpiForWindow(h) as f32 / 96.0;
                let small = w.0 as u32 == SIZE_MINIMIZED && message == WM_SIZE;
                if !small && r.right > 0 {
                    with(|win| {
                        let _ = win.canvas.resize((r.right as u32, r.bottom as u32), scale);
                    });
                    paint(h);
                }
                return LRESULT(0);
            }
            WM_GETMINMAXINFO => {
                let p = GetWindowLongPtrW(h, GWLP_USERDATA) as *const (f32, f32, bool);
                if !p.is_null() {
                    let s = GetDpiForWindow(h) as f32 / 96.0;
                    (*(l.0 as *mut MINMAXINFO)).ptMinTrackSize = POINT { x: ((*p).0 * s) as i32, y: ((*p).1 * s) as i32 };
                }
                return LRESULT(0);
            }
            WM_PAINT => {
                let mut p = PAINTSTRUCT::default();
                BeginPaint(h, &mut p);
                let _ = EndPaint(h, &p);
                paint(h);
                return LRESULT(0);
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_MOUSEMOVE => {
                with(|win| {
                    let p = point(l);
                    win.input.mouse = (p.0 as f32 / win.canvas.scale, p.1 as f32 / win.canvas.scale);
                    win.input.inside = true;
                    win.hot = Part::None;
                    win.dirty = true;
                    if !win.tracking {
                        win.tracking = true;
                        let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
                        let _ = TrackMouseEvent(&mut t);
                    }
                });
            }
            WM_MOUSELEAVE => {
                with(|win| {
                    (win.input.inside, win.tracking, win.dirty) = (win.input.down, false, true);
                });
            }
            WM_LBUTTONDOWN | WM_RBUTTONDOWN => {
                let time = GetMessageTime();
                with(|win| {
                    let p = point(l);
                    win.input.mouse = (p.0 as f32 / win.canvas.scale, p.1 as f32 / win.canvas.scale);
                    win.input.inside = true;
                    if message == WM_RBUTTONDOWN {
                        win.input.right = true;
                    } else {
                        let near = (p.0 - win.clicks.1.0).abs() < 5 && (p.1 - win.clicks.1.1).abs() < 5;
                        win.input.double = near && time - win.clicks.0 < GetDoubleClickTime() as i32;
                        win.clicks = (if win.input.double { 0 } else { time }, p);
                        (win.input.down, win.input.pressed) = (true, true);
                        SetCapture(h);
                    }
                });
                // A press and its release must never share a frame.
                paint(h);
            }
            WM_LBUTTONUP => {
                let _ = ReleaseCapture();
                with(|win| {
                    (win.input.down, win.input.released) = (false, true);
                });
                paint(h);
                with(|win| win.dirty = true);
            }
            WM_MOUSEWHEEL => {
                with(|win| {
                    win.input.ctrl = w.0 & 8 != 0;
                    win.input.shift = w.0 & 4 != 0;
                    win.input.wheel += (w.0 >> 16 & 0xFFFF) as i16 as f32 / 120.0;
                    win.dirty = true;
                });
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let down = |k: VIRTUAL_KEY| GetKeyState(k.0 as i32) < 0;
                let taken = with(|win| {
                    (win.input.ctrl, win.input.shift) = (down(VK_CONTROL), down(VK_SHIFT));
                    win.input.keys.push((w.0 as u16, win.input.shift, win.input.ctrl));
                    win.dirty = true;
                    win.app.wants_keys()
                });
                // Alt+F4 and the like still work, unless a new hotkey is being chosen.
                if message == WM_SYSKEYDOWN && taken != Some(true) {
                    return DefWindowProcW(h, message, w, l);
                }
            }
            WM_KEYUP => {
                let down = |k: VIRTUAL_KEY| GetKeyState(k.0 as i32) < 0;
                with(|win| {
                    (win.input.ctrl, win.input.shift) = (down(VK_CONTROL), down(VK_SHIFT));
                    // Windows keeps the press of this key for itself and only tells when it is let go.
                    if w.0 as u16 == VK_SNAPSHOT.0 {
                        win.input.keys.push((w.0 as u16, win.input.shift, win.input.ctrl));
                    }
                    win.dirty = true;
                });
            }
            WM_CHAR => {
                thread_local!(static HALF: std::cell::Cell<u16> = const { std::cell::Cell::new(0) });
                let unit = w.0 as u16;
                let units = if (0xD800..0xDC00).contains(&unit) {
                    HALF.set(unit);
                    return LRESULT(0);
                } else if (0xDC00..0xE000).contains(&unit) {
                    vec![HALF.replace(0), unit]
                } else {
                    vec![unit]
                };
                let text = String::from_utf16_lossy(&units);
                if !text.chars().any(char::is_control) {
                    with(|win| {
                        win.input.text.push_str(&text);
                        win.dirty = true;
                    });
                }
            }
            WM_SETCURSOR if (l.0 & 0xFFFF) as u32 == HTCLIENT => {
                with(|win| apply_pointer(win.state.pointer));
                return LRESULT(1);
            }
            WM_TIMER => {
                let _ = KillTimer(Some(h), w.0);
                with(|win| win.dirty = true);
            }
            DRAG_PIN if with(|v| v.cover) == Some(true) => {
                let _ = ReleaseCapture();
                with(|v| {
                    v.input.down = false;
                    v.input.released = true;
                    v.dirty = true;
                });
                let mut p = POINT::default();
                let _ = GetCursorPos(&mut p);
                SendMessageW(h, WM_NCLBUTTONDOWN, Some(WPARAM(HTCAPTION as usize)), Some(LPARAM(((p.x as u16 as u32) | ((p.y as u16 as u32) << 16)) as isize)));
            }
            ALPHA_PIN if with(|v| v.cover) == Some(true) => {
                let style = GetWindowLongW(h, GWL_EXSTYLE);
                if style & WS_EX_LAYERED.0 as i32 == 0 {
                    SetWindowLongW(h, GWL_EXSTYLE, style | WS_EX_LAYERED.0 as i32);
                }
                let _ = SetLayeredWindowAttributes(h, COLORREF(0), w.0.clamp(51, 255) as u8, LWA_ALPHA);
            }
            SIZE_PIN if with(|v| v.cover) == Some(true) => {
                let mut r = RECT::default();
                let _ = GetWindowRect(h, &mut r);
                let (width, height) = ((w.0 as i32).clamp(1, 16384), (l.0 as i32).clamp(1, 16384));
                let mut p = POINT::default();
                let _ = GetCursorPos(&mut p);
                let x = p.x - ((p.x - r.left) as f32 * width as f32 / (r.right - r.left).max(1) as f32) as i32;
                let y = p.y - ((p.y - r.top) as f32 * height as f32 / (r.bottom - r.top).max(1) as f32) as i32;
                let _ = SetWindowPos(h, None, x, y, width, height, SWP_NOZORDER | SWP_NOACTIVATE);
            }
            WAKE | WM_SETTINGCHANGE | WM_ACTIVATE => {
                with(|win| {
                    win.dirty = true;
                    if message == WM_SETTINGCHANGE {
                        let dark = BOOL::from(win.app.theme().dark);
                        let _ = DwmSetWindowAttribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as _, 4);
                    }
                });
                return DefWindowProcW(h, message, w, l);
            }
            WM_COPYDATA => {
                let d = &*(l.0 as *const COPYDATASTRUCT);
                if d.dwData != OPEN as usize || d.cbData > 1 << 16 {
                    return LRESULT(0);
                }
                let units: Vec<u16> = (0..d.cbData as usize / 2).map(|n| (d.lpData as *const u16).add(n).read_unaligned()).collect();
                let text = String::from_utf16_lossy(&units);
                if IsIconic(h).as_bool() {
                    let _ = ShowWindow(h, SW_RESTORE);
                }
                if with(|win| !win.app.passive()) == Some(true) {
                    let _ = SetForegroundWindow(h);
                }
                with(|win| {
                    win.app.open(text.lines().map(String::from).collect());
                    win.dirty = true;
                });
                return LRESULT(1);
            }
            WM_DROPFILES => {
                let drop = HDROP(w.0 as _);
                let count = DragQueryFileW(drop, u32::MAX, None);
                let files: Vec<PathBuf> = (0..count)
                    .map(|n| {
                        let mut name = vec![0u16; DragQueryFileW(drop, n, None) as usize + 1];
                        let n = DragQueryFileW(drop, n, Some(&mut name)) as usize;
                        String::from_utf16_lossy(&name[..n]).into()
                    })
                    .collect();
                DragFinish(drop);
                with(|win| {
                    let mut words = vec!["--clip".to_string()];
                    words.extend(files.iter().map(|f| f.to_string_lossy().into_owned()));
                    win.app.open(words);
                    win.dirty = true;
                });
            }
            SHOW_MAIN => {
                let _ = ShowWindow(h, SW_SHOW);
                let _ = SetForegroundWindow(h);
                with(|win| win.dirty = true);
                return LRESULT(0);
            }
            WORK_DONE => {
                let small = IsIconic(h).as_bool();
                let close = with(|win| {
                    win.dirty = true;
                    win.app.work_completed(small)
                })
                .unwrap_or(false);
                if close {
                    let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
                } else if small {
                    let _ = ShowWindow(h, SW_RESTORE);
                }
                return LRESULT(0);
            }
            WM_DISPLAYCHANGE | WM_WTSSESSION_CHANGE | WM_POWERBROADCAST
                if message == WM_DISPLAYCHANGE
                    || (message == WM_POWERBROADCAST && w.0 as u32 == PBT_APMSUSPEND)
                    || (message == WM_WTSSESSION_CHANGE && matches!(w.0 as u32, WTS_SESSION_LOCK | WTS_CONSOLE_DISCONNECT | WTS_REMOTE_DISCONNECT)) =>
            {
                with(|win| {
                    win.dirty = true;
                    win.app.desktop_lost();
                });
                return DefWindowProcW(h, message, w, l);
            }
            WM_CLOSE => {
                // Reentrant close while a native dialog owns the UI must
                // not bypass the active-export and unsaved-edit checks.
                if with(|win| win.app.closing()).unwrap_or(false) {
                    let _ = DestroyWindow(h);
                } else if IsIconic(h).as_bool() {
                    let _ = ShowWindow(h, SW_RESTORE);
                }
            }
            WM_DESTROY => PostQuitMessage(0),
            WM_NCDESTROY => {
                let p = SetWindowLongPtrW(h, GWLP_USERDATA, 0) as *mut (f32, f32, bool);
                if !p.is_null() {
                    drop(Box::from_raw(p));
                }
                return DefWindowProcW(h, message, w, l);
            }
            _ => return DefWindowProcW(h, message, w, l),
        }
        LRESULT(0)
    }
}

/// Draws without a window, for tests and for the pictures in the documentation.
pub struct Stage {
    pub canvas: Canvas,
    pub state: State,
    pub input: Input,
    /// Without the buttons of a window.
    pub bare: bool,
}

impl Stage {
    pub fn new(size: (f32, f32), scale: f32) -> Result<Self> {
        let pixels = ((size.0 * scale) as u32, (size.1 * scale) as u32);
        Ok(Stage { canvas: Canvas::new(None, pixels, scale)?, state: State::new(true), input: Input::default(), bare: false })
    }

    /// One frame. What was pressed is used up by it, as in a real window.
    pub fn frame(&mut self, app: &mut dyn App) {
        let t = app.theme();
        self.canvas.begin(t.back);
        let input = self.input.clone();
        self.input.clear();
        let mut ui = Ui::new(&self.canvas, &input, &mut self.state, t);
        app.frame(&mut ui);
        ui.finish();
        let area = self.canvas.area();
        for (n, glyph) in ['\u{E8BB}', '\u{E922}', '\u{E921}'].into_iter().enumerate().filter(|_| !self.bare) {
            self.canvas.icon(rect(area.w - 46.0 * (n + 1) as f32, 0.0, 46.0, 34.0), glyph, Style::IconSmall, t.muted);
        }
        let _ = self.canvas.end();
    }

    pub fn point(&mut self, app: &mut dyn App, x: f32, y: f32) {
        (self.input.mouse, self.input.inside) = ((x, y), true);
        self.frame(app);
    }

    pub fn press(&mut self, app: &mut dyn App, x: f32, y: f32) {
        self.point(app, x, y);
        (self.input.down, self.input.pressed) = (true, true);
        self.frame(app);
    }

    pub fn release(&mut self, app: &mut dyn App) {
        (self.input.down, self.input.released) = (false, true);
        self.frame(app);
        self.frame(app);
    }

    pub fn click(&mut self, app: &mut dyn App, x: f32, y: f32) {
        self.press(app, x, y);
        self.release(app);
    }

    pub fn key(&mut self, app: &mut dyn App, k: VIRTUAL_KEY, ctrl: bool) {
        self.input.keys.push((k.0, false, ctrl));
        self.input.ctrl = ctrl;
        self.frame(app);
        self.input.ctrl = false;
        self.frame(app);
    }

    /// Everything that is drawn now, as BGRA.
    pub fn read(&self) -> Result<(u32, u32, Vec<u8>)> {
        Ok((self.canvas.size.0, self.canvas.size.1, self.canvas.read()?))
    }
}
