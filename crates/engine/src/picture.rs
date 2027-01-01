//! Picture files and the clipboard, with what Windows brings along.

use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::StructuredStorage::{CreateStreamOnHGlobal, GetHGlobalFromStream, IPropertyBag2, PROPBAG2};
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::CF_DIBV5;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::DROPFILES;
use windows::core::{GUID, HSTRING, Result, w};

fn factory() -> Result<IWICImagingFactory> {
    crate::keep_com();
    unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
}

/// Encodes BGRA. Everything becomes opaque.
unsafe fn encode(to: &IStream, format: &GUID, width: u32, height: u32, pixels: &mut [u8]) -> Result<()> {
    unsafe {
        let f = factory()?;
        let e = f.CreateEncoder(format, std::ptr::null())?;
        e.Initialize(to, WICBitmapEncoderNoCache)?;
        let (mut frame, mut options) = (None, None::<IPropertyBag2>);
        e.CreateNewFrame(&mut frame, &mut options)?;
        let frame = frame.ok_or(Error(E_FAIL))?;
        let jpeg = *format == GUID_ContainerFormatJpeg;
        if jpeg && let Some(o) = &options {
            let mut name: Vec<u16> = "ImageQuality".encode_utf16().chain([0]).collect();
            let about = PROPBAG2 { pstrName: windows::core::PWSTR(name.as_mut_ptr()), ..Default::default() };
            o.Write(1, &about, &VARIANT::from(0.94f32))?;
        }
        frame.Initialize(options.as_ref())?;
        frame.SetSize(width, height)?;
        // 24 bits: smaller files, and nothing can come out transparent by accident.
        let mut kind = GUID_WICPixelFormat24bppBGR;
        frame.SetPixelFormat(&mut kind)?;
        let source = f.CreateBitmapFromMemory(width, height, &GUID_WICPixelFormat32bppBGR, width * 4, pixels)?;
        let c = f.CreateFormatConverter()?;
        c.Initialize(&source, &kind, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
        frame.WriteSource(&c, std::ptr::null())?;
        frame.Commit()?;
        e.Commit()
    }
}

#[allow(non_snake_case)]
fn Error(code: HRESULT) -> windows::core::Error {
    windows::core::Error::from(code)
}

type HRESULT = windows::core::HRESULT;

/// A PNG or a JPEG, whatever the name says.
pub fn save(path: &Path, width: u32, height: u32, pixels: &mut [u8]) -> Result<()> {
    unsafe {
        if !valid_size(width, height) || pixels.len() != width as usize * height as usize * 4 {
            return Err(Error(E_INVALIDARG));
        }
        let jpeg = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("jpg") || e.eq_ignore_ascii_case("jpeg"));
        let to = factory()?.CreateStream()?;
        to.InitializeFromFilename(&HSTRING::from(path), GENERIC_WRITE.0)?;
        encode(&to.into(), if jpeg { &GUID_ContainerFormatJpeg } else { &GUID_ContainerFormatPng }, width, height, pixels)
    }
}

/// Keep a corrupt or very large import within Direct2D and WIC row/texture limits.
/// 16K UHD fits. The allocation must be checked before multiplying in u32.
pub fn valid_size(width: u32, height: u32) -> bool {
    (1..=16384).contains(&width) && (1..=16384).contains(&height) && width * height <= 135_000_000
}

/// Any picture file as BGRA with premultiplied transparency.
pub fn load(path: &Path) -> Result<(u32, u32, Vec<u8>)> {
    load_bounded(path, (16384, 16384)).map(|p| p.0)
}

/// Decode into a bounded surface, without first allocating a full-size
/// copy of e.g. a 16K screenshot. Scale premultiplied channels together.
pub fn load_bounded(path: &Path, maximum: (u32, u32)) -> Result<((u32, u32, Vec<u8>), (u32, u32))> {
    unsafe {
        let f = factory()?;
        let d = f.CreateDecoderFromFilename(&HSTRING::from(path), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)?;
        let c = f.CreateFormatConverter()?;
        c.Initialize(&d.GetFrame(0)?, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
        let (mut w, mut h) = (0, 0);
        c.GetSize(&mut w, &mut h)?;
        if !valid_size(w, h) {
            return Err(Error(E_INVALIDARG));
        }
        let scale = (maximum.0.clamp(1, 16384) as f64 / w as f64).min(maximum.1.clamp(1, 16384) as f64 / h as f64).min(1.);
        let (sw, sh) = (((w as f64 * scale).round() as u32).max(1), ((h as f64 * scale).round() as u32).max(1));
        let mut pixels = vec![0; (sw * sh * 4) as usize];
        if (w, h) == (sw, sh) {
            c.CopyPixels(std::ptr::null(), w * 4, &mut pixels)?;
        } else {
            let scaler = f.CreateBitmapScaler()?;
            scaler.Initialize(&c, sw, sh, WICBitmapInterpolationModeFant)?;
            scaler.CopyPixels(std::ptr::null(), sw * 4, &mut pixels)?;
        }
        Ok(((sw, sh, pixels), (w, h)))
    }
}

struct Clipboard;

impl Clipboard {
    /// Another program may hold it for a moment.
    fn open() -> Result<Self> {
        // Tests and unattended exports must not change what the user copied.
        if std::env::var_os("REPLAY_NO_CLIPBOARD").is_some() {
            return Err(windows::core::Error::from(E_ACCESSDENIED));
        }
        let mut result = Ok(());
        for _ in 0..10 {
            result = unsafe { OpenClipboard(None) };
            if result.is_ok() {
                unsafe { EmptyClipboard()? };
                return Ok(Clipboard);
            }
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
        result.map(|_| Clipboard)
    }

    unsafe fn put(&self, format: u32, parts: &[&[u8]]) -> Result<()> {
        unsafe {
            let size = parts.iter().map(|p| p.len()).sum();
            let memory = GlobalAlloc(GMEM_MOVEABLE, size)?;
            let mut to = GlobalLock(memory) as *mut u8;
            for p in parts {
                std::ptr::copy_nonoverlapping(p.as_ptr(), to, p.len());
                to = to.add(p.len());
            }
            let _ = GlobalUnlock(memory);
            // From here on it belongs to Windows.
            SetClipboardData(format, Some(HANDLE(memory.0))).map(|_| ())
        }
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        let _ = unsafe { CloseClipboard() };
    }
}

/// A picture that can be pasted everywhere: as a bitmap for old programs and as a PNG for chats.
pub fn copy_picture(width: u32, height: u32, pixels: &mut [u8]) -> Result<()> {
    unsafe {
        let stream = CreateStreamOnHGlobal(HGLOBAL::default(), true)?;
        encode(&stream, &GUID_ContainerFormatPng, width, height, pixels)?;
        let mut about = STATSTG::default();
        stream.Stat(&mut about, STATFLAG_NONAME)?;
        let memory = GetHGlobalFromStream(&stream)?;
        let data = GlobalLock(memory) as *const u8;
        let png = std::slice::from_raw_parts(data, about.cbSize as usize);

        let head = BITMAPV5HEADER {
            bV5Size: size_of::<BITMAPV5HEADER>() as u32,
            bV5Width: width as i32,
            bV5Height: height as i32,
            bV5Planes: 1,
            bV5BitCount: 32,
            bV5Compression: BI_RGB,
            bV5SizeImage: width * height * 4,
            bV5CSType: 0x7352_4742, // sRGB
            bV5Intent: 4,
            ..Default::default()
        };
        let head = std::slice::from_raw_parts(&head as *const _ as *const u8, size_of::<BITMAPV5HEADER>());
        // Bitmaps stand on their head.
        let mut parts: Vec<&[u8]> = vec![head];
        parts.extend(pixels.chunks_exact(width as usize * 4).rev());
        let c = Clipboard::open()?;
        let result = c.put(RegisterClipboardFormatW(w!("PNG")), &[png]).and(c.put(CF_DIBV5.0 as u32, &parts));
        let _ = GlobalUnlock(memory);
        result
    }
}

/// Files, as if somebody had copied them in the Explorer.
pub fn copy_files(list: &[std::path::PathBuf]) -> Result<()> {
    const CF_HDROP: u32 = 15;
    unsafe {
        let head = DROPFILES { pFiles: size_of::<DROPFILES>() as u32, fWide: true.into(), ..Default::default() };
        let head = std::slice::from_raw_parts(&head as *const _ as *const u8, size_of::<DROPFILES>());
        // An empty name ends the list.
        let names: Vec<u8> = list.iter().flat_map(|p| p.as_os_str().encode_wide().chain([0])).chain([0]).flat_map(u16::to_le_bytes).collect();
        Clipboard::open()?.put(CF_HDROP, &[head, &names])
    }
}

pub fn copy_text(text: &str) -> Result<()> {
    const CF_UNICODETEXT: u32 = 13;
    let wide: Vec<u8> = text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    unsafe { Clipboard::open()?.put(CF_UNICODETEXT, &[&wide]) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_survive_a_file() {
        let (w, h) = (6u32, 4u32);
        let mut pixels: Vec<u8> = (0..w * h).flat_map(|n| [n as u8 * 10, 200, 255 - n as u8, 0]).collect();
        for name in ["png", "jpg"] {
            let path = std::env::temp_dir().join(format!("replay-picture-{}.{name}", std::process::id()));
            save(&path, w, h, &mut pixels).unwrap();
            let (rw, rh, back) = load(&path).unwrap();
            assert_eq!((rw, rh), (w, h));
            assert!(back.chunks_exact(4).all(|p| p[3] == 255), "transparent");
            if name == "png" {
                assert!(back.chunks_exact(4).zip(pixels.chunks_exact(4)).all(|(a, b)| a[..3] == b[..3]));
            }
            std::fs::remove_file(path).unwrap();
        }
    }
}
