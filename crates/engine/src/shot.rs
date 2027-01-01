//! Screenshots: one picture of a screen, in the right colours even when the screen is HDR.

mod select;
pub mod separate;
pub(crate) use select::capture_on;
pub mod movie;
pub mod scroll;
pub mod stitch;
pub use select::{again, capture, is_region};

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
    let _coordinates = crate::gpu::physical_pixels();
    by_card(wanted, cursor).or_else(|e| {
        replay_core::log!("Screenshot: {} ({:#010x})", e.message(), e.code().0);
        // A window-only shot must never fall back to the surrounding desktop.
        match wanted {
            Wanted::Screen(_) => by_gdi(wanted),
            Wanted::Window(_) | Wanted::Region(..) => Err(e),
        }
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
        about.bmiHeader =
            BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() };
        SelectObject(dc, old);
        let rows = GetDIBits(dc, bitmap, 0, h as u32, Some(pixels.as_mut_ptr() as _), &mut about, DIB_RGB_COLORS);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(dc);
        ReleaseDC(None, screen);
        copied?;
        if rows != h {
            return Err(Error::from(E_FAIL));
        }
        for pixel in pixels.chunks_exact_mut(4) {
            pixel[3] = 255;
        }
        Ok(Shot { width: w as u32, height: h as u32, pixels })
    }
}

/// Saves and copies it, as the settings say. Returns the file.
pub fn keep(s: &mut Shot, c: &Config, title: &str) -> std::io::Result<Option<PathBuf>> {
    store(s, c, title, false)
}

/// The markup editor can also work on PNGs that already have an alpha
/// channel. Live captures continue using the opaque fast path.
pub fn keep_art(s: &mut Shot, c: &Config, title: &str) -> std::io::Result<Option<PathBuf>> {
    store(s, c, title, true)
}

pub fn folder(c: &Config, title: &str) -> PathBuf {
    if c.shots.subfolder {
        c.output.folder.join("Screenshots")
    } else if c.output.by_game {
        c.output.folder.join(files::clean(title))
    } else {
        c.output.folder.clone()
    }
}

fn store(s: &mut Shot, c: &Config, title: &str, alpha: bool) -> std::io::Result<Option<PathBuf>> {
    let mut path = None;
    if c.shots.save || !c.shots.clipboard {
        let folder = folder(c, title);
        let extension = if c.shots.format == ShotFormat::Jpg { "jpg" } else { "png" };
        let pending = files::Pending::automatic(&folder, title, extension)?;
        picture::save_image(pending.path(), s.width, s.height, &mut s.pixels, alpha, 94).map_err(|e| std::io::Error::other(e.message()))?;
        path = Some(pending.publish_numbered()?);
    }
    if c.shots.clipboard {
        picture::copy_picture(s.width, s.height, &mut s.pixels).map_err(|e| std::io::Error::other(e.message()))?;
    }
    Ok(path)
}

/// Pass the frozen frame to our own UI process on a private, inherited pipe.
/// Nothing is written to the screenshot folder or to disk on cancellation.
pub fn forward(mode: &str, title: &str, s: &Shot, origin: (i32, i32)) -> std::io::Result<()> {
    use std::process::{Command, Stdio};
    let mut child = Command::new(std::env::current_exe()?).args([mode, title]).stdin(Stdio::piped()).spawn()?;
    let stream = child.stdin.take().ok_or(std::io::ErrorKind::BrokenPipe)?;
    send(stream, s, origin)
}

pub fn send(mut dst: impl std::io::Write, s: &Shot, origin: (i32, i32)) -> std::io::Result<()> {
    dst.write_all(b"RPS1")?;
    for n in [s.width as i32, s.height as i32, origin.0, origin.1] {
        dst.write_all(&n.to_le_bytes())?;
    }
    dst.write_all(&s.pixels)
}

pub fn receive(mut src: impl std::io::Read) -> std::io::Result<(Shot, (i32, i32))> {
    let mut b = [0; 20];
    src.read_exact(&mut b)?;
    let n = |i: usize| i32::from_le_bytes(b[i..i + 4].try_into().unwrap());
    let (width, height) = (n(4) as u32, n(8) as u32);
    if &b[..4] != b"RPS1" || !picture::valid_size(width, height) {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let mut pixels = vec![0; width as usize * height as usize * 4];
    src.read_exact(&mut pixels)?;
    Ok((Shot { width, height, pixels }, (n(12), n(16))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::main_monitor;

    #[test]
    #[ignore = "requires explicit desktop capture permission and a local interactive session"]
    fn both_ways_see_the_same_screen() {
        let _coordinates = crate::gpu::physical_pixels();
        let begin = std::time::Instant::now();
        let a = by_card(Wanted::Screen(main_monitor()), false).unwrap();
        println!("  > {}x{} in {:?}", a.width, a.height, begin.elapsed());
        let b = by_gdi(Wanted::Screen(main_monitor())).unwrap();
        assert_eq!(a.pixels.len(), b.pixels.len());
        let mut pipe = Vec::new();
        send(&mut pipe, &a, (-5, 7)).unwrap();
        let (back, origin) = receive(&pipe[..]).unwrap();
        assert_eq!((back.width, origin, back.pixels == a.pixels), (a.width, (-5, 7), true));
    }

    #[test]
    fn rejects_short_or_impossible_frames_before_allocating() {
        let s = Shot { width: 4, height: 4, pixels: vec![0; 63] };
        let mut wire = Vec::new();
        send(&mut wire, &s, (0, 0)).unwrap();
        assert!(receive(&wire[..]).is_err());
        for size in [0u32, 16385, u32::MAX] {
            wire[4..8].copy_from_slice(&size.to_le_bytes());
            assert_eq!(receive(&wire[..]).err().unwrap().kind(), std::io::ErrorKind::InvalidData);
        }
    }
}
