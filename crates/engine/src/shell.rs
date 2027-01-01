//! The part of the recorder that Windows talks to: the icon next to the clock, hotkeys, and news about windows,
//! screens and sleep.

mod desktop;
use crate::control::{Act, Handle, Light};
use replay_core::config::{Action, Config, Key};
use replay_core::ipc::Command;
use replay_core::tr;
use std::cell::RefCell;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Shutdown::{ShutdownBlockReasonCreate, ShutdownBlockReasonDestroy};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
use windows::Win32::UI::Input::KeyboardAndMouse::{HOT_KEY_MODIFIERS, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, Result, w};

const TRAY: u32 = WM_APP + 1;
const LIGHT: u32 = WM_APP + 2;
const KEYS: u32 = WM_APP + 3;
const DONE: u32 = WM_APP + 4;

struct State {
    handle: Handle,
    open: fn(&[String]),
    light: Light,
    text: String,
    icon: HICON,
    shown: bool,
    registered: Vec<(i32, Action)>,
    taskbar: u32,
    desktop:desktop::Desktop,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Reaches the window from every thread.
#[derive(Clone, Copy)]
pub struct Shell { window:isize, pub initially_suspended:bool }

impl Shell {
    fn post(&self, message: u32, l: isize) {
        let _ = unsafe { PostMessageW(Some(HWND(self.window as _)), message, WPARAM(0), LPARAM(l)) };
    }

    pub fn light(&self, light: Light, text: &str) {
        self.post(LIGHT, Box::into_raw(Box::new((light, text.to_string()))) as isize);
    }

    /// None lets all of them go.
    pub fn keys(&self, c: Option<&Config>) {
        let keys: Vec<(Action, Key)> = c.map_or(Vec::new(), |c| c.keys.iter().filter_map(|(a, k)| k.map(|k| (*a, k))).collect());
        self.post(KEYS, Box::into_raw(Box::new(keys)) as isize);
    }

    pub fn quit(&self) {
        self.post(DONE, 0);
    }
}

/// Makes the window on this thread, which then has to call `run`.
pub fn create(handle: Handle, open: fn(&[String])) -> Result<Shell> {
    unsafe {
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = WNDCLASSW { lpfnWndProc: Some(procedure), hInstance: instance, lpszClassName: w!("RePlayEngine"), ..Default::default() };
        RegisterClassW(&class);
        // A real window and not a message-only one, because only those hear about screens and the taskbar.
        let window = CreateWindowExW(WINDOW_EX_STYLE(0), w!("RePlayEngine"), w!("RePlay"), WS_OVERLAPPED, 0, 0, 0, 0, None, None, Some(instance), None)?;
        let mut desktop=desktop::Desktop::default();
        desktop.watch(window);
        let blocked=desktop.blocked();
        let state = State {
            desktop,
            handle,
            open,
            light: Light::Off,
            text: "RePlay".into(),
            icon: HICON::default(),
            shown: false,
            registered: Vec::new(),
            taskbar: RegisterWindowMessageW(w!("TaskbarCreated")),
        };
        STATE.set(Some(state));
        SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, None, Some(front), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS);
        Ok(Shell { window:window.0 as isize,initially_suspended:blocked })
    }
}

/// Handles messages until the recorder is done.
pub fn run() {
    unsafe {
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
}

fn tell(a: Act) {
    STATE.with_borrow(|s| {
        if let Some(s) = s {
            s.handle.tell(a);
        }
    });
}

unsafe extern "system" fn front(_: HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
    tell(Act::Front);
}

unsafe extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match message {
            WM_HOTKEY => {
                let action = STATE.with_borrow(|s| s.as_ref().and_then(|s| s.registered.iter().find(|r| r.0 == w.0 as i32).map(|r| r.1)));
                if let Some(a) = action {
                    tell(Act::Key(a));
                }
            }
            LIGHT => {
                let (light, text) = *Box::from_raw(l.0 as *mut (Light, String));
                STATE.with_borrow_mut(|s| {
                    let Some(s) = s else { return };
                    if s.light != light || s.icon.is_invalid() {
                        let old = std::mem::replace(&mut s.icon, draw_icon(light, GetSystemMetrics(SM_CXSMICON)).unwrap_or_default());
                        if !old.is_invalid() {
                            let _ = DestroyIcon(old);
                        }
                    }
                    (s.light, s.text) = (light, text);
                    show(window, s);
                });
            }
            KEYS => {
                let keys = *Box::from_raw(l.0 as *mut Vec<(Action, Key)>);
                let busy = STATE.with_borrow_mut(|s| s.as_mut().map(|s| register(window, s, &keys)));
                if let Some(busy) = busy {
                    tell(Act::BusyKeys(busy));
                }
            }
            TRAY => match l.0 as u32 & 0xFFFF {
                WM_LBUTTONUP => {
                    if let Some(open) = STATE.with_borrow(|s| s.as_ref().map(|s| s.open)) {
                        open(&[]);
                    }
                }
                WM_RBUTTONUP | WM_CONTEXTMENU => menu(window),
                _ => {}
            },
            WM_DISPLAYCHANGE => tell(Act::Screens),
            WM_WTSSESSION_CHANGE | WM_POWERBROADCAST | WM_TIMER => {
                let changed=STATE.with_borrow_mut(|s|{
                    let d=&mut s.as_mut()?.desktop;
                    let before=d.blocked();
                    match message{
                        WM_WTSSESSION_CHANGE=>d.session(w.0 as u32),
                        WM_POWERBROADCAST=>d.power(w.0 as u32),
                        WM_TIMER if w.0==1=>d.watch(window),
                        _=>{}
                    }
                    (d.blocked()!=before).then(||d.blocked())
                });
                if let Some(on)=changed{tell(Act::Sleep(on));}
                if message==WM_POWERBROADCAST{return LRESULT(1);}
            }
            // Windows shuts down and waits for an answer: files have to be finished now.
            WM_ENDSESSION if w.0 != 0 => {
                let handle = STATE.with_borrow(|s| s.as_ref().map(|s| s.handle.clone()));
                if let Some(h) = handle {
                    let _ = ShutdownBlockReasonCreate(window, &HSTRING::from(tr("Сохраняю запись", "Saving the recording")));
                    h.tell(Act::Quit);
                    let mut m = MSG::default();
                    while GetMessageW(&mut m, Some(window), DONE, DONE).0 > 0 && m.message != DONE {}
                    let _ = ShutdownBlockReasonDestroy(window);
                }
            }
            WM_CLOSE => tell(Act::Quit),
            DONE => {
                STATE.with_borrow_mut(|s| {
                    if let Some(s) = s {
                        s.desktop.close(window);
                        let _ = Shell_NotifyIconW(NIM_DELETE, &about(window, s));
                        register(window, s, &[]);
                    }
                });
                PostQuitMessage(0);
            }
            _ => {
                // The Explorer crashed and came back without our icon.
                let again = STATE.with_borrow_mut(|s| {
                    let Some(s) = s else { return false };
                    if message != 0 && message == s.taskbar {
                        s.shown = false;
                        show(window, s);
                        return true;
                    }
                    false
                });
                if !again {
                    return DefWindowProcW(window, message, w, l);
                }
            }
        }
        LRESULT(0)
    }
}

unsafe fn register(window: HWND, s: &mut State, keys: &[(Action, Key)]) -> Vec<Action> {
    unsafe {
        for (id, _) in s.registered.drain(..) {
            let _ = UnregisterHotKey(Some(window), id);
        }
        let mut busy = Vec::new();
        for (n, (action, key)) in keys.iter().enumerate() {
            let id = n as i32 + 1;
            match RegisterHotKey(Some(window), id, HOT_KEY_MODIFIERS(key.mods) | MOD_NOREPEAT, key.code) {
                Ok(()) => s.registered.push((id, *action)),
                Err(_) => {
                    replay_core::log!("{} is held by another program.", replay_core::config::key_name(*key));
                    busy.push(*action);
                }
            }
        }
        busy
    }
}

fn about(window: HWND, s: &State) -> NOTIFYICONDATAW {
    let mut n = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: TRAY,
        hIcon: s.icon,
        ..Default::default()
    };
    for (to, from) in n.szTip.iter_mut().take(127).zip(s.text.encode_utf16()) {
        *to = from;
    }
    n
}

unsafe fn show(window: HWND, s: &mut State) {
    unsafe {
        let n = about(window, s);
        // Right after logging in the taskbar may not be there yet. `TaskbarCreated` comes later then.
        if !s.shown || !Shell_NotifyIconW(NIM_MODIFY, &n).as_bool() {
            s.shown = Shell_NotifyIconW(NIM_ADD, &n).as_bool();
        }
    }
}

unsafe fn menu(window: HWND) {
    let Some((handle, open, light)) = STATE.with_borrow(|s| s.as_ref().map(|s| (s.handle.clone(), s.open, s.light))) else { return };
    unsafe {
        let Ok(m) = CreatePopupMenu() else { return };
        let add = |id: usize, text: &str, on: bool| {
            let _ = AppendMenuW(m, if on { MF_STRING } else { MF_STRING | MF_GRAYED }, id, &HSTRING::from(text));
        };
        let line = || {
            let _ = AppendMenuW(m, MF_SEPARATOR, 0, PCWSTR::null());
        };
        let films = matches!(light, Light::Replay | Light::Recording);
        add(1, tr("Открыть RePlay", "Open RePlay"), true);
        add(2, tr("Папка с клипами", "Clips folder"), true);
        line();
        add(3, tr("Сохранить повтор", "Save replay"), films);
        add(4, if light == Light::Recording { tr("Остановить запись", "Stop recording") } else { tr("Начать запись", "Start recording") }, true);
        add(5, tr("Скриншот области", "Screenshot of a part"), true);
        line();
        add(6, if light == Light::Off { tr("Включить повтор", "Turn replay on") } else { tr("Выключить повтор", "Turn replay off") }, true);
        line();
        add(7, tr("Выход", "Quit"), true);
        let _ = SetMenuDefaultItem(m, 1, 0);
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        // Without this the menu stays open when somebody clicks next to it.
        let _ = SetForegroundWindow(window);
        let chosen = TrackPopupMenu(m, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, p.x, p.y, None, window, None).0;
        let _ = DestroyMenu(m);
        let ask = |c| {
            let h = handle.clone();
            // The answer may take a moment, and this thread has to go on handling messages.
            std::thread::spawn(move || h.ask(c));
        };
        match chosen {
            1 => open(&[]),
            2 => open(&["--folder".into()]),
            3 => ask(Command::Save { seconds: None, title: None }),
            4 => ask(Command::Record),
            5 => ask(Command::Shot { region: true }),
            6 => ask(Command::Replay),
            7 => handle.tell(Act::Quit),
            _ => {}
        }
    }
}

/// The ring with a triangle. Drawn by hand, because 16 pixels deserve it.
pub fn icon_pixels(light: Light, size: i32) -> Vec<u8> {
    let (colour, inner) = match light {
        Light::Off => (0x8F8E8A, 0x8F8E8A),
        Light::Waiting => (0x8F8E8A, 0xF5A524),
        Light::Replay => (0xF5A524, 0xF5A524),
        Light::Recording | Light::Trouble => (0xE5484D, 0xE5484D),
    };
    const FINE: i32 = 6;
    let mut out = vec![0u8; (size * size * 4) as usize];
    let s = size as f32;
    for y in 0..size {
        for x in 0..size {
            let (mut ring, mut core) = (0, 0);
            for sy in 0..FINE {
                for sx in 0..FINE {
                    let px = ((x as f32 + (sx as f32 + 0.5) / FINE as f32) / s - 0.5) * 2.0;
                    let py = ((y as f32 + (sy as f32 + 0.5) / FINE as f32) / s - 0.5) * 2.0;
                    let r = px.hypot(py);
                    // Open at the top right, like a buffer that goes round and round.
                    let angle = py.atan2(px).to_degrees();
                    let gap = (-62.0..-28.0).contains(&angle);
                    if (0.72..=0.98).contains(&r) && !gap {
                        ring += 1;
                    }
                    let inside = match light {
                        Light::Recording => r < 0.42,
                        Light::Trouble => px.abs() < 0.1 && (-0.45..0.15).contains(&py) || px.abs() < 0.1 && (0.28..0.46).contains(&py),
                        _ => px > -0.26 && py.abs() < (0.46 - px) * 0.62,
                    };
                    if inside {
                        core += 1;
                    }
                }
            }
            let total = (FINE * FINE) as f32;
            let (a, b) = (ring as f32 / total, core as f32 / total);
            let alpha = (a + b).min(1.0);
            if alpha > 0.0 {
                let p = &mut out[((y * size + x) * 4) as usize..][..4];
                for (n, shift) in [(0, 0), (1, 8), (2, 16)] {
                    let mix = ((colour >> shift & 255) as f32 * a + (inner >> shift & 255) as f32 * b) / (a + b);
                    p[n] = mix as u8;
                }
                p[3] = (alpha * 255.0) as u8;
            }
        }
    }
    out
}

unsafe fn draw_icon(light: Light, size: i32) -> Result<HICON> {
    unsafe {
        let pixels = icon_pixels(light, size);
        let colour = CreateBitmap(size, size, 1, 32, Some(pixels.as_ptr() as _));
        let mask = CreateBitmap(size, size, 1, 1, Some(vec![0u8; (size * size) as usize].as_ptr() as _));
        let icon = CreateIconIndirect(&ICONINFO { fIcon: true.into(), xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: colour });
        let _ = DeleteObject(colour.into());
        let _ = DeleteObject(mask.into());
        icon
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_look() {
        let lights = [Light::Off, Light::Waiting, Light::Replay, Light::Recording, Light::Trouble];
        let (size, mut rows) = (64, vec![0u8; 0]);
        for l in lights {
            let p = icon_pixels(l, size);
            assert!(p.chunks_exact(4).filter(|p| p[3] > 128).count() > 800, "{l:?}");
            // On the dark colour of a taskbar.
            rows.extend(p.chunks_exact(4).flat_map(|p| [0, 1, 2, 3].map(|n| if n == 3 { 255 } else { ((p[n] as u32 * p[3] as u32 + 32 * (255 - p[3] as u32)) / 255) as u8 })));
        }
        if let Some(to) = std::env::var_os("REPLAY_LOOKS") {
            crate::picture::save(&std::path::Path::new(&to).join("icons.png"), size as u32, size as u32 * 5, &mut rows).unwrap();
        }
    }
}
