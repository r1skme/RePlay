//! Capture the pointer without asking the desktop compositor to render it.
//! No hooks or changes to the actual Windows cursor. Only a new shape needs GDI.
use crate::capture::Wanted;
use crate::gpu::{self, Gpu, Look, Pointer};
use replay_core::SECOND;
use replay_core::guide::{LEFT, Point, RIGHT, Trace};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Error, Result};

/// Bounded samples between pictures. Only the tutorial mode wakes the
/// capture timer for these. Button and visibility edges have priority over
/// movement. Drain only after queue admission so a dropped video frame
/// does not automatically lose a short click.
#[derive(Default)]
struct Readings {
    queue: std::collections::VecDeque<(i64, Point)>,
    sent: Point,
    due: i64,
    change: i64,
}
impl Readings {
    const PERIOD: i64 = SECOND / 200;
    const MS: i64 = SECOND / 1000;
    fn observe(&mut self, time: i64, p: Point) {
        let changed = self.queue.back().map_or(self.sent, |&(_, last)| last) != p;
        if changed || self.change == 0 {
            self.change = time;
        }
        // Ease off after a quiet half second. Still fast enough to
        // observe a ten-millisecond press without polling the whole desktop.
        let period = if time - self.change >= SECOND / 2 { SECOND / 125 } else { Self::PERIOD };
        self.due = next_sample(self.due, time, period);
        if !changed {
            return;
        }
        if self.queue.len() >= 64 {
            self.queue.pop_front();
        }
        self.queue.push_back((time, p));
    }
    fn trace(&self, at: i64) -> Trace {
        let n = self.queue.partition_point(|(t, _)| *t <= at);
        if n == 0 {
            return self.sent.into();
        }
        let mut data = Trace::from(self.queue[n - 1].1);
        let mut keep = [0usize; Trace::MAX];
        let mut used = 0usize;
        let mut old = self.sent;
        for (i, &(t, p)) in self.queue.iter().take(n).enumerate() {
            if !old.same_state(p) && used < Trace::MAX && at - t <= SECOND {
                keep[used] = i;
                used += 1;
            }
            old = p;
        }
        // Bisect the largest unsampled span. Useful when 15 FPS video
        // contains both continuous motion and a click in the same frame.
        while used < Trace::MAX && used < n {
            let mut start = 0;
            let mut best = (0, 0);
            for end in keep[..used].iter().copied().chain(std::iter::once(n)) {
                if end > start && end - start > best.1 {
                    best = (start, end - start);
                }
                start = end + 1;
            }
            if best.1 == 0 {
                break;
            }
            keep[used] = best.0 + (best.1 - 1) / 2;
            used += 1;
            keep[..used].sort_unstable();
        }
        for &i in &keep[..used] {
            let (t, p) = self.queue[i];
            let ms = (at - t + Self::MS / 2) / Self::MS;
            if (1..=1000).contains(&ms) {
                data.add(ms as u16, p);
            }
        }
        data
    }
    fn sent(&mut self, at: i64) {
        while self.queue.front().is_some_and(|(t, _)| *t <= at) {
            self.sent = self.queue.pop_front().unwrap().1;
        }
    }
}

/// Only created during tutorial capture. No hook or input listener.
pub struct Guide {
    readings: Readings,
    target: Wanted,
    origin: POINT,
    size: (u32, u32),
    stretch: bool,
}

impl Guide {
    pub fn new(target: Wanted, size: (u32, u32), stretch: bool) -> Self {
        let origin = gpu::info(target.monitor()).map_or(POINT::default(), |(r, _, _)| POINT { x: r.left, y: r.top });
        Self { readings: Readings::default(), target, origin, size, stretch }
    }

    pub fn discard_samples(&mut self) {
        self.readings = Readings::default();
    }
    pub fn deadline(&mut self, look: &Look, now: i64, enabled: bool, frame: i64) -> i64 {
        if !enabled {
            if self.readings.due != 0 {
                self.readings = Readings::default();
            }
            return frame;
        }
        if now >= self.readings.due {
            let p = self.sample(look);
            self.readings.observe(now, p);
        }
        frame.min(self.readings.due)
    }
    pub fn trace(&self, at: i64) -> Trace {
        self.readings.trace(at)
    }
    pub fn sent(&mut self, at: i64) {
        self.readings.sent(at)
    }

    fn sample(&self, look: &Look) -> Point {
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
    fn ten_millisecond_clicks_survive_sparse_video_motion_and_backpressure() {
        use replay_core::guide::{Track, Writer, sidecar};
        let path = std::env::temp_dir().join(format!("replay-short-click-{}.mp4", std::process::id()));
        assert!(!path.exists() && !sidecar(&path).exists());
        let _ = std::fs::File::create_new(&path).unwrap();
        let ms = Readings::MS;
        let mut readings = Readings::default();
        let mut writer = Writer::default();
        let mut slot = 0;
        // Feed input states, never send events to the real desktop.
        for t in (0..=1000).step_by(5) {
            let key = match t {
                20..=29 | 40..=49 | 475..=484 => LEFT,
                180..=189 => RIGHT,
                _ => 0,
            };
            let at = t * ms;
            readings.observe(at, Point::at(t as f32 / 1000., 0.75, key));
            let scheduled = slot * SECOND / 15;
            if scheduled <= at {
                // One output packet was dropped after the last press.
                let trace = readings.trace(scheduled);
                if slot != 8 {
                    writer.push_trace(&path, scheduled / 10, Some(trace), false);
                    readings.sent(scheduled);
                }
                slot += 1;
            }
        }
        writer.finish(0).unwrap();
        let track = Track::read(&path).unwrap();
        let clicks = track.clicks();
        assert_eq!(clicks.len(), 4, "{clicks:?}");
        for (actual, expected) in clicks.iter().zip([0.02, 0.04, 0.18, 0.475]) {
            assert!((actual.time - expected).abs() < 0.0011);
            assert!((f64::from(actual.at[0]) - expected).abs() < 0.0001);
        }
        assert!(clicks[2].right);
        for t in 0..5000 {
            readings.observe(t * ms, Point::at((t % 3) as f32 * 0.1, 0.5, 0));
        }
        assert!(readings.queue.len() <= 64);
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_file(sidecar(&path)).unwrap();
    }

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
