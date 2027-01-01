//! Draws shapes, text and pictures with Direct2D, on a window or on a texture.

use replay_engine::gpu::Gpu;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::{BOOL, HSTRING, Interface, Result, w};
use windows_numerics::{Matrix3x2, Vector2};

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

pub fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect { x, y, w, h }
}

impl Rect {
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn middle(&self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
    pub fn has(&self, p: (f32, f32)) -> bool {
        p.0 >= self.x && p.0 < self.right() && p.1 >= self.y && p.1 < self.bottom()
    }
    pub fn inset(&self, d: f32) -> Rect {
        rect(self.x + d, self.y + d, (self.w - 2.0 * d).max(0.0), (self.h - 2.0 * d).max(0.0))
    }
    pub fn pad(&self, x: f32, y: f32) -> Rect {
        rect(self.x + x, self.y + y, (self.w - 2.0 * x).max(0.0), (self.h - 2.0 * y).max(0.0))
    }
    pub fn moved(&self, x: f32, y: f32) -> Rect {
        rect(self.x + x, self.y + y, self.w, self.h)
    }
    pub fn common(&self, o: Rect) -> Rect {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        rect(x, y, (self.right().min(o.right()) - x).max(0.0), (self.bottom().min(o.bottom()) - y).max(0.0))
    }
    /// Cuts a piece off and leaves the rest here.
    pub fn take_left(&mut self, w: f32) -> Rect {
        let r = rect(self.x, self.y, w.min(self.w), self.h);
        self.x += r.w;
        self.w -= r.w;
        r
    }
    pub fn take_right(&mut self, w: f32) -> Rect {
        let w = w.min(self.w);
        self.w -= w;
        rect(self.right(), self.y, w, self.h)
    }
    pub fn take_top(&mut self, h: f32) -> Rect {
        let r = rect(self.x, self.y, self.w, h.min(self.h));
        self.y += r.h;
        self.h -= r.h;
        r
    }
    pub fn take_bottom(&mut self, h: f32) -> Rect {
        let h = h.min(self.h);
        self.h -= h;
        rect(self.x, self.bottom(), self.w, h)
    }
    /// A box of this size in the middle.
    pub fn centred(&self, w: f32, h: f32) -> Rect {
        rect(self.x + (self.w - w) / 2.0, self.y + (self.h - h) / 2.0, w, h)
    }
    fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.x, top: self.y, right: self.right(), bottom: self.bottom() }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Colour {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

pub const fn hex(c: u32) -> Colour {
    Colour { r: (c >> 16 & 255) as f32 / 255.0, g: (c >> 8 & 255) as f32 / 255.0, b: (c & 255) as f32 / 255.0, a: 1.0 }
}

impl Colour {
    pub fn fade(self, a: f32) -> Colour {
        Colour { a: self.a * a, ..self }
    }
    pub fn mix(self, o: Colour, t: f32) -> Colour {
        let m = |a: f32, b: f32| a + (b - a) * t;
        Colour { r: m(self.r, o.r), g: m(self.g, o.g), b: m(self.b, o.b), a: m(self.a, o.a) }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Style {
    /// Large numbers.
    Huge,
    Timer,
    Title,
    Heading,
    Strong,
    Body,
    Small,
    SmallStrong,
    Icon,
    IconSmall,
    IconLarge,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Align {
    Left,
    Centre,
    Right,
}

/// A picture on the graphics card.
#[derive(Clone)]
pub struct Image {
    pub bitmap: ID2D1Bitmap1,
    pub width: u32,
    pub height: u32,
}

struct Kept {
    layout: IDWriteTextLayout,
    size: (f32, f32),
    used: u32,
}

type PhotoCache = HashMap<usize, (std::sync::Weak<Vec<u8>>, Image)>;
type TextKey = (String, Style, u32, bool);

pub struct Canvas {
    pub gpu: Gpu,
    pub target: ID2D1DeviceContext,
    factory: ID2D1Factory1,
    write: IDWriteFactory,
    brush: ID2D1SolidColorBrush,
    round: ID2D1StrokeStyle,
    formats: HashMap<Style, IDWriteTextFormat>,
    texts: RefCell<HashMap<TextKey, Kept>>,
    photos: RefCell<PhotoCache>,
    frame: Cell<u32>,
    swap: Option<IDXGISwapChain1>,
    surface: Option<ID3D11Texture2D>,
    pub size: (u32, u32),
    pub scale: f32,
    /// Every canvas has its own. Pictures of another one can't be drawn here.
    pub serial: u32,
}

fn d2d(c: Colour) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: c.r, g: c.g, b: c.b, a: c.a }
}

fn at(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}

const BGRA: D2D1_PIXEL_FORMAT = D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED };

static SERIAL: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

impl Canvas {
    /// Draws on a window, or on a texture that can be read back.
    pub fn new(window: Option<HWND>, size: (u32, u32), scale: f32) -> Result<Self> {
        unsafe {
            let gpu = Gpu::on(None)?;
            let factory: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_MULTI_THREADED, None)?;
            let device = factory.CreateDevice(&gpu.device.cast::<IDXGIDevice>()?)?;
            let target = device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let write: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let brush = target.CreateSolidColorBrush(&D2D1_COLOR_F::default(), None)?;
            let caps = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                ..Default::default()
            };
            let round = factory.cast::<ID2D1Factory>()?.CreateStrokeStyle(&caps, None)?;
            let formats = formats(&write)?;
            let swap = match window {
                Some(h) => {
                    let about = DXGI_SWAP_CHAIN_DESC1 {
                        Width: size.0.max(1),
                        Height: size.1.max(1),
                        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                        BufferCount: 2,
                        Scaling: DXGI_SCALING_NONE,
                        SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                        ..Default::default()
                    };
                    let f: IDXGIFactory2 = gpu.device.cast::<IDXGIDevice>()?.GetAdapter()?.GetParent()?;
                    let s = f.CreateSwapChainForHwnd(&gpu.device, h, &about, None, None)?;
                    f.MakeWindowAssociation(h, DXGI_MWA_NO_ALT_ENTER)?;
                    Some(s)
                }
                None => None,
            };
            let mut c = Canvas {
                gpu,
                target,
                factory,
                write,
                brush,
                round,
                formats,
                texts: Default::default(),
                photos: Default::default(),
                frame: Cell::new(0),
                swap,
                surface: None,
                size,
                scale,
                serial: SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            };
            c.attach()?;
            Ok(c)
        }
    }

    fn attach(&mut self) -> Result<()> {
        unsafe {
            let surface: IDXGISurface = match &self.swap {
                Some(s) => s.GetBuffer(0)?,
                None => {
                    let bind = D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0;
                    let t = self.gpu.texture(self.size.0, self.size.1, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_USAGE_DEFAULT, bind, 0)?;
                    self.surface = Some(t.clone());
                    t.cast()?
                }
            };
            let about = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: if self.swap.is_none() {
                    BGRA
                } else {
                    D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE }
                },
                dpiX: 96.0 * self.scale,
                dpiY: 96.0 * self.scale,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            };
            let b = self.target.CreateBitmapFromDxgiSurface(&surface, Some(&about))?;
            self.target.SetTarget(&b);
            self.target.SetDpi(96.0 * self.scale, 96.0 * self.scale);
            Ok(())
        }
    }

    pub fn resize(&mut self, size: (u32, u32), scale: f32) -> Result<()> {
        if (size, scale) == (self.size, self.scale) || size.0 == 0 || size.1 == 0 {
            return Ok(());
        }
        (self.size, self.scale) = (size, scale);
        unsafe {
            self.target.SetTarget(None);
            if let Some(s) = &self.swap {
                s.ResizeBuffers(0, size.0, size.1, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))?;
            }
        }
        self.attach()
    }

    /// The size in the units that everything is drawn in.
    pub fn area(&self) -> Rect {
        rect(0.0, 0.0, self.size.0 as f32 / self.scale, self.size.1 as f32 / self.scale)
    }

    pub fn begin(&self, back: Colour) {
        unsafe {
            self.target.BeginDraw();
            self.target.SetTransform(&Matrix3x2::identity());
            self.target.Clear(Some(&d2d(back)));
        }
    }

    /// Shows what was drawn. An error means that the graphics card was reset, and that a new canvas is needed.
    pub fn end(&self) -> Result<()> {
        unsafe {
            self.target.EndDraw(None, None)?;
            if let Some(s) = &self.swap {
                s.Present(1, DXGI_PRESENT(0)).ok()?;
            }
        }
        let now = self.frame.get() + 1;
        self.frame.set(now);
        if now.is_multiple_of(64) {
            self.texts.borrow_mut().retain(|_, t| now - t.used < 64);
        }
        Ok(())
    }

    /// The pixels of a canvas without a window, as BGRA.
    pub fn read(&self) -> Result<Vec<u8>> {
        self.gpu.read(self.surface.as_ref().ok_or(windows::core::Error::from(E_NOTIMPL))?, 4)
    }

    fn paint(&self, c: Colour) -> &ID2D1SolidColorBrush {
        unsafe { self.brush.SetColor(&d2d(c)) };
        &self.brush
    }

    pub fn fill(&self, r: Rect, radius: f32, c: Colour) {
        unsafe {
            if radius > 0.0 {
                let radius = radius.min(r.w / 2.0).min(r.h / 2.0);
                self.target.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius }, self.paint(c));
            } else {
                self.target.FillRectangle(&r.d2d(), self.paint(c));
            }
        }
    }

    /// A frame that lies inside of the box.
    pub fn stroke(&self, r: Rect, radius: f32, width: f32, c: Colour) {
        let r = r.inset(width / 2.0);
        unsafe { self.target.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius }, self.paint(c), width, None) };
    }

    pub fn line(&self, a: (f32, f32), b: (f32, f32), width: f32, c: Colour) {
        unsafe { self.target.DrawLine(at(a.0, a.1), at(b.0, b.1), self.paint(c), width, &self.round) };
    }

    /// One physical pixel, whatever the scale is.
    pub fn hair(&self, x: f32, y: f32, w: f32, h: f32, c: Colour) {
        let snap = |v: f32| (v * self.scale).round() / self.scale;
        let thin = 1.0 / self.scale.floor().max(1.0);
        self.fill(rect(snap(x), snap(y), if w == 0.0 { thin } else { w }, if h == 0.0 { thin } else { h }), 0.0, c);
    }

    pub fn disc(&self, c: (f32, f32), radius: f32, colour: Colour) {
        unsafe { self.target.FillEllipse(&D2D1_ELLIPSE { point: at(c.0, c.1), radiusX: radius, radiusY: radius }, self.paint(colour)) };
    }

    pub fn ring(&self, c: (f32, f32), radius: f32, width: f32, colour: Colour) {
        unsafe { self.target.DrawEllipse(&D2D1_ELLIPSE { point: at(c.0, c.1), radiusX: radius, radiusY: radius }, self.paint(colour), width, None) };
    }

    pub fn ellipse(&self, r: Rect, colour: Colour) {
        let (x, y) = r.middle();
        unsafe { self.target.FillEllipse(&D2D1_ELLIPSE { point: at(x, y), radiusX: r.w / 2., radiusY: r.h / 2. }, self.paint(colour)) };
    }

    pub fn oval(&self, r: Rect, width: f32, colour: Colour) {
        let (x, y) = r.middle();
        unsafe { self.target.DrawEllipse(&D2D1_ELLIPSE { point: at(x, y), radiusX: r.w / 2.0, radiusY: r.h / 2.0 }, self.paint(colour), width, None) };
    }

    /// Work in source pixels so the same drawing code can be used on screen and on export.
    pub fn placed<T>(&self, x: f32, y: f32, scale: f32, draw: impl FnOnce() -> T) -> T {
        let mut before = Matrix3x2::identity();
        unsafe {
            self.target.GetTransform(&mut before);
            self.target.SetTransform(&(Matrix3x2 { M11: scale, M12: 0.0, M21: 0.0, M22: scale, M31: x, M32: y } * before));
        }
        let v = draw();
        unsafe {
            self.target.SetTransform(&before);
        }
        v
    }

    /// Pixel-perfect magnified view for selection and colour sampling.
    pub fn nearest(&self, image: &Image, part: Rect, dest: Rect) {
        unsafe {
            self.target.DrawBitmap(&image.bitmap, Some(&dest.d2d()), 1.0, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, Some(&part.d2d()), None);
        }
    }

    /// A part of a circle. Degrees go clockwise from the top.
    pub fn arc(&self, c: (f32, f32), radius: f32, from: f32, to: f32, width: f32, colour: Colour, round: bool) {
        let sweep = (to - from).min(359.99);
        if sweep <= 0.0 {
            return;
        }
        let on = |deg: f32| {
            let a = (deg - 90.0).to_radians();
            at(c.0 + radius * a.cos(), c.1 + radius * a.sin())
        };
        let draw = || -> Result<()> {
            unsafe {
                let g = self.factory.CreatePathGeometry()?;
                let s = g.Open()?;
                s.BeginFigure(on(from), D2D1_FIGURE_BEGIN_HOLLOW);
                s.AddArc(&D2D1_ARC_SEGMENT {
                    point: on(from + sweep),
                    size: D2D_SIZE_F { width: radius, height: radius },
                    rotationAngle: 0.0,
                    sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                    arcSize: if sweep > 180.0 { D2D1_ARC_SIZE_LARGE } else { D2D1_ARC_SIZE_SMALL },
                });
                s.EndFigure(D2D1_FIGURE_END_OPEN);
                s.Close()?;
                self.target.DrawGeometry(&g, self.paint(colour), width, if round { Some(&self.round) } else { None });
                Ok(())
            }
        };
        let _ = draw();
    }

    pub fn shape(&self, points: &[(f32, f32)], colour: Colour) {
        let draw = || -> Result<()> {
            unsafe {
                let g = self.factory.CreatePathGeometry()?;
                let s = g.Open()?;
                s.SetFillMode(D2D1_FILL_MODE_WINDING);
                s.BeginFigure(at(points[0].0, points[0].1), D2D1_FIGURE_BEGIN_FILLED);
                for p in &points[1..] {
                    s.AddLine(at(p.0, p.1));
                }
                s.EndFigure(D2D1_FIGURE_END_CLOSED);
                s.Close()?;
                self.target.FillGeometry(&g, self.paint(colour), None);
                Ok(())
            }
        };
        let _ = draw();
    }

    /// The mark of RePlay: a buffer that goes round and round, and what you get out of it.
    pub fn logo(&self, c: (f32, f32), radius: f32, ring: Colour, core: Colour) {
        self.arc(c, radius * 0.85, 62.0, 388.0, radius * 0.27, ring, false);
        self.shape(&[(c.0 - radius * 0.26, c.1 - radius * 0.45), (c.0 + radius * 0.48, c.1), (c.0 - radius * 0.26, c.1 + radius * 0.45)], core);
    }

    fn layout<T>(&self, text: &str, style: Style, width: f32, wrap: bool, with: impl FnOnce(&Kept) -> T) -> Option<T> {
        let key = (text.to_string(), style, (width * 4.0) as u32, wrap);
        let mut texts = self.texts.borrow_mut();
        if !texts.contains_key(&key) {
            let make = || -> Result<Kept> {
                unsafe {
                    let wide: Vec<u16> = text.encode_utf16().collect();
                    let layout = self.write.CreateTextLayout(&wide, &self.formats[&style], width.max(1.0), 10_000.0)?;
                    if wrap {
                        layout.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
                    } else {
                        let dots = self.write.CreateEllipsisTrimmingSign(&self.formats[&style])?;
                        layout.SetTrimming(&DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() }, &dots)?;
                    }
                    let mut m = DWRITE_TEXT_METRICS::default();
                    layout.GetMetrics(&mut m)?;
                    Ok(Kept { layout, size: (m.widthIncludingTrailingWhitespace, m.height), used: 0 })
                }
            };
            texts.insert(key.clone(), make().ok()?);
        }
        let kept = texts.get_mut(&key)?;
        kept.used = self.frame.get();
        Some(with(kept))
    }

    /// One line in the middle of the height, with dots where it does not fit.
    pub fn text(&self, r: Rect, text: &str, style: Style, c: Colour, align: Align) {
        self.layout(text, style, r.w, false, |k| {
            let x = match align {
                Align::Left => r.x,
                Align::Centre => r.x + (r.w - k.size.0) / 2.0,
                Align::Right => r.right() - k.size.0,
            };
            let y = r.y + (r.h - k.size.1) / 2.0;
            // Whole pixels keep letters sharp.
            let snap = |v: f32| (v * self.scale).round() / self.scale;
            unsafe { self.target.DrawTextLayout(at(snap(x.max(r.x)), snap(y)), &k.layout, self.paint(c), D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT) };
        });
    }

    /// Several lines from the top. Returns their height.
    pub fn paragraph(&self, x: f32, y: f32, width: f32, text: &str, style: Style, c: Colour) -> f32 {
        self.layout(text, style, width, true, |k| {
            unsafe {
                self.target.DrawTextLayout(at(x, (y * self.scale).round() / self.scale), &k.layout, self.paint(c), D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT)
            };
            k.size.1
        })
        .unwrap_or(0.0)
    }

    pub fn measure(&self, text: &str, style: Style) -> f32 {
        self.layout(text, style, 10_000.0, false, |k| k.size.0).unwrap_or(0.0)
    }

    pub fn height(&self, text: &str, style: Style, width: f32) -> f32 {
        self.layout(text, style, width, true, |k| k.size.1).unwrap_or(0.0)
    }

    /// The letter (in UTF-16) under a place, and the place of a letter. For text fields.
    pub fn letter_at(&self, text: &str, style: Style, x: f32) -> usize {
        self.layout(text, style, 10_000.0, false, |k| unsafe {
            let (mut behind, mut inside, mut m) = (BOOL(0), BOOL(0), DWRITE_HIT_TEST_METRICS::default());
            let _ = k.layout.HitTestPoint(x, 4.0, &mut behind, &mut inside, &mut m);
            m.textPosition as usize + if behind.as_bool() { m.length as usize } else { 0 }
        })
        .unwrap_or(0)
    }

    pub fn place_of(&self, text: &str, style: Style, letter: usize) -> f32 {
        let units: Vec<u16> = text.encode_utf16().take(letter).collect();
        self.measure(&String::from_utf16_lossy(&units), style)
    }

    pub fn icon(&self, r: Rect, glyph: char, style: Style, c: Colour) {
        self.text(r, glyph.encode_utf8(&mut [0; 4]), style, c, Align::Centre);
    }

    /// BGRA with premultiplied transparency.
    pub fn load(&self, width: u32, height: u32, pixels: &[u8]) -> Result<Image> {
        if width == 0 || height == 0 || width > 16384 || height > 16384 || pixels.len() < width as usize * height as usize * 4 {
            return Err(windows::core::Error::from(E_INVALIDARG));
        }
        let about = D2D1_BITMAP_PROPERTIES1 { pixelFormat: BGRA, dpiX: 96.0, dpiY: 96.0, ..Default::default() };
        let bitmap = unsafe { self.target.CreateBitmap(D2D_SIZE_U { width, height }, Some(pixels.as_ptr() as _), width * 4, &about)? };
        Ok(Image { bitmap, width, height })
    }

    /// Imported pictures belong to the document. Keep at most one texture per
    /// picture on this device. An offscreen export has a different device.
    pub(crate) fn photo(&self, width: u32, height: u32, pixels: &std::sync::Arc<Vec<u8>>) -> Result<Image> {
        let key = std::sync::Arc::as_ptr(pixels) as usize;
        let mut cache = self.photos.borrow_mut();
        if let Some((owner, i)) = cache.get(&key)
            && owner.strong_count() > 0
            && (i.width, i.height) == (width, height)
        {
            return Ok(i.clone());
        }
        cache.retain(|_, (owner, _)| owner.strong_count() > 0);
        if cache.len() >= 16 {
            cache.clear();
        }
        let image = self.load(width, height, pixels)?;
        cache.insert(key, (std::sync::Arc::downgrade(pixels), image.clone()));
        Ok(image)
    }

    /// Puts other pixels into a picture of the same size.
    pub fn refill(&self, i: &Image, pixels: &[u8]) -> Result<()> {
        if pixels.len() < i.width as usize * i.height as usize * 4 {
            return Err(windows::core::Error::from(E_INVALIDARG));
        }
        unsafe { i.bitmap.CopyFromMemory(None, pixels.as_ptr() as _, i.width * 4) }
    }

    /// A texture that was made on the device of this canvas.
    pub fn wrap(&self, t: &ID3D11Texture2D) -> Result<Image> {
        unsafe {
            let mut d = D3D11_TEXTURE2D_DESC::default();
            t.GetDesc(&mut d);
            let about = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT { format: d.Format, alphaMode: D2D1_ALPHA_MODE_IGNORE },
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            };
            let bitmap = self.target.CreateBitmapFromDxgiSurface(&t.cast::<IDXGISurface>()?, Some(&about))?;
            Ok(Image { bitmap, width: d.Width, height: d.Height })
        }
    }

    /// Fills the box with the picture. What does not fit is cut off at the edges.
    pub fn image(&self, i: &Image, r: Rect, radius: f32, opacity: f32) {
        let (w, h) = (i.width as f32, i.height as f32);
        let scale = (r.w / w).max(r.h / h);
        let part = rect((w - r.w / scale) / 2.0, (h - r.h / scale) / 2.0, r.w / scale, r.h / scale);
        self.image_part(i, part, r, radius, opacity);
    }

    /// `part` is in pixels of the picture.
    pub fn image_part(&self, i: &Image, part: Rect, r: Rect, radius: f32, opacity: f32) {
        unsafe {
            if radius <= 0.0 {
                self.target.DrawBitmap(&i.bitmap, Some(&r.d2d()), opacity, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, Some(&part.d2d()), None);
                return;
            }
            let about = D2D1_IMAGE_BRUSH_PROPERTIES {
                sourceRectangle: part.d2d(),
                extendModeX: D2D1_EXTEND_MODE_CLAMP,
                extendModeY: D2D1_EXTEND_MODE_CLAMP,
                interpolationMode: D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
            };
            let (sx, sy) = (r.w / part.w, r.h / part.h);
            let turn = Matrix3x2 { M11: sx, M12: 0.0, M21: 0.0, M22: sy, M31: r.x, M32: r.y };
            let how = D2D1_BRUSH_PROPERTIES { opacity, transform: turn };
            if let Ok(b) = self.target.CreateImageBrush(&i.bitmap, &about, Some(&how)) {
                self.target.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius }, &b);
            }
        }
    }

    /// A three-stop ramp for a canvas or its small swatch. Draw it at
    /// the final resolution, with no intermediate background bitmap.
    pub(crate) fn gradient(&self, r: Rect, radius: f32, colors: [u32; 3], angle: f32) {
        unsafe {
            let stops = [0., 0.5, 1.].map(|p| D2D1_GRADIENT_STOP { position: p, color: d2d(hex(colors[(p * 2.) as usize])) });
            let (sin, cos) = angle.to_radians().sin_cos();
            let reach = (r.w * cos.abs() + r.h * sin.abs()) * 0.5;
            let (x, y) = r.middle();
            let settings =
                D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: at(x - reach * cos, y - reach * sin), endPoint: at(x + reach * cos, y + reach * sin) };
            let brush = ID2D1RenderTarget::CreateGradientStopCollection(&self.target, &stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
                .and_then(|stops| self.target.CreateLinearGradientBrush(&settings, None, &stops));
            if let Ok(brush) = brush {
                self.target.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius }, &brush);
            } else {
                self.fill(r, radius, hex(colors[1]));
            }
        }
    }

    /// Clip the original pixels and every annotation to the very same
    /// outline. The rectangle is also enforced when no layer is available.
    pub(crate) fn masked(&self, r: Rect, radius: f32, draw: impl FnOnce()) {
        self.clip(r);
        let layer = radius > 0.
            && unsafe {
                if let Ok(shape) = self.factory.CreateRoundedRectangleGeometry(&D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius }) {
                    let mut options = D2D1_LAYER_PARAMETERS1 {
                        contentBounds: r.d2d(),
                        geometricMask: std::mem::ManuallyDrop::new(Some(shape.into())),
                        maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                        maskTransform: Matrix3x2::identity(),
                        opacity: 1.,
                        opacityBrush: std::mem::ManuallyDrop::new(None),
                        layerOptions: D2D1_LAYER_OPTIONS1_NONE,
                    };
                    self.target.PushLayer(&options, None);
                    std::mem::ManuallyDrop::drop(&mut options.geometricMask);
                    true
                } else {
                    false
                }
            };
        draw();
        if layer {
            unsafe {
                self.target.PopLayer();
            }
        }
        self.unclip();
    }

    pub fn clip(&self, r: Rect) {
        unsafe { self.target.PushAxisAlignedClip(&r.d2d(), D2D1_ANTIALIAS_MODE_ALIASED) };
    }

    pub fn unclip(&self) {
        unsafe { self.target.PopAxisAlignedClip() };
    }

    /// A soft dark edge below something that lies above the rest.
    pub fn shadow(&self, r: Rect, radius: f32, strength: f32) {
        for n in 0..10 {
            let d = n as f32 * 1.6;
            self.fill(
                rect(r.x - d, r.y - d + 4.0, r.w + 2.0 * d, r.h + 2.0 * d),
                radius + d,
                Colour { r: 0.0, g: 0.0, b: 0.0, a: strength * 0.022 * (10 - n) as f32 / 5.0 },
            );
        }
    }
}

fn formats(write: &IDWriteFactory) -> Result<HashMap<Style, IDWriteTextFormat>> {
    unsafe {
        let mut fonts = None;
        write.GetSystemFontCollection(&mut fonts, false)?;
        let has = |name: &str| {
            let (mut index, mut exists) = (0, BOOL(0));
            fonts.as_ref().is_some_and(|f| f.FindFamilyName(&HSTRING::from(name), &mut index, &mut exists).is_ok() && exists.as_bool())
        };
        // Windows 11 has newer cuts of the same letters and icons.
        let pick = |new: &'static str, old: &'static str| if has(new) { new } else { old };
        let (text, display, icons) =
            (pick("Segoe UI Variable Text", "Segoe UI"), pick("Segoe UI Variable Display", "Segoe UI"), pick("Segoe Fluent Icons", "Segoe MDL2 Assets"));
        let (normal, medium, strong) = (DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_LIGHT, DWRITE_FONT_WEIGHT_SEMI_BOLD);
        let list = [
            (Style::Huge, display, medium, 46.0),
            (Style::Timer, display, medium, 86.0),
            (Style::Title, display, strong, 24.0),
            (Style::Heading, display, strong, 16.0),
            (Style::Strong, text, strong, 13.5),
            (Style::Body, text, normal, 13.5),
            (Style::Small, text, normal, 12.0),
            (Style::SmallStrong, text, strong, 12.0),
            (Style::Icon, icons, normal, 16.0),
            (Style::IconSmall, icons, normal, 10.0),
            (Style::IconLarge, icons, normal, 22.0),
        ];
        let mut map = HashMap::new();
        for (style, font, weight, size) in list {
            let f = write.CreateTextFormat(&HSTRING::from(font), None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!(""))?;
            f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            map.insert(style, f);
        }
        Ok(map)
    }
}
