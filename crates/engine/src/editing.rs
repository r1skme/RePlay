//! Hardware decode, composition and encode on one adapter.
//! Decoder array slices may include padding. Copy only the visible picture
//! into a reusable two-plane texture or straight into the encoder surface.
use super::*;
use replay_av::{Progress, Render, Shape, VideoProcessor};

pub fn render(r: &Render, progress: Progress) -> replay_av::Result<u64> {
    replay_av::render_accelerated(r, progress, || {
        match Processor::new(r.size) {
            Ok(p) => Some(Box::new(p)),
            Err(e) => {
                replay_core::log!("Using memory export: {e}");
                None
            }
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
            unsafe { gpu.device.CreateShaderResourceView(&texture, Some(&about), Some(&mut view))?; }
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
        let size = ((size.0 / 24).max(8), (size.1 / 24).max(8));
        let texture = gpu.texture(size.0, size.1, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_USAGE_DEFAULT, (D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET).0, 0)?;
        let view = gpu.view(&texture)?;
        let mut target = None;
        unsafe { gpu.device.CreateRenderTargetView(&texture, None, Some(&mut target))?; }
        Ok(Self { view, target: target.ok_or(Error::from(E_POINTER))?, size })
    }
}

struct Processor {
    converter: Converter,
    source: Option<Source>,
    background: Option<Back>,
    y: ID3D11PixelShader,
    uv: ID3D11PixelShader,
    blur: ID3D11PixelShader,
}

impl Processor {
    fn new(size: (u32, u32)) -> Result<Self> {
        let gpu = Gpu::open(main_monitor())?;
        if gpu.software { return Err(Error::from(E_NOTIMPL)); }
        let converter = Converter::new(&gpu, size, false, false, false, false)?;
        let shader = |bytes: &[u8]| -> Result<ID3D11PixelShader> {
            let mut s = None;
            unsafe { gpu.device.CreatePixelShader(bytes, None, Some(&mut s))?; }
            s.ok_or(Error::from(E_POINTER))
        };
        let y = shader(include_bytes!(concat!(env!("OUT_DIR"), "/edit_y.cso")))?;
        let uv = shader(include_bytes!(concat!(env!("OUT_DIR"), "/edit_uv.cso")))?;
        let blur = shader(include_bytes!(concat!(env!("OUT_DIR"), "/edit_back.cso")))?;
        Ok(Self { converter, source: None, background: None, y, uv, blur })
    }

    fn process(&mut self, source: &Frame, target: &mut Frame, shape: Shape) -> Result<()> {
        let cv = &mut self.converter;
        let (w,h) = cv.size;
        let f = source.get();
        let size = (f.width as u32, f.height as u32);
        let (sw,sh) = size;
        let (raw, slice) = source.texture().ok_or(Error::from(E_NOTIMPL))?;
        let (dst, place) = target.texture().ok_or(Error::from(E_NOTIMPL))?;
        let src = unsafe { ID3D11Texture2D::from_raw_borrowed(&raw) }.ok_or(Error::from(E_POINTER))?;
        let dst = unsafe { ID3D11Texture2D::from_raw_borrowed(&dst) }.ok_or(Error::from(E_POINTER))?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { src.GetDesc(&mut desc); }
        if desc.Format != DXGI_FORMAT_NV12 || sw > desc.Width || sh > desc.Height || sw & 1 != 0 || sh & 1 != 0
            || f.color_range == replay_av::sys::AVCOL_RANGE_JPEG || f.color_trc == replay_av::sys::AVCOL_TRC_SMPTE2084 {
            return Err(Error::from(E_NOTIMPL));
        }
        let visible = D3D11_BOX { right: sw, bottom: sh, back: 1, ..Default::default() };
        if size == (w,h) {
            unsafe { cv.gpu.context.CopySubresourceRegion(dst, place as u32, 0,0,0, src, slice as u32, Some(&visible)); }
            return Ok(());
        }
        if self.source.as_ref().is_none_or(|v| v.size != size) {
            self.source = Some(Source::new(&cv.gpu, size)?);
        }
        let input = self.source.as_ref().unwrap();
        let n = cv.target(target)?;
        unsafe { cv.gpu.context.CopySubresourceRegion(&input.texture, 0, 0,0,0, src, slice as u32, Some(&visible)); }
        let fit = fit(size, cv.size);
        let (wf,hf) = (w as f32,h as f32);
        let full = [0.,0.,wf,hf];
        let blur = shape == Shape::Blur && fit != full;
        let (area,source) = match shape {
            Shape::Fill(place) => (full, fill(size, cv.size, place as f32)),
            _ => (fit, [0.,0.,1.,1.]),
        };
        if area[2] <= 0. || area[3] <= 0. { return Err(Error::from(E_INVALIDARG)); }
        let step = |pixels: f32, length: f32, out: f32| {
            if pixels * length > out * 1.15 { length * 0.286 / out } else { 0. }
        };
        let mut settings = Settings {
            source, area,
            output: [wf,hf,1./wf,1./hf],
            whole: [sw as f32,sh as f32,0.,0.],
            light: fill(size,cv.size,0.5),
            range: [blur as u8 as f32, step(sw as f32,source[2],area[2]), step(sh as f32,source[3],area[3]), 0.],
            ..Default::default()
        };
        let views = |extra| [Some(input.planes[0].clone()), Some(input.planes[1].clone()), extra];
        let mut back = None;
        if blur {
            if self.background.is_none() { self.background = Some(Back::new(&cv.gpu, cv.size)?); }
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
        cv.draw(&cv.targets[n].chroma, &self.uv, w/2, h/2);
        cv.release();
        Ok(())
    }
}

fn fill((sw,sh): (u32,u32), (w,h): (u32,u32), place: f32) -> [f32;4] {
    let ratio = w as f32 * sh as f32 / (h as f32 * sw as f32);
    let (x,y) = (ratio.min(1.), (1./ratio).min(1.));
    [(1.-x)*place.clamp(0.,1.), (1.-y)*0.5, x,y]
}

// SAFETY: converter owns the multithread-protected COM device for the
// lifetime of the processor. FFmpeg takes its own reference while in use.
unsafe impl VideoProcessor for Processor {
    fn device(&self) -> *mut c_void { self.converter.gpu.device.as_raw() }
    fn vendor(&self) -> u32 { self.converter.gpu.vendor }
    fn draw(&mut self, source: &Frame, target: &mut Frame, shape: Shape) -> replay_av::Result<()> {
        self.process(source, target, shape).map_err(|e| replay_av::Error::new(format!("D3D11 video processor: {e}")))
    }
}
