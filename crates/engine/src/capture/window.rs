//! A window choice is scoped to one concrete window/process instance.
//! A matching title, filename, or a recycled PID is insufficient.
use replay_core::config::WindowId;
use windows::Win32::{
    Foundation::{CloseHandle, FILETIME, HWND},
    System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    UI::WindowsAndMessaging::*,
};

pub fn identify(h: HWND) -> Option<WindowId> {
    unsafe {
        if h.is_invalid() || !IsWindow(Some(h)).as_bool() || h == GetShellWindow() || h == GetDesktopWindow() || GetAncestor(h, GA_ROOT) != h {
            return None;
        }
        let mut process = 0;
        let thread = GetWindowThreadProcessId(h, Some(&mut process));
        let class = GetClassLongW(h, GCW_ATOM);
        if thread == 0 || process == 0 || class == 0 {
            return None;
        }
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process).ok()?;
        let mut times = [FILETIME::default(); 4];
        let [created, exit, kernel, user] = &mut times;
        let ok = GetProcessTimes(p, created, exit, kernel, user);
        let _ = CloseHandle(p);
        ok.ok()?;
        let created = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
        let mut again = 0;
        if GetWindowThreadProcessId(h, Some(&mut again)) != thread || process != again {
            return None;
        }
        Some(WindowId { handle: h.0 as isize, process, thread, created, class })
    }
}

pub fn resolve(id: WindowId) -> Option<HWND> {
    let h = HWND(id.handle as _);
    (identify(h) == Some(id)).then_some(h)
}

pub fn size(id: WindowId) -> Option<(u32, u32)> {
    let _pixels = crate::gpu::physical_pixels();
    let h = resolve(id)?;
    let mut rect = windows::Win32::Foundation::RECT::default();
    unsafe {
        GetClientRect(h, &mut rect).ok()?;
    }
    (rect.right > 0 && rect.bottom > 0).then_some((rect.right as u32, rect.bottom as u32))
}

/// For an explicit picker only. Exclude the desktop behind icons and the
/// shell panels. Don't persist a title, which might contain private text.
pub fn selectable(h: HWND) -> bool {
    unsafe {
        if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() || GetAncestor(h, GA_ROOT) != h {
            return false;
        }
        let mut class = [0u16; 128];
        let n = GetClassNameW(h, &mut class) as usize;
        let name = String::from_utf16_lossy(&class[..n]);
        !matches!(
            name.as_str(),
            "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "#32768" | "RePlayWindow" | "RePlayRegion" | "RePlayVideoSource"
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::{Win32::Foundation::HINSTANCE, core::w};

    #[test]
    fn a_departed_window_cannot_match_another_process() {
        unsafe {
            let hwnd =
                CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!("Synthetic"), WS_POPUP, 0, 0, 320, 200, None, None, Some(HINSTANCE::default()), None)
                    .unwrap();
            let key = identify(hwnd).unwrap();
            assert_eq!(resolve(key), Some(hwnd));
            assert!(resolve(WindowId { process: key.process.wrapping_add(1), ..key }).is_none());
            assert!(resolve(WindowId { created: key.created + 1, ..key }).is_none());
            assert!(resolve(WindowId { class: key.class + 1, ..key }).is_none());
            assert!(!selectable(hwnd));
            DestroyWindow(hwnd).unwrap();
            assert!(resolve(key).is_none());
        }
    }
}
