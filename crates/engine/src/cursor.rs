//! Capture the pointer without asking the desktop compositor to render it.
//! No hooks or changes to the actual Windows cursor. Only a new shape needs GDI.
use crate::capture::Wanted;
use crate::gpu::{self, Gpu, Look, Pointer};
use replay_core::SECOND;
use replay_core::guide::{LEFT, Point, RIGHT};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Error, Result};

/// Only created in the opt-in tutorial mode. Sample two mouse buttons on
/// the frame clock. No low-level hook and no background input listener.
pub struct Guide {
    target: Wanted,
    origin: POINT,
    size: (u32, u32),
    stretch: bool,
}

impl Guide {
    pub fn new(target: Wanted, size: (u32, u32), stretch: bool) -> Self {
        let origin = gpu::info(target.monitor()).map_or(POINT::default(), |(r, _, _)| POINT { x: r.left, y: r.top });
        Self { target, origin, size, stretch }
    }

    pub fn sample(&self, look: &Look) -> Point {
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
        let Some((info, origin)) = location(self.target, self.origin, look) else { return Point::HIDDEN };
        let (l, t, w, h) = look.part;
        let (x, y) = (info.ptScreenPos.x - origin.x - l, info.ptScreenPos.y - origin.y - t);
        if x < 0 || y < 0 || x as u32 >= w || y as u32 >= h {
            return Point::HIDDEN;
        }
        let area = if self.stretch { [0., 0., self.size.0 as f32, self.size.1 as f32] } else { gpu::fit((w, h), self.size) };
        let a = (area[0] + x as f32 / w as f32 * area[2]) / self.size.0 as f32;
        let b = (area[1] + y as f32 / h as f32 * area[3]) / self.size.1 as f32;
        let mut buttons = 0;
        unsafe {
            if GetAsyncKeyState(VK_LBUTTON.0 as i32) < 0 {
                buttons |= LEFT;
            }
            if GetAsyncKeyState(VK_RBUTTON.0 as i32) < 0 {
                buttons |= RIGHT;
            }
        }
        Point::at(a, b, buttons)
    }
}

fn location(target: Wanted, mut origin: POINT, look: &Look) -> Option<(CURSORINFO, POINT)> {
    let mut info = CURSORINFO { cbSize: size_of::<CURSORINFO>() as u32, ..Default::default() };
    unsafe { GetCursorInfo(&mut info) }.ok()?;
    if info.flags != CURSOR_SHOWING || info.hCursor.is_invalid() {
        return None;
    }
    if let Wanted::Window(window) = target {
        // Do not expose pointer movements over an unrelated overlapping window.
        unsafe {
            if GetAncestor(WindowFromPoint(info.ptScreenPos), GA_ROOT) != window || IsIconic(window).as_bool() {
                return None;
            }
            origin = POINT::default();
            if !ClientToScreen(window, &mut origin).as_bool() {
                return None;
            }
        }
        origin.x -= look.part.0;
        origin.y -= look.part.1;
    }
    Some((info, origin))
}

pub struct Overlay {
    gpu: Gpu,
    target: Wanted,
    origin: POINT,
    icon: Option<(isize, Pointer, POINT)>,
    at: Option<(i32, i32)>,
    pub due: i64,
    period: i64,
}

impl Overlay {
    pub fn new(gpu: &Gpu, target: Wanted, fps: f64) -> Self {
        let origin = gpu::info(target.monitor()).map_or(POINT::default(), |(r, _, _)| POINT { x: r.left, y: r.top });
        Self { gpu: gpu.clone(), target, origin, icon: None, at: None, due: 0, period: (SECOND as f64 / fps.clamp(1.0, 240.0)) as i64 }
    }

    pub fn current(&self) -> Option<(&Pointer, (i32, i32))> {
        Some((&self.icon.as_ref()?.1, self.at?))
    }

    /// Sample at most once per output frame, including when the desktop is static.
    pub fn update(&mut self, now: i64, look: &Look) -> bool {
        if now < self.due {
            return false;
        }
        self.due = next_sample(self.due, now, self.period);
        let previous = (self.at, self.icon.as_ref().map(|s| s.0));
        self.at = self.position(look);
        previous != (self.at, self.icon.as_ref().map(|s| s.0))
    }

    fn position(&mut self, look: &Look) -> Option<(i32, i32)> {
        let (info, origin) = location(self.target, self.origin, look)?;
        let pos = info.ptScreenPos;
        let id = info.hCursor.0 as isize;
        if self.icon.as_ref().is_none_or(|s| s.0 != id) {
            let (texture, hot) = icon(&self.gpu, HICON(info.hCursor.0)).ok()?;
            self.icon = Some((id, texture, hot));
        }
        let (_, shape, hot) = self.icon.as_ref()?;
        visible((pos.x - origin.x - hot.x, pos.y - origin.y - hot.y), shape.size, look.part)
    }
}

// Retain the original sample grid. Scheduling from 'now' on every frame
// accumulates wake-up latency and regularly misses every other refresh.
fn next_sample(due: i64, now: i64, period: i64) -> i64 {
    if due == 0 { now + period } else { now + period - (now - due).rem_euclid(period) }
}

fn visible((x, y): (i32, i32), (w, h): (u32, u32), (l, t, width, height): (i32, i32, u32, u32)) -> Option<(i32, i32)> {
    (x + w as i32 > l && y + h as i32 > t && x < l + width as i32 && y < t + height as i32).then_some((x, y))
}

struct Bitmap(HBITMAP);
impl Drop for Bitmap {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DeleteObject(self.0.into());
            }
        }
    }
}

fn icon(gpu: &Gpu, handle: HICON) -> Result<(Pointer, POINT)> {
    unsafe {
        let mut about = ICONINFO::default();
        GetIconInfo(handle, &mut about)?;
        let (mask, colour) = (Bitmap(about.hbmMask), Bitmap(about.hbmColor));
        let mono = colour.0.is_invalid();
        let mut bm = BITMAP::default();
        let image = if mono { mask.0 } else { colour.0 };
        if GetObjectW(image.into(), size_of::<BITMAP>() as i32, Some((&mut bm as *mut BITMAP).cast())) == 0 {
            return Err(Error::from(E_FAIL));
        }
        let (w, h) = (bm.bmWidth, bm.bmHeight / if mono { 2 } else { 1 });
        if !(1..=512).contains(&w) || !(1..=512).contains(&h) {
            return Err(Error::from(E_INVALIDARG));
        }
        let desc = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as _,
                biWidth: w,
                biHeight: -2 * h,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut raw = std::ptr::null_mut();
        let dib = Bitmap(CreateDIBSection(None, &desc, DIB_RGB_COLORS, &mut raw, None, 0)?);
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() || raw.is_null() {
            return Err(Error::from(E_FAIL));
        }
        let old = SelectObject(dc, dib.0.into());
        let count = (w * h) as usize;
        let data = raw.cast::<u8>();
        data.write_bytes(0, count * 4);
        data.add(count * 4).write_bytes(255, count * 4);
        let draw = DrawIconEx(dc, 0, 0, handle, w, h, 0, None, DI_NORMAL).and_then(|_| DrawIconEx(dc, 0, h, handle, w, h, 0, None, DI_NORMAL));
        let _ = GdiFlush();
        SelectObject(dc, old);
        let _ = DeleteDC(dc);
        draw?;
        let bytes = std::slice::from_raw_parts(data, count * 8);
        let (rgba, xor) = layers(bytes);
        let (w, h) = (w as u32, h as u32);
        let shape = gpu.filled(w, h, DXGI_FORMAT_B8G8R8A8_UNORM, w * 4, &rgba)?;
        let flip = gpu.filled(w, h, DXGI_FORMAT_R8_UNORM, w, &xor)?;
        let pointer = Pointer { shape: gpu.view(&shape)?, flip: gpu.view(&flip)?, size: (w, h) };
        Ok((pointer, POINT { x: about.xHotspot as i32, y: about.yHotspot as i32 }))
    }
}

// Black and white backgrounds give the premultiplied colour and the amount of
// background that passes through. An inverted mask has a negative difference.
fn layers(bytes: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let (dark, light) = bytes.split_at(bytes.len() / 2);
    let mut shape = Vec::with_capacity(dark.len());
    let mut flip = Vec::with_capacity(dark.len() / 4);
    for (a, b) in dark.chunks_exact(4).zip(light.chunks_exact(4)) {
        let pass = b[1] as i16 - a[1] as i16;
        if pass < 0 {
            shape.extend_from_slice(&[0; 4]);
            flip.push(255);
        } else {
            shape.extend_from_slice(&[a[0], a[1], a[2], 255 - pass as u8]);
            flip.push(0);
        }
    }
    (shape, flip)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sample_clock_does_not_drift_or_spin_after_sleep() {
        let frame = SECOND / 60;
        let mut due = next_sample(0, 100, frame);
        for i in 1..=60_000 {
            assert_eq!(due, 100 + i * frame);
            due = next_sample(due, due + 7_500, frame);
        }
        let later = due + 20 * SECOND;
        let wake = next_sample(due, later, frame);
        assert!(wake > later && wake <= later + frame);
        assert_eq!((wake - 100) % frame, 0);
    }

    #[test]
    fn transparent_opaque_translucent_and_xor() {
        let (colours, flip) =
            layers(&[0, 0, 0, 0, 10, 20, 30, 0, 20, 50, 80, 0, 255, 255, 255, 0, 255, 255, 255, 0, 10, 20, 30, 0, 147, 177, 207, 0, 0, 0, 0, 0]);
        assert_eq!(flip, [0, 0, 0, 255]);
        assert_eq!(colours, [0, 0, 0, 0, 10, 20, 30, 255, 20, 50, 80, 128, 0, 0, 0, 0]);
    }
    #[test]
    fn partially_visible_and_cropped_pointers() {
        assert_eq!(visible((-7, 8), (16, 16), (0, 0, 100, 80)), Some((-7, 8)));
        assert_eq!(visible((-16, 8), (16, 16), (0, 0, 100, 80)), None);
        assert_eq!(visible((12, 8), (16, 16), (4, 24, 100, 80)), None);
        assert_eq!(visible((104, 20), (16, 16), (4, 24, 100, 80)), None);
    }
    #[test]
    fn system_arrow_is_a_real_texture() {
        let gpu = Gpu::on(None).unwrap();
        let arrow = unsafe { LoadCursorW(None, IDC_ARROW).unwrap() };
        let (ptr, hot) = icon(&gpu, HICON(arrow.0)).unwrap();
        assert!(ptr.size.0 >= 8 && ptr.size.1 >= 8);
        assert!(hot.x < ptr.size.0 as i32 && hot.y < ptr.size.1 as i32);
    }
}
