//! Resolve a request at the instant its timer expires. A changed display
//! configuration invalidates a saved selection, never widens the capture.
use super::{Shot, take};
use crate::{capture::Wanted, gpu, picture};
use replay_core::{
    ipc::{Selection, ShotMode},
    tr,
};
use windows::Win32::{Foundation::*, Graphics::Gdi::*, UI::WindowsAndMessaging::*};

impl Shot {
    pub fn part(&self, (x, y, w, h): (u32, u32, u32, u32)) -> Option<Self> {
        let region = Selection { origin: (0, 0), size: (self.width, self.height), area: (x, y, w, h) };
        if !region.valid() {
            return None;
        }
        let mut pixels = Vec::with_capacity(w as usize * h as usize * 4);
        for row in y..y + h {
            let start = ((row * self.width + x) * 4) as usize;
            pixels.extend_from_slice(&self.pixels[start..start + w as usize * 4]);
        }
        Some(Self { width: w, height: h, pixels })
    }
}

fn geometry(monitor: HMONITOR) -> Result<RECT, String> {
    gpu::info(monitor).map(|i| i.0).ok_or_else(changed)
}
fn changed() -> String {
    tr("Мониторы изменились. Выделите область заново.", "Display layout changed. Select the region again.").into()
}

pub(super) fn selected(s: &Selection) -> Result<HMONITOR, String> {
    if !s.valid() {
        return Err(changed());
    }
    let monitor = unsafe { MonitorFromPoint(POINT { x: s.origin.0, y: s.origin.1 }, MONITOR_DEFAULTTONULL) };
    let r = geometry(monitor)?;
    if s.origin != (r.left, r.top) || s.size != ((r.right - r.left) as u32, (r.bottom - r.top) as u32) {
        return Err(changed());
    }
    Ok(monitor)
}

type Busy<'a> = Option<(&'a [Wanted], &'a std::path::Path)>;

fn snapshot(wanted: Wanted, cursor: bool, active: Busy<'_>) -> Result<Shot, String> {
    if !matches!(wanted, Wanted::Window(_))
        && let Some((monitor, exe)) = active
        && monitor.iter().any(|busy| busy.monitor() == wanted.monitor())
    {
        return super::separate::request(exe, wanted, cursor);
    }
    take(wanted, cursor).map_err(|e| e.message())
}

pub fn again(s: &Selection, cursor: bool) -> Result<Shot, String> {
    again_on(s, cursor, None)
}
fn again_on(s: &Selection, cursor: bool, active: Busy<'_>) -> Result<Shot, String> {
    let _coordinates = gpu::physical_pixels();
    let monitor = selected(s)?;
    let full = snapshot(Wanted::Screen(monitor), cursor, active)?;
    if (full.width, full.height) != s.size || selected(s)? != monitor {
        return Err(changed());
    }
    full.part(s.area).ok_or_else(changed)
}

fn all(cursor: bool, active: Busy<'_>) -> Result<(Shot, (i32, i32)), String> {
    let screens = gpu::monitors();
    let layout = screens.iter().map(|m| geometry(*m)).collect::<Result<Vec<_>, _>>()?;
    let (mut bounds, tail) = layout.split_first().map(|(r, t)| (*r, t)).ok_or_else(changed)?;
    for r in tail {
        bounds.left = bounds.left.min(r.left);
        bounds.top = bounds.top.min(r.top);
        bounds.right = bounds.right.max(r.right);
        bounds.bottom = bounds.bottom.max(r.bottom);
    }
    let (width, height) = ((bounds.right - bounds.left) as u32, (bounds.bottom - bounds.top) as u32);
    if !picture::valid_size(width, height) {
        return Err(tr("Общий снимок слишком большой. Выберите один монитор.", "Combined image too large. Capture a single monitor.").into());
    }
    let mut pixels = vec![0; width as usize * height as usize * 4];
    for p in pixels.chunks_exact_mut(4) {
        p[3] = 255;
    }
    let mut pointer = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pointer);
    }
    let current = unsafe { MonitorFromPoint(pointer, MONITOR_DEFAULTTONULL) };
    for (monitor, r) in screens.into_iter().zip(layout) {
        let s = snapshot(Wanted::Screen(monitor), cursor && current == monitor, active)?;
        if s.width != (r.right - r.left) as u32 || s.height != (r.bottom - r.top) as u32 || geometry(monitor)? != r {
            return Err(changed());
        }
        let (x, y) = ((r.left - bounds.left) as usize, (r.top - bounds.top) as usize);
        for (j, row) in s.pixels.chunks_exact(s.width as usize * 4).enumerate() {
            let start = ((j + y) * width as usize + x) * 4;
            pixels[start..start + row.len()].copy_from_slice(row);
        }
    }
    Ok((Shot { width, height, pixels }, (bounds.left, bounds.top)))
}

pub fn is_region(mode: ShotMode) -> bool {
    matches!(mode, ShotMode::Area | ShotMode::Markup | ShotMode::Text | ShotMode::Pin | ShotMode::Scroll | ShotMode::Gif | ShotMode::Ruler | ShotMode::Colour)
}

pub fn capture(mode: ShotMode, game: Option<Wanted>, previous: Option<Selection>, cursor: bool) -> Result<(Shot, (i32, i32)), String> {
    capture_on(mode, game, previous, cursor, None)
}

pub(crate) fn capture_on(
    mode: ShotMode,
    game: Option<Wanted>,
    previous: Option<Selection>,
    cursor: bool,
    active: Busy<'_>,
) -> Result<(Shot, (i32, i32)), String> {
    let _coordinates = gpu::physical_pixels();
    if mode == ShotMode::All {
        return all(cursor, active);
    }
    if mode == ShotMode::Again {
        let s = previous.ok_or_else(|| tr("Сначала выделите область", "Select a region first").to_owned())?;
        return Ok((again_on(&s, cursor, active)?, s.origin));
    }
    let front = unsafe { GetForegroundWindow() };
    let wanted = if is_region(mode) {
        let mut p = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut p);
            Wanted::Screen(MonitorFromPoint(p, MONITOR_DEFAULTTOPRIMARY))
        }
    } else if mode == ShotMode::Window {
        if front.is_invalid() || !unsafe { IsWindowVisible(front) }.as_bool() || unsafe { IsIconic(front) }.as_bool() {
            return Err(tr("Нет доступного активного окна", "No visible active window").into());
        }
        Wanted::Window(front)
    } else if let Some(game) = game {
        game
    } else {
        Wanted::Screen(if front.is_invalid() { gpu::main_monitor() } else { Wanted::Window(front).monitor() })
    };
    let r = geometry(wanted.monitor())?;
    let s = snapshot(wanted, cursor && !is_region(mode), active)?;
    if matches!(wanted, Wanted::Screen(_))
        && (s.width != (r.right - r.left) as u32 || s.height != (r.bottom - r.top) as u32 || geometry(wanted.monitor())? != r)
    {
        return Err(changed());
    }
    Ok((s, (r.left, r.top)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_invalid_region_never_yields_the_full_screen() {
        let s = Shot { pixels: vec![1; 100 * 80 * 4], width: 100, height: 80 };
        for r in [(90, 60, 20, 10), (1, 0, 0, 20), (u32::MAX, 1, 3, 5), (0, 0, 10, u32::MAX)] {
            assert!(s.part(r).is_none());
        }
        assert_eq!(s.part((95, 74, 5, 6)).unwrap().pixels.len(), 5 * 6 * 4);
    }
    #[test]
    #[ignore = "Brief, real display capture. Nothing written to disk."]
    fn virtual_desktop_and_repeat() {
        let _coordinates = gpu::physical_pixels();
        let (output, origin) = all(false, None).unwrap();
        let monitors = gpu::monitors();
        println!("{} screens at {:?}: {} x {}", monitors.len(), origin, output.width, output.height);
        for m in monitors {
            let r = geometry(m).unwrap();
            let selection = Selection { origin: (r.left, r.top), size: ((r.right - r.left) as u32, (r.bottom - r.top) as u32), area: (24, 24, 168, 108) };
            let shot = again(&selection, false).unwrap();
            assert_eq!((shot.width, shot.height), (168, 108));
            let invalid = Selection { size: (1, 1), ..selection };
            assert!(again(&invalid, false).is_err());
        }
    }
}
