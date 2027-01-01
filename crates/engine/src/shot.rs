//! Screenshots: one picture of a screen, in the right colours even when the screen is HDR.

use crate::capture::{Got, Options, Signal, Source, Wanted};
use crate::gpu::{Converter, Gpu, now};
use crate::picture;
use replay_core::config::{Config, Method, ShotFormat};
use replay_core::{SECOND, files};
use std::path::PathBuf;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::core::{Error, Result};

pub struct Shot {
    pub width: u32,
    pub height: u32,
    /// BGRA.
    pub pixels: Vec<u8>,
}

pub fn take(wanted: Wanted, cursor: bool) -> Result<Shot> {
    by_card(wanted, cursor).or_else(|e| {
        replay_core::log!("Screenshot: {} ({:#010x})", e.message(), e.code().0);
        // A window-only shot must never fall back to the surrounding desktop.
        match wanted { Wanted::Screen(_) => by_gdi(wanted), Wanted::Window(_) => Err(e) }
    })
}

fn by_card(wanted: Wanted, cursor: bool) -> Result<Shot> {
    let gpu = Gpu::open(wanted.monitor())?;
    let options = Options { method: Method::Auto, cursor, fps: 1000.0, hdr: true };
    let mut source = Source::open(&gpu, wanted, &options)?;
    let stop = Signal::new(true)?;
    let end = now() + 2 * SECOND;
    while now() < end {
        match source.wait(0, now() + SECOND / 5, &stop)? {
            Got::New(_) => {
                let Some(t) = source.picture().cloned() else { continue };
                let look = source.look();
                let size = (look.part.2, look.part.3);
                let mut c = Converter::new(&gpu, size, true, false, false, true)?;
                let out = c.plain(&t, &look, source.pointer())?;
                return Ok(Shot { width: size.0, height: size.1, pixels: gpu.read(&out, 4)? });
            }
            Got::Nothing => {}
            Got::Changed => break,
        }
    }
    Err(Error::from(ERROR_TIMEOUT))
}

/// The oldest way. Sees no protected and no exclusive full screen pictures, but works everywhere.
fn by_gdi(wanted: Wanted) -> Result<Shot> {
    unsafe {
        let (r, _, _) = crate::gpu::info(wanted.monitor()).ok_or(Error::from(E_INVALIDARG))?;
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(dc, bitmap.into());
        let copied = BitBlt(dc, 0, 0, w, h, Some(screen), r.left, r.top, SRCCOPY | CAPTUREBLT);
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        let mut about = BITMAPINFO::default();
        about.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() };
        SelectObject(dc, old);
        let rows = GetDIBits(dc, bitmap, 0, h as u32, Some(pixels.as_mut_ptr() as _), &mut about, DIB_RGB_COLORS);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(dc);
        ReleaseDC(None, screen);
        copied?;
        if rows != h { return Err(Error::from(E_FAIL)); }
        for pixel in pixels.chunks_exact_mut(4) { pixel[3]=255; }
        Ok(Shot { width: w as u32, height: h as u32, pixels })
    }
}

/// Saves and copies it, as the settings say. Returns the file.
pub fn keep(s: &mut Shot, c: &Config, title: &str) -> std::io::Result<Option<PathBuf>> {
    let mut path = None;
    if c.shots.save || !c.shots.clipboard {
        let folder = if c.output.by_game { c.output.folder.join(files::clean(title)) } else { c.output.folder.clone() };
        let extension = if c.shots.format == ShotFormat::Jpg { "jpg" } else { "png" };
        let p = files::new_path(&folder, title, extension)?;
        let pending=files::Pending::new(&p)?;
        picture::save(pending.path(), s.width, s.height, &mut s.pixels).map_err(|e| std::io::Error::other(e.message()))?;
        pending.publish()?;
        path = Some(p);
    }
    if c.shots.clipboard {
        picture::copy_picture(s.width, s.height, &mut s.pixels).map_err(|e| std::io::Error::other(e.message()))?;
    }
    Ok(path)
}

/// A raw picture for the window that chooses a part of it. Writing a PNG of a 4K screen would take too long.
pub fn write_raw(s: &Shot, origin: (i32, i32), path: &std::path::Path) -> std::io::Result<()> {
    use std::io::Write;
    std::fs::create_dir_all(path.parent().unwrap())?;
    let mut f = std::fs::File::create(path)?;
    for n in [s.width as i32, s.height as i32, origin.0, origin.1] {
        f.write_all(&n.to_le_bytes())?;
    }
    f.write_all(&s.pixels)
}

pub fn read_raw(path: &std::path::Path) -> std::io::Result<(Shot, (i32, i32))> {
    let data = std::fs::read(path)?;
    let number = |n: usize| data.get(n * 4..n * 4 + 4).map(|b| i32::from_le_bytes(b.try_into().unwrap())).ok_or(std::io::ErrorKind::InvalidData);
    let (width, height) = (number(0)? as u32, number(1)? as u32);
    if data.len() != 16 + width as usize * height as usize * 4 {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    Ok((Shot { width, height, pixels: data[16..].to_vec() }, (number(2)?, number(3)?)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::main_monitor;

    #[test]
    fn both_ways_see_the_same_screen() {
        let begin = std::time::Instant::now();
        let a = by_card(Wanted::Screen(main_monitor()), false).unwrap();
        println!("  > {}x{} in {:?}", a.width, a.height, begin.elapsed());
        let b = by_gdi(Wanted::Screen(main_monitor())).unwrap();
        assert_eq!(a.pixels.len(), b.pixels.len());
        let path = std::env::temp_dir().join(format!("replay-shot-{}.raw", std::process::id()));
        write_raw(&a, (-5, 7), &path).unwrap();
        let (back, origin) = read_raw(&path).unwrap();
        assert_eq!((back.width, origin, back.pixels == a.pixels), (a.width, (-5, 7), true));
        std::fs::remove_file(path).unwrap();
    }
}
