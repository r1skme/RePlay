//! Capture the pointer without asking the desktop compositor to render it.
//! No hooks or changes to the actual Windows cursor. Only a new shape needs GDI.
use crate::capture::Wanted;
use crate::gpu::{self, Gpu, Look, Pointer};
use replay_core::SECOND;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Error, Result};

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
        Self {
            gpu: gpu.clone(),
            target,
            origin,
            icon: None,
            at: None,
            due: 0,
            period: (SECOND as f64 / fps.clamp(1.0, 240.0)) as i64,
        }
    }

    pub fn current(&self) -> Option<(&Pointer, (i32, i32))> {
        Some((&self.icon.as_ref()?.1, self.at?))
    }

    /// Sample at most once per output frame, including when the desktop is static.
    pub fn update(&mut self, now: i64, look: &Look) -> bool {
        if now < self.due { return false; }
        self.due = now + self.period;
        let previous = (self.at, self.icon.as_ref().map(|s| s.0));
        self.at = self.position(look);
        previous != (self.at, self.icon.as_ref().map(|s| s.0))
    }

    fn position(&mut self, look: &Look) -> Option<(i32, i32)> {
        let mut info = CURSORINFO { cbSize: size_of::<CURSORINFO>() as u32, ..Default::default() };
        unsafe { GetCursorInfo(&mut info) }.ok()?;
        if info.flags != CURSOR_SHOWING || info.hCursor.is_invalid() { return None; }
        let pos = info.ptScreenPos;
        let mut origin = self.origin;
        if let Wanted::Window(window) = self.target {
            // Do not expose pointer movements over an unrelated overlapping window.
            unsafe {
                if GetAncestor(WindowFromPoint(pos), GA_ROOT) != window || IsIconic(window).as_bool() { return None; }
                origin = POINT::default();
                if !ClientToScreen(window, &mut origin).as_bool() { return None; }
            }
            origin.x -= look.part.0;
            origin.y -= look.part.1;
        }
        let id = info.hCursor.0 as isize;
        if self.icon.as_ref().is_none_or(|s| s.0 != id) {
            let (texture, hot) = icon(&self.gpu, HICON(info.hCursor.0)).ok()?;
            self.icon = Some((id, texture, hot));
        }
        let (_, shape, hot) = self.icon.as_ref()?;
        visible((pos.x - origin.x - hot.x, pos.y - origin.y - hot.y), shape.size, look.part)
    }
}

fn visible((x, y): (i32, i32), (w, h): (u32, u32), (l, t, width, height): (i32, i32, u32, u32)) -> Option<(i32, i32)> {
    (x + w as i32 > l && y + h as i32 > t && x < l + width as i32 && y < t + height as i32).then_some((x, y))
}

struct Bitmap(HBITMAP);
impl Drop for Bitmap {
    fn drop(&mut self) {
        if !self.0.is_invalid() { unsafe { let _ = DeleteObject(self.0.into()); } }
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
        if !(1..=512).contains(&w) || !(1..=512).contains(&h) { return Err(Error::from(E_INVALIDARG)); }
        let desc = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as _, biWidth: w, biHeight: -2 * h,
                biPlanes: 1, biBitCount: 32, ..Default::default() },
            ..Default::default()
        };
        let mut raw = std::ptr::null_mut();
        let dib = Bitmap(CreateDIBSection(None, &desc, DIB_RGB_COLORS, &mut raw, None, 0)?);
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() || raw.is_null() { return Err(Error::from(E_FAIL)); }
        let old = SelectObject(dc, dib.0.into());
        let count = (w * h) as usize;
        let data = raw.cast::<u8>();
        data.write_bytes(0, count * 4);
        data.add(count * 4).write_bytes(255, count * 4);
        let draw = DrawIconEx(dc, 0, 0, handle, w, h, 0, None, DI_NORMAL)
            .and_then(|_| DrawIconEx(dc, 0, h, handle, w, h, 0, None, DI_NORMAL));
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
    fn transparent_opaque_translucent_and_xor() {
        let (colours, flip) = layers(&[
            0,0,0,0, 10,20,30,0, 20,50,80,0, 255,255,255,0,
            255,255,255,0, 10,20,30,0, 147,177,207,0, 0,0,0,0,
        ]);
        assert_eq!(flip, [0,0,0,255]);
        assert_eq!(colours, [0,0,0,0, 10,20,30,255, 20,50,80,128, 0,0,0,0]);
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
