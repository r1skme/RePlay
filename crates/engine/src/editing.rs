//! Hardware decode, composition and encode on one adapter.
//! Decoder array slices may include padding. Copy only the visible picture
//! into a reusable two-plane texture or straight into the encoder surface.
use super::*;
use replay_av::effects::{Bitmap, Grade, Scene, fill};
use replay_av::{Progress, Render, Shape, VideoProcessor};
use replay_core::guide::WHOLE;
use std::sync::Arc;

pub fn render(r: &Render, progress: Progress) -> replay_av::Result<u64> {
    replay_av::render_accelerated(r, progress, || match Processor::new(r.size) {
        Ok(p) => Some(Box::new(p)),
        Err(e) => {
            replay_core::log!("Using memory export: {e}");
            None
        }
    })
}

struct Source {
    texture: ID3D11Texture2D,
    planes: [ID3D11ShaderResourceView; 2],
    size: (u32, u32),
}

impl Source {
    fn new(gpu: &Gpu, size: (u32, u32)) -> Result<Self> {
        let texture = gpu.texture(size.0, size.1, DXGI_FORMAT_NV12, D3D11_USAGE_DEFAULT, D3D11_BIND_SHADER_RESOURCE.0, 0)?;
        let plane = |format| -> Result<ID3D11ShaderResourceView> {
            let mut about = D3D11_SHADER_RESOURCE_VIEW_DESC { Format: format, ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D, ..Default::default() };
            about.Anonymous.Texture2D = D3D11_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1 };
            let mut view = None;
            unsafe {
                gpu.device.CreateShaderResourceView(&texture, Some(&about), Some(&mut view))?;
            }
            view.ok_or(Error::from(E_POINTER))
        };
        let planes = [plane(DXGI_FORMAT_R8_UNORM)?, plane(DXGI_FORMAT_R8G8_UNORM)?];
        Ok(Self { texture, planes, size })
    }
}

struct Back {
    view: ID3D11ShaderResourceView,
    target: ID3D11RenderTargetView,
    size: (u32, u32),
}

impl Back {
    fn new(gpu: &Gpu, size: (u32, u32)) -> Result<Self> {
        Self::scratch(gpu, ((size.0 / 24).max(8), (size.1 / 24).max(8)))
    }
    fn scratch(gpu: &Gpu, size: (u32, u32)) -> Result<Self> {
        let texture =
            gpu.texture(size.0, size.1, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_USAGE_DEFAULT, (D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET).0, 0)?;
        let view = gpu.view(&texture)?;
        let mut target = None;
        unsafe {
            gpu.device.CreateRenderTargetView(&texture, None, Some(&mut target))?;
        }
        Ok(Self { view, target: target.ok_or(Error::from(E_POINTER))?, size })
    }
}

/// Uploaded video frames change every tick. Retain a texture per visible
/// inset instead of filling the immutable artwork cache with full frames.
struct Moving {
    image: Arc<Bitmap>,
    texture: ID3D11Texture2D,
    view: ID3D11ShaderResourceView,
}

impl Moving {
    fn refill(slot: &mut Option<Self>, gpu: &Gpu, image: &Arc<Bitmap>) -> Result<ID3D11ShaderResourceView> {
        if !image.valid() {
            return Err(Error::from(E_INVALIDARG));
        }
        let (w, h) = (image.width, image.height);
        if let Some(last) = slot
            && (last.image.width, last.image.height) == (w, h)
        {
            if !Arc::ptr_eq(&last.image, image) {
                unsafe { gpu.context.UpdateSubresource(&last.texture, 0, None, image.pixels.as_ptr() as _, w * 4, 0) };
                last.image = image.clone();
            }
            return Ok(last.view.clone());
        }
        let texture = gpu.filled(w, h, DXGI_FORMAT_B8G8R8A8_UNORM, w * 4, &image.pixels)?;
        let view = gpu.view(&texture)?;
        *slot = Some(Self { texture, view: view.clone(), image: image.clone() });
        Ok(view)
    }
}

/// The two scratch textures live only for an export with mosaic layers.
/// Use buckets to avoid reallocating for every interpolated keyframe size.
#[derive(Default)]
struct Tiles {
    input: Option<Source>,
    grid: Option<Back>,
}

impl Tiles {
    fn paint(&mut self, cv: &mut Converter, n: usize, m: replay_av::effects::Mosaic, shaders: &[ID3D11PixelShader; 3]) -> Result<()> {
        let [x, y, w, h] = m.rect();
        if !m.valid_for(cv.size.0, cv.size.1) {
            return Err(Error::from(E_INVALIDARG));
        }
        let (cols, rows) = m.grid();
        if self.input.as_ref().is_none_or(|s| s.size.0 < w || s.size.1 < h) {
            self.input = Some(Source::new(&cv.gpu, (w.next_multiple_of(128), h.next_multiple_of(128)))?);
        }
        if self.grid.as_ref().is_none_or(|s| s.size.0 < cols || s.size.1 < rows) {
            self.grid = Some(Back::scratch(&cv.gpu, (cols.next_multiple_of(32), rows.next_multiple_of(32)))?);
        }
        let picture = self.input.as_ref().unwrap();
        let grid = self.grid.as_ref().unwrap();
        let region = D3D11_BOX { left: x, top: y, right: x + w, bottom: y + h, front: 0, back: 1 };
        let target = &cv.targets[n];
        unsafe { cv.gpu.context.CopySubresourceRegion(&picture.texture, 0, 0, 0, 0, &target.texture, target.slice, Some(&region)) };
        let settings = Settings { source: [x as f32, y as f32, w as f32, h as f32], range: [m.step() as f32, 0., 0., 0.], ..Default::default() };
        cv.bind(settings, [Some(picture.planes[0].clone()), Some(picture.planes[1].clone()), None]);
        cv.draw(&grid.target, &shaders[0], cols, rows);
        cv.release();
        cv.bind(settings, [None, None, Some(grid.view.clone())]);
        let c = &cv.gpu.context;
        for (plane, out) in [&cv.targets[n].luma, &cv.targets[n].chroma].into_iter().enumerate() {
            let viewport = D3D11_VIEWPORT {
                TopLeftX: (x >> plane) as f32,
                TopLeftY: (y >> plane) as f32,
                Width: (w >> plane) as f32,
                Height: (h >> plane) as f32,
                MaxDepth: 1.,
                ..Default::default()
            };
            unsafe {
                c.OMSetRenderTargets(Some(&[Some(out.clone())]), None);
                c.RSSetViewports(Some(&[viewport]));
                c.PSSetShader(&shaders[plane + 1], None);
                c.Draw(3, 0);
            }
        }
        cv.release();
        Ok(())
    }
}

struct Processor {
    priority: crate::pressure::YieldToCapture,
    tiles: Tiles,
    mosaic: [ID3D11PixelShader; 3],
    moving: [Option<Moving>; replay_av::inset::MAX_ACTIVE],
    converter: Converter,
    source: Option<Source>,
    background: Option<Back>,
    y: ID3D11PixelShader,
    uv: ID3D11PixelShader,
    blur: ID3D11PixelShader,
    stamp: [ID3D11PixelShader; 2],
    blend: ID3D11BlendState,
    assets: Vec<(Arc<Bitmap>, ID3D11ShaderResourceView)>,
}

impl Processor {
    fn new(size: (u32, u32)) -> Result<Self> {
        let gpu = Gpu::open(main_monitor())?;
        if gpu.software {
            return Err(Error::from(E_NOTIMPL));
        }
        let converter = Converter::new(&gpu, size, false, false, false, false)?;
        let shader = |bytes: &[u8]| -> Result<ID3D11PixelShader> {
            let mut s = None;
            unsafe {
                gpu.device.CreatePixelShader(bytes, None, Some(&mut s))?;
            }
            s.ok_or(Error::from(E_POINTER))
        };
        let y = shader(include_bytes!(concat!(env!("OUT_DIR"), "/edit_y.cso")))?;
        let uv = shader(include_bytes!(concat!(env!("OUT_DIR"), "/edit_uv.cso")))?;
        let blur = shader(include_bytes!(concat!(env!("OUT_DIR"), "/edit_back.cso")))?;
        let stamp = [shader(include_bytes!(concat!(env!("OUT_DIR"), "/stamp_y.cso")))?, shader(include_bytes!(concat!(env!("OUT_DIR"), "/stamp_uv.cso")))?];
        let mut desc = D3D11_BLEND_DESC::default();
        desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            SrcBlend: D3D11_BLEND_ONE,
            DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOp: D3D11_BLEND_OP_ADD,
            SrcBlendAlpha: D3D11_BLEND_ONE,
            DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOpAlpha: D3D11_BLEND_OP_ADD,
            RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
        };
        let mut state = None;
        unsafe {
            gpu.device.CreateBlendState(&desc, Some(&mut state))?;
        }
        let blend = state.ok_or(Error::from(E_POINTER))?;
        let mosaic = [
            shader(include_bytes!(concat!(env!("OUT_DIR"), "/edit_tiles.cso")))?,
            shader(include_bytes!(concat!(env!("OUT_DIR"), "/edit_tiles_y.cso")))?,
            shader(include_bytes!(concat!(env!("OUT_DIR"), "/edit_tiles_uv.cso")))?,
        ];
        Ok(Self {
            priority: crate::pressure::YieldToCapture::new(),
            tiles: Tiles::default(),
            mosaic,
            moving: Default::default(),
            converter,
            source: None,
            background: None,
            y,
            uv,
            blur,
            stamp,
            blend,
            assets: Vec::new(),
        })
    }

    fn process(&mut self, source: &Frame, target: &mut Frame, shape: Shape, scene: &Scene) -> Result<()> {
        let cv = &mut self.converter;
        let (w, h) = cv.size;
        let f = source.get();
        let size = (f.width as u32, f.height as u32);
        let (sw, sh) = size;
        let (raw, slice) = source.texture().ok_or(Error::from(E_NOTIMPL))?;
        let (dst, place) = target.texture().ok_or(Error::from(E_NOTIMPL))?;
        let src = unsafe { ID3D11Texture2D::from_raw_borrowed(&raw) }.ok_or(Error::from(E_POINTER))?;
        let dst = unsafe { ID3D11Texture2D::from_raw_borrowed(&dst) }.ok_or(Error::from(E_POINTER))?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe {
            src.GetDesc(&mut desc);
        }
        if desc.Format != DXGI_FORMAT_NV12
            || sw > desc.Width
            || sh > desc.Height
            || sw & 1 != 0
            || sh & 1 != 0
            || f.color_range == replay_av::sys::AVCOL_RANGE_JPEG
            || f.color_trc == replay_av::sys::AVCOL_TRC_SMPTE2084
        {
            return Err(Error::from(E_NOTIMPL));
        }
        let visible = D3D11_BOX { right: sw, bottom: sh, back: 1, ..Default::default() };
        if size == (w, h) && scene.crop == WHOLE && scene.area == WHOLE && scene.grade == Grade::default() {
            unsafe {
                cv.gpu.context.CopySubresourceRegion(dst, place as u32, 0, 0, 0, src, slice as u32, Some(&visible));
            }
            return Ok(());
        }
        if self.source.as_ref().is_none_or(|v| v.size != size) {
            self.source = Some(Source::new(&cv.gpu, size)?);
        }
        let input = self.source.as_ref().unwrap();
        let n = cv.target(target)?;
        unsafe {
            cv.gpu.context.CopySubresourceRegion(&input.texture, 0, 0, 0, 0, src, slice as u32, Some(&visible));
        }
        let (wf, hf) = (w as f32, h as f32);
        let blur = shape == Shape::Blur && scene.area != WHOLE;
        let [x, y, width, height] = scene.area;
        let area = [x * wf, y * hf, width * wf, height * hf];
        let source = scene.crop;
        if area[2] <= 0. || area[3] <= 0. {
            return Err(Error::from(E_INVALIDARG));
        }
        let step = |pixels: f32, length: f32, out: f32| {
            if pixels * length > out * 1.15 { length * 0.286 / out } else { 0. }
        };
        let mut settings = Settings {
            source,
            area,
            output: [wf, hf, 1. / wf, 1. / hf],
            whole: [sw as f32, sh as f32, 0., 0.],
            light: fill(size, cv.size, 0.5),
            range: [blur as u8 as f32, step(sw as f32, source[2], area[2]), step(sh as f32, source[3], area[3]), 0.],
            pointer: scene.grade.factors(),
        };
        let views = |extra| [Some(input.planes[0].clone()), Some(input.planes[1].clone()), extra];
        let mut back = None;
        if blur {
            if self.background.is_none() {
                self.background = Some(Back::new(&cv.gpu, cv.size)?);
            }
            let b = self.background.as_ref().unwrap();
            settings.whole[2] = b.size.0 as f32;
            settings.whole[3] = b.size.1 as f32;
            cv.bind(settings, views(None));
            cv.draw(&b.target, &self.blur, b.size.0, b.size.1);
            cv.release();
            back = Some(b.view.clone());
        }
        cv.bind(settings, views(back));
        cv.draw(&cv.targets[n].luma, &self.y, w, h);
        cv.draw(&cv.targets[n].chroma, &self.uv, w / 2, h / 2);
        cv.release();
        Ok(())
    }

    fn overlay(&mut self, target: &Frame, scene: &Scene) -> Result<()> {
        if scene.stamps.is_empty() && scene.mosaics.is_empty() {
            return Ok(());
        }
        let cv = &mut self.converter;
        let n = cv.target(target)?;
        for &mosaic in &scene.mosaics {
            self.tiles.paint(cv, n, mosaic, &self.mosaic)?;
        }
        let (w, h) = (cv.size.0 as f32, cv.size.1 as f32);
        for (index, stamp) in scene.stamps.iter().enumerate() {
            let Some([x, y, bw, bh]) = stamp.bounds() else {
                continue;
            };
            let bitmap = &stamp.bitmap;
            let view = if let Some(slot) = scene.inserts.iter().position(|r| r.stamp == index) {
                Moving::refill(&mut self.moving[slot], &cv.gpu, bitmap)?
            } else if let Some((_, v)) = self.assets.iter().find(|(b, _)| Arc::ptr_eq(bitmap, b)) {
                v.clone()
            } else {
                let tex = cv.gpu.filled(bitmap.width, bitmap.height, DXGI_FORMAT_B8G8R8A8_UNORM, bitmap.width * 4, &bitmap.pixels)?;
                let view = cv.gpu.view(&tex)?;
                if self.assets.len() > 24 {
                    self.assets.clear();
                }
                self.assets.push((bitmap.clone(), view.clone()));
                view
            };
            cv.bind(
                Settings { source: stamp.rect, output: [w, h, 1. / w, 1. / h], range: [stamp.opacity.min(1.), 0., 0., 0.], ..Default::default() },
                [None, None, Some(view)],
            );
            unsafe {
                let c = &cv.gpu.context;
                c.OMSetBlendState(&self.blend, None, u32::MAX);
                for (i, target) in [&cv.targets[n].luma, &cv.targets[n].chroma].into_iter().enumerate() {
                    let (pw, ph) = if i == 0 { (w, h) } else { (w / 2., h / 2.) };
                    let viewport = D3D11_VIEWPORT { TopLeftX: x * pw, TopLeftY: y * ph, Width: bw * pw, Height: bh * ph, MaxDepth: 1.0, ..Default::default() };
                    c.OMSetRenderTargets(Some(&[Some(target.clone())]), None);
                    c.RSSetViewports(Some(&[viewport]));
                    c.PSSetShader(&self.stamp[i], None);
                    c.Draw(3, 0);
                }
                c.OMSetBlendState(None, None, u32::MAX);
            }
            cv.release();
        }
        Ok(())
    }
}

// SAFETY: converter owns the multithread-protected COM device for the
// lifetime of the processor. FFmpeg takes its own reference while in use.
unsafe impl VideoProcessor for Processor {
    fn device(&self) -> *mut c_void {
        self.converter.gpu.device.as_raw()
    }
    fn vendor(&self) -> u32 {
        self.converter.gpu.vendor
    }
    fn draw(&mut self, source: &Frame, target: &mut Frame, shape: Shape, scene: &Scene) -> replay_av::Result<()> {
        self.priority.before_frame();
        self.process(source, target, shape, scene)
            .and_then(|()| self.overlay(target, scene))
            .map_err(|e| replay_av::Error::new(format!("D3D11 video processor: {e}")))
    }
}
