//! Graphics cards, screens, and the conversion of a picture for the encoder.

#[path = "editing.rs"]
pub mod editing;
use replay_av::Frame;
use replay_core::ipc::Screen;
use std::ffi::c_void;
use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::{MONITORINFOF_PRIMARY, USER_DEFAULT_SCREEN_DPI};
use windows::core::{Error, Interface, Result};

/// WGC textures and DXGI output coordinates are physical pixels. Tests and
/// embedders may not have the application's per-monitor-V2 manifest.
pub struct PhysicalPixels(windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT);
pub fn physical_pixels() -> PhysicalPixels {
    use windows::Win32::UI::HiDpi::*;
    PhysicalPixels(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
}
impl Drop for PhysicalPixels {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            let _ = unsafe { windows::Win32::UI::HiDpi::SetThreadDpiAwarenessContext(self.0) };
        }
    }
}

/// The time of the performance counter in 100 ns units.
pub fn now() -> i64 {
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    static RATE: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    let rate = *RATE.get_or_init(|| unsafe {
        let mut f = 0;
        let _ = QueryPerformanceFrequency(&mut f);
        f.max(1)
    });
    let mut t = 0;
    let _ = unsafe { QueryPerformanceCounter(&mut t) };
    ticks(t, rate)
}

pub fn from_counter(t: i64) -> i64 {
    use windows::Win32::System::Performance::QueryPerformanceFrequency;
    let mut f = 0;
    let _ = unsafe { QueryPerformanceFrequency(&mut f) };
    ticks(t, f.max(1))
}

fn ticks(t: i64, rate: i64) -> i64 {
    if rate == 10_000_000 { t } else { (t as i128 * 10_000_000 / rate as i128) as i64 }
}

pub fn text(wide: &[u16]) -> String {
    String::from_utf16_lossy(&wide[..wide.iter().position(|c| *c == 0).unwrap_or(wide.len())])
}

#[derive(Clone)]
pub struct Gpu {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    pub vendor: u32,
    pub name: String,
    /// Windows' own renderer on the CPU, when there is no graphics card.
    pub software: bool,
}

// The context is protected by ID3D11Multithread.
unsafe impl Send for Gpu {}

impl Gpu {
    /// On the card that the screen is connected to. Anything else would send every picture from one card to the other.
    pub fn open(monitor: HMONITOR) -> Result<Self> {
        if let Some((adapter, _)) = output_of(monitor)
            && let Ok(gpu) = Self::on(Some(&adapter))
        {
            return Ok(gpu);
        }
        Self::on(None)
    }

    pub fn on(adapter: Option<&IDXGIAdapter1>) -> Result<Self> {
        unsafe {
            let adapter: Option<IDXGIAdapter> = adapter.map(|a| a.cast()).transpose()?;
            let kinds: &[D3D_DRIVER_TYPE] = if adapter.is_some() { &[D3D_DRIVER_TYPE_UNKNOWN] } else { &[D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] };
            let mut last = Error::from(E_FAIL);
            for kind in kinds {
                // The driver's helper threads cost more than this little work is worth.
                let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS;
                for flags in [flags | D3D11_CREATE_DEVICE_VIDEO_SUPPORT, flags, D3D11_CREATE_DEVICE_BGRA_SUPPORT] {
                    let (mut device, mut context) = (None, None);
                    let levels = [D3D_FEATURE_LEVEL_12_1, D3D_FEATURE_LEVEL_12_0, D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
                    let made = D3D11CreateDevice(
                        adapter.as_ref(),
                        *kind,
                        HMODULE::default(),
                        flags,
                        Some(&levels),
                        D3D11_SDK_VERSION,
                        Some(&mut device),
                        None,
                        Some(&mut context),
                    );
                    match made {
                        Ok(()) => {
                            let (device, context) = (device.unwrap(), context.unwrap());
                            let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
                            let about = device.cast::<IDXGIDevice>()?.GetAdapter()?.GetDesc()?;
                            let software = about.VendorId == 0x1414;
                            return Ok(Gpu { device, context, vendor: about.VendorId, name: text(&about.Description), software });
                        }
                        Err(e) => last = e,
                    }
                }
            }
            Err(last)
        }
    }

    /// Lets the recording go before the game. Costs the game some frames, so it is a choice.
    pub fn hurry(&self) {
        let _ = unsafe { self.device.cast::<IDXGIDevice>().and_then(|d| d.SetGPUThreadPriority(5)) };
    }

    pub fn texture(&self, width: u32, height: u32, format: DXGI_FORMAT, usage: D3D11_USAGE, bind: i32, access: i32) -> Result<ID3D11Texture2D> {
        let about = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: usage,
            BindFlags: bind as u32,
            CPUAccessFlags: access as u32,
            MiscFlags: 0,
        };
        let mut t = None;
        unsafe { self.device.CreateTexture2D(&about, None, Some(&mut t))? };
        Ok(t.unwrap())
    }

    /// A texture with these pixels.
    pub fn filled(&self, width: u32, height: u32, format: DXGI_FORMAT, row: u32, data: &[u8]) -> Result<ID3D11Texture2D> {
        let t = self.texture(width, height, format, D3D11_USAGE_DEFAULT, D3D11_BIND_SHADER_RESOURCE.0, 0)?;
        unsafe { self.context.UpdateSubresource(&t, 0, None, data.as_ptr() as _, row, 0) };
        Ok(t)
    }

    pub fn view(&self, t: &ID3D11Texture2D) -> Result<ID3D11ShaderResourceView> {
        let mut v = None;
        unsafe { self.device.CreateShaderResourceView(t, None, Some(&mut v))? };
        Ok(v.unwrap())
    }

    /// Reads a texture back. Slow, for screenshots and tests. Returns tightly packed rows.
    pub fn read(&self, t: &ID3D11Texture2D, bytes_per_pixel: usize) -> Result<Vec<u8>> {
        unsafe {
            let mut about = D3D11_TEXTURE2D_DESC::default();
            t.GetDesc(&mut about);
            let copy = self.texture(about.Width, about.Height, about.Format, D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0)?;
            self.context.CopyResource(&copy, t);
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            self.context.Map(&copy, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
            let (row, rows) = (about.Width as usize * bytes_per_pixel, about.Height as usize);
            let mut out = Vec::with_capacity(row * rows);
            for y in 0..rows {
                out.extend_from_slice(std::slice::from_raw_parts((map.pData as *const u8).add(y * map.RowPitch as usize), row));
            }
            self.context.Unmap(&copy, 0);
            Ok(out)
        }
    }
}

/// The card and the connector of a screen.
pub fn output_of(monitor: HMONITOR) -> Option<(IDXGIAdapter1, IDXGIOutput)> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        for a in 0.. {
            let Ok(adapter) = factory.EnumAdapters1(a) else { break };
            for o in 0.. {
                let Ok(output) = adapter.EnumOutputs(o) else { break };
                if output.GetDesc().is_ok_and(|d| d.Monitor == monitor) {
                    return Some((adapter, output));
                }
            }
        }
        None
    }
}

/// Whether the screen shows HDR now, and the brightness that ordinary white has there, in units of 80 nits.
pub fn hdr_of(monitor: HMONITOR) -> (bool, f32, f32) {
    let on = output_of(monitor).and_then(|(_, o)| o.cast::<IDXGIOutput6>().ok()).and_then(|o| unsafe { o.GetDesc1() }.ok());
    match on {
        Some(d) if d.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 => {
            let white = white_level(monitor).unwrap_or(200.0);
            (true, white / 80.0, (d.MaxLuminance.clamp(400.0, 4000.0) / white).max(1.1))
        }
        _ => (false, 1.0, 1.0),
    }
}

fn paths() -> Vec<DISPLAYCONFIG_PATH_INFO> {
    unsafe {
        let (mut p, mut m) = (0, 0);
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut p, &mut m).is_err() {
            return Vec::new();
        }
        let (mut list, mut modes) = (vec![DISPLAYCONFIG_PATH_INFO::default(); p as usize], vec![DISPLAYCONFIG_MODE_INFO::default(); m as usize]);
        if QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut p, list.as_mut_ptr(), &mut m, modes.as_mut_ptr(), None).is_err() {
            return Vec::new();
        }
        list.truncate(p as usize);
        list
    }
}

/// The display path that shows a device such as `\\.\DISPLAY1`.
fn path_of(paths: &[DISPLAYCONFIG_PATH_INFO], device: &str) -> Option<DISPLAYCONFIG_PATH_INFO> {
    paths.iter().copied().find(|p| unsafe {
        let mut name = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
        name.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
            size: size_of_val(&name) as u32,
            adapterId: p.sourceInfo.adapterId,
            id: p.sourceInfo.id,
        };
        DisplayConfigGetDeviceInfo(&mut name.header) == 0 && text(&name.viewGdiDeviceName) == device
    })
}

/// One snapshot of the physical display paths when opening a group.
/// Do not assume every attached display uses the same card.
pub(crate) fn screen_adapters(monitors: &[HMONITOR]) -> Vec<Option<((u32, i32), (u32, u32))>> {
    let _scope = physical_pixels();
    let active = paths();
    monitors
        .iter()
        .map(|m| {
            let (rect, name, _) = info(*m)?;
            let luid = path_of(&active, &name)?.sourceInfo.adapterId;
            Some(((luid.LowPart, luid.HighPart), ((rect.right - rect.left).try_into().ok()?, (rect.bottom - rect.top).try_into().ok()?)))
        })
        .collect()
}

fn white_level(monitor: HMONITOR) -> Option<f32> {
    let p = path_of(&paths(), &info(monitor)?.1)?;
    unsafe {
        let mut level = DISPLAYCONFIG_SDR_WHITE_LEVEL::default();
        level.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
            size: size_of_val(&level) as u32,
            adapterId: p.targetInfo.adapterId,
            id: p.targetInfo.id,
        };
        (DisplayConfigGetDeviceInfo(&mut level.header) == 0).then_some(level.SDRWhiteLevel as f32 / 1000.0 * 80.0)
    }
}

/// Its place on the desktop, its device name and whether it is the main one.
pub fn info(monitor: HMONITOR) -> Option<(RECT, String, bool)> {
    unsafe {
        let mut i = MONITORINFOEXW::default();
        i.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        GetMonitorInfoW(monitor, &mut i as *mut _ as *mut MONITORINFO)
            .as_bool()
            .then(|| (i.monitorInfo.rcMonitor, text(&i.szDevice), i.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0))
    }
}

pub fn monitors() -> Vec<HMONITOR> {
    unsafe extern "system" fn add(m: HMONITOR, _: HDC, _: *mut RECT, list: LPARAM) -> windows::core::BOOL {
        unsafe { (*(list.0 as *mut Vec<HMONITOR>)).push(m) };
        true.into()
    }
    let mut list: Vec<HMONITOR> = Vec::new();
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(add), LPARAM(&mut list as *mut _ as isize)) };
    list
}

pub fn main_monitor() -> HMONITOR {
    unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) }
}

/// Resolve persistent display identifiers separately from HDR/adapter
/// diagnostics. Building a DXGI factory for every heartbeat can serialize
/// with the driver on the same desktop as the capture session.
fn identity(active: &[DISPLAYCONFIG_PATH_INFO], device: &str) -> (String, String) {
    let (mut id, mut name) = (device.to_owned(), String::new());
    if let Some(p) = path_of(active, device) {
        unsafe {
            let mut t = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
            t.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                size: size_of_val(&t) as u32,
                adapterId: p.targetInfo.adapterId,
                id: p.targetInfo.id,
            };
            if DisplayConfigGetDeviceInfo(&mut t.header) == 0 {
                name = text(&t.monitorFriendlyDeviceName);
                let path = text(&t.monitorDevicePath);
                if !path.is_empty() {
                    id = path;
                }
            }
        }
    }
    if name.is_empty() {
        name = device.trim_start_matches(r"\\.\").into();
    }
    (id, name)
}

pub fn find_screen(id: &str) -> Option<HMONITOR> {
    let active = paths();
    monitors().into_iter().find(|m| {
        let Some((_, device, _)) = info(*m) else { return false };
        device.eq_ignore_ascii_case(id) || identity(&active, &device).0.eq_ignore_ascii_case(id)
    })
}

/// Screens with a name that stays the same when another one is plugged in.
pub fn screens() -> Vec<(HMONITOR, Screen)> {
    let _coordinates = physical_pixels();
    let active = paths();
    monitors()
        .into_iter()
        .filter_map(|m| {
            let (r, device, main) = info(m)?;
            let (id, name) = identity(&active, &device);
            Some((
                m,
                Screen {
                    origin: (r.left, r.top),
                    id,
                    name,
                    width: (r.right - r.left) as u32,
                    height: (r.bottom - r.top) as u32,
                    hz: refresh_of(&device),
                    main,
                    hdr: hdr_of(m).0,
                },
            ))
        })
        .collect()
}

pub fn refresh_of(device: &str) -> u32 {
    let wide: Vec<u16> = device.encode_utf16().chain([0]).collect();
    let mut mode = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
    unsafe {
        if EnumDisplaySettingsW(windows::core::PCWSTR(wide.as_ptr()), ENUM_CURRENT_SETTINGS, &mut mode).as_bool() && mode.dmDisplayFrequency > 1 {
            mode.dmDisplayFrequency
        } else {
            60
        }
    }
}

pub fn scale_of(monitor: HMONITOR) -> f32 {
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    let (mut x, mut y) = (0, 0);
    match unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) } {
        Ok(()) => x as f32 / USER_DEFAULT_SCREEN_DPI as f32,
        Err(_) => 1.0,
    }
}

/// The mouse pointer, for sources that do not draw it themselves.
#[derive(Clone)]
pub struct Pointer {
    pub shape: ID3D11ShaderResourceView,
    pub flip: ID3D11ShaderResourceView,
    pub size: (u32, u32),
}

/// Where the picture comes from and how it has to be read.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Look {
    /// The whole texture as people see it, turned upright.
    pub whole: (u32, u32),
    /// The wanted part of it: left, top, width, height.
    pub part: (i32, i32, u32, u32),
    /// Quarter turns.
    pub turn: u32,
    /// Linear light, where 1 is 80 nits.
    pub linear: bool,
    pub white: f32,
    pub peak: f32,
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Default)]
struct Settings {
    source: [f32; 4],
    output: [f32; 4],
    area: [f32; 4],
    pointer: [f32; 4],
    whole: [f32; 4],
    light: [f32; 4],
    range: [f32; 4],
}

struct Target {
    texture: ID3D11Texture2D,
    slice: u32,
    luma: ID3D11RenderTargetView,
    chroma: ID3D11RenderTargetView,
}

/// Draws the picture of a source as luma and chroma.
pub struct Converter {
    gpu: Gpu,
    corner: ID3D11VertexShader,
    luma: ID3D11PixelShader,
    chroma: ID3D11PixelShader,
    plain: ID3D11PixelShader,
    smooth: ID3D11SamplerState,
    settings: ID3D11Buffer,
    sent: Settings,
    raster: ID3D11RasterizerState,
    sources: Vec<(ID3D11Texture2D, ID3D11ShaderResourceView)>,
    targets: Vec<Target>,
    pub size: (u32, u32),
    stretch: bool,
    ten_bit: bool,
    hdr: bool,
    /// For encoders that read from memory.
    memory: Option<Memory>,
}

struct Memory {
    planes: [(ID3D11Texture2D, ID3D11RenderTargetView); 2],
    copies: [ID3D11Texture2D; 2],
}

/// The largest area with the shape of the source. Even numbers, because one colour stands for 2x2 pixels.
pub fn fit(source: (u32, u32), video: (u32, u32)) -> [f32; 4] {
    let w = (video.1 as u64 * source.0 as u64 / source.1.max(1) as u64).min(video.0 as u64) as u32 & !1;
    let h = (video.0 as u64 * source.1 as u64 / source.0.max(1) as u64).min(video.1 as u64) as u32 & !1;
    // A difference of a few lines comes from rounding and is not worth a bar.
    let w = if video.0 - w <= 4 { video.0 } else { w };
    let h = if video.1 - h <= 4 { video.1 } else { h };
    [((video.0 - w) / 2 & !1) as f32, ((video.1 - h) / 2 & !1) as f32, w as f32, h as f32]
}

impl Converter {
    pub fn new(gpu: &Gpu, size: (u32, u32), stretch: bool, ten_bit: bool, hdr: bool, in_memory: bool) -> Result<Self> {
        unsafe {
            let d = &gpu.device;
            let (mut corner, mut luma, mut chroma, mut plain, mut smooth, mut settings, mut raster) = (None, None, None, None, None, None, None);
            d.CreateVertexShader(include_bytes!(concat!(env!("OUT_DIR"), "/corner.cso")), None, Some(&mut corner))?;
            d.CreatePixelShader(include_bytes!(concat!(env!("OUT_DIR"), "/luma.cso")), None, Some(&mut luma))?;
            d.CreatePixelShader(include_bytes!(concat!(env!("OUT_DIR"), "/chroma.cso")), None, Some(&mut chroma))?;
            d.CreatePixelShader(include_bytes!(concat!(env!("OUT_DIR"), "/plain.cso")), None, Some(&mut plain))?;
            let about = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_LINEAR_MIP_POINT,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MaxLOD: f32::MAX,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                ..Default::default()
            };
            d.CreateSamplerState(&about, Some(&mut smooth))?;
            let about = D3D11_BUFFER_DESC {
                ByteWidth: size_of::<Settings>() as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            d.CreateBuffer(&about, None, Some(&mut settings))?;
            let about = D3D11_RASTERIZER_DESC { FillMode: D3D11_FILL_SOLID, CullMode: D3D11_CULL_NONE, DepthClipEnable: true.into(), ..Default::default() };
            d.CreateRasterizerState(&about, Some(&mut raster))?;
            let memory = if in_memory {
                let formats = if ten_bit || hdr { [DXGI_FORMAT_R16_UNORM, DXGI_FORMAT_R16G16_UNORM] } else { [DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8G8_UNORM] };
                let plane = |n: usize| -> Result<(ID3D11Texture2D, ID3D11RenderTargetView)> {
                    let t = gpu.texture(size.0 >> n, size.1 >> n, formats[n], D3D11_USAGE_DEFAULT, D3D11_BIND_RENDER_TARGET.0, 0)?;
                    let mut v = None;
                    d.CreateRenderTargetView(&t, None, Some(&mut v))?;
                    Ok((t, v.unwrap()))
                };
                let copy = |n: usize| gpu.texture(size.0 >> n, size.1 >> n, formats[n], D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0);
                Some(Memory { planes: [plane(0)?, plane(1)?], copies: [copy(0)?, copy(1)?] })
            } else {
                None
            };
            Ok(Converter {
                gpu: gpu.clone(),
                corner: corner.unwrap(),
                luma: luma.unwrap(),
                chroma: chroma.unwrap(),
                plain: plain.unwrap(),
                smooth: smooth.unwrap(),
                settings: settings.unwrap(),
                sent: Settings { range: [-1.0; 4], ..Default::default() },
                raster: raster.unwrap(),
                sources: Vec::new(),
                targets: Vec::new(),
                size,
                stretch,
                ten_bit,
                hdr,
                memory,
            })
        }
    }

    fn source(&mut self, t: &ID3D11Texture2D) -> Result<ID3D11ShaderResourceView> {
        if let Some((_, v)) = self.sources.iter().find(|(s, _)| s == t) {
            return Ok(v.clone());
        }
        // Windows hands out the same few textures again and again. More means that the old ones are gone.
        if self.sources.len() >= 8 {
            self.sources.clear();
        }
        let v = self.gpu.view(t)?;
        self.sources.push((t.clone(), v.clone()));
        Ok(v)
    }

    fn target(&mut self, frame: &Frame) -> Result<usize> {
        let (raw, slice) = frame.texture().ok_or(Error::from(E_INVALIDARG))?;
        if let Some(n) = self.targets.iter().position(|t| t.texture.as_raw() == raw && t.slice == slice as u32) {
            return Ok(n);
        }
        if self.targets.len() >= 64 {
            self.targets.clear();
        }
        unsafe {
            let texture = ID3D11Texture2D::from_raw_borrowed(&raw).ok_or(Error::from(E_POINTER))?.clone();
            let formats =
                if self.ten_bit || self.hdr { [DXGI_FORMAT_R16_UNORM, DXGI_FORMAT_R16G16_UNORM] } else { [DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8G8_UNORM] };
            let plane = |format| -> Result<ID3D11RenderTargetView> {
                let mut about = D3D11_RENDER_TARGET_VIEW_DESC { Format: format, ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D, ..Default::default() };
                if slice > 0 {
                    about.ViewDimension = D3D11_RTV_DIMENSION_TEXTURE2DARRAY;
                    about.Anonymous.Texture2DArray = D3D11_TEX2D_ARRAY_RTV { MipSlice: 0, FirstArraySlice: slice as u32, ArraySize: 1 };
                }
                let mut v = None;
                self.gpu.device.CreateRenderTargetView(&texture, Some(&about), Some(&mut v))?;
                Ok(v.unwrap())
            };
            let (luma, chroma) = (plane(formats[0])?, plane(formats[1])?);
            self.targets.push(Target { texture, slice: slice as u32, luma, chroma });
            Ok(self.targets.len() - 1)
        }
    }

    fn prepare(&mut self, picture: &ID3D11Texture2D, look: &Look, pointer: Option<(&Pointer, (i32, i32))>, hdr: bool) -> Result<()> {
        let view = self.source(picture)?;
        let (w, h) = self.size;
        let area = if self.stretch { [0.0, 0.0, w as f32, h as f32] } else { fit((look.part.2, look.part.3), self.size) };
        let exact = area[2] as u32 == look.part.2 && area[3] as u32 == look.part.3;
        let range = if self.ten_bit || self.hdr { [1023.0, 64.0, 876.0, 896.0] } else { [255.0, 16.0, 219.0, 224.0] };
        let p = pointer.map_or([0.0; 4], |(p, at)| [at.0 as f32, at.1 as f32, p.size.0 as f32, p.size.1 as f32]);
        let s = Settings {
            source: [look.part.0 as f32, look.part.1 as f32, look.part.2 as f32, look.part.3 as f32],
            output: [w as f32, h as f32, 1.0 / w as f32, 1.0 / h as f32],
            area,
            pointer: p,
            whole: [look.whole.0 as f32, look.whole.1 as f32, look.turn as f32, exact as u32 as f32],
            light: [look.linear as u32 as f32, hdr as u32 as f32, look.white, look.peak],
            range,
        };
        self.bind(s, [Some(view), pointer.map(|p| p.0.shape.clone()), pointer.map(|p| p.0.flip.clone())]);
        Ok(())
    }

    fn bind(&mut self, s: Settings, textures: [Option<ID3D11ShaderResourceView>; 3]) {
        unsafe {
            let c = &self.gpu.context;
            if s != self.sent {
                c.UpdateSubresource(&self.settings, 0, None, &s as *const _ as *const c_void, 0, 0);
                self.sent = s;
            }
            c.IASetInputLayout(None);
            c.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            c.VSSetShader(&self.corner, None);
            c.RSSetState(&self.raster);
            c.OMSetBlendState(None, None, u32::MAX);
            c.OMSetDepthStencilState(None, 0);
            c.PSSetConstantBuffers(0, Some(&[Some(self.settings.clone())]));
            c.PSSetSamplers(0, Some(&[Some(self.smooth.clone())]));
            c.PSSetShaderResources(0, Some(&textures));
        }
    }

    fn draw(&self, view: &ID3D11RenderTargetView, shader: &ID3D11PixelShader, width: u32, height: u32) {
        unsafe {
            let c = &self.gpu.context;
            c.OMSetRenderTargets(Some(&[Some(view.clone())]), None);
            c.RSSetViewports(Some(&[D3D11_VIEWPORT { Width: width as f32, Height: height as f32, MaxDepth: 1.0, ..Default::default() }]));
            c.PSSetShader(shader, None);
            c.Draw(3, 0);
        }
    }

    fn release(&self) {
        unsafe {
            self.gpu.context.PSSetShaderResources(0, Some(&[None, None, None]));
            self.gpu.context.OMSetRenderTargets(None, None);
        }
    }

    /// Draws the picture into a frame of the encoder.
    pub fn convert(&mut self, picture: &ID3D11Texture2D, look: &Look, pointer: Option<(&Pointer, (i32, i32))>, frame: &mut Frame) -> Result<()> {
        self.prepare(picture, look, pointer, self.hdr)?;
        let (w, h) = self.size;
        if let Some(m) = &self.memory {
            self.draw(&m.planes[0].1, &self.luma, w, h);
            self.draw(&m.planes[1].1, &self.chroma, w / 2, h / 2);
            self.release();
            return self.download(frame);
        }
        let n = self.target(frame)?;
        self.draw(&self.targets[n].luma, &self.luma, w, h);
        self.draw(&self.targets[n].chroma, &self.chroma, w / 2, h / 2);
        self.release();
        // The encoder runs on another thread, and the source wants its texture back.
        unsafe { self.gpu.context.Flush() };
        Ok(())
    }

    fn download(&self, frame: &mut Frame) -> Result<()> {
        let m = self.memory.as_ref().unwrap();
        let wide = 1 + (self.ten_bit || self.hdr) as usize;
        let c = &self.gpu.context;
        let f = frame.get_mut();
        unsafe {
            for n in 0..2 {
                c.CopyResource(&m.copies[n], &m.planes[n].0);
            }
            for n in 0..2 {
                let mut map = D3D11_MAPPED_SUBRESOURCE::default();
                c.Map(&m.copies[n], 0, D3D11_MAP_READ, 0, Some(&mut map))?;
                // Both planes have rows of the same length: half as many colours, but two values each.
                let (row, rows) = (self.size.0 as usize * wide, (self.size.1 >> n) as usize);
                for y in 0..rows {
                    std::ptr::copy_nonoverlapping((map.pData as *const u8).add(y * map.RowPitch as usize), f.data[n].add(y * f.linesize[n] as usize), row);
                }
                c.Unmap(&m.copies[n], 0);
            }
        }
        Ok(())
    }

    /// The picture as an ordinary BGRA texture, for screenshots.
    pub fn plain(&mut self, picture: &ID3D11Texture2D, look: &Look, pointer: Option<(&Pointer, (i32, i32))>) -> Result<ID3D11Texture2D> {
        self.prepare(picture, look, pointer, false)?;
        let out = self.gpu.texture(
            self.size.0,
            self.size.1,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_USAGE_DEFAULT,
            D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0,
            0,
        )?;
        let mut view = None;
        unsafe { self.gpu.device.CreateRenderTargetView(&out, None, Some(&mut view))? };
        self.draw(&view.unwrap(), &self.plain, self.size.0, self.size.1);
        self.release();
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use replay_av::sys::{AV_PIX_FMT_NV12, AV_PIX_FMT_P010LE};

    fn look(w: u32, h: u32) -> Look {
        Look { whole: (w, h), part: (0, 0, w, h), turn: 0, linear: false, white: 1.0, peak: 1.0 }
    }

    fn colour(gpu: &Gpu, w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 4]) -> ID3D11Texture2D {
        let data: Vec<u8> = (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).flat_map(|(x, y)| f(x, y)).collect();
        gpu.filled(w, h, DXGI_FORMAT_B8G8R8A8_UNORM, w * 4, &data).unwrap()
    }

    fn convert(gpu: &Gpu, t: &ID3D11Texture2D, look: &Look, size: (u32, u32), stretch: bool, deep: (bool, bool)) -> (Vec<u16>, Vec<(u16, u16)>) {
        let mut c = Converter::new(gpu, size, stretch, deep.0, deep.1, true).unwrap();
        let wide = deep.0 || deep.1;
        let mut f = Frame::picture(size.0 as i32, size.1 as i32, if wide { AV_PIX_FMT_P010LE } else { AV_PIX_FMT_NV12 }).unwrap();
        c.convert(t, look, None, &mut f).unwrap();
        let g = f.get();
        let at = |plane: usize, x: usize, y: usize| unsafe {
            let row = g.data[plane].add(y * g.linesize[plane] as usize);
            if wide { *(row as *const u16).add(x) >> 6 } else { *row.add(x) as u16 }
        };
        let (w, h) = (size.0 as usize, size.1 as usize);
        let y = (0..w * h).map(|n| at(0, n % w, n / w)).collect();
        let uv = (0..w * h / 4).map(|n| (at(1, n % (w / 2) * 2, n / (w / 2)), at(1, n % (w / 2) * 2 + 1, n / (w / 2)))).collect();
        (y, uv)
    }

    #[test]
    fn private_border_cannot_bleed_into_a_scaled_selection() {
        let gpu = Gpu::on(None).unwrap();
        // A red field surrounds a black selection with odd offsets.
        let t = colour(&gpu, 100, 80, |x, y| if (13..77).contains(&x) && (17..49).contains(&y) { [0, 0, 0, 255] } else { [0, 0, 255, 255] });
        let mut src = look(100, 80);
        src.part = (13, 17, 64, 32);
        for size in [(64, 32), (320, 168), (160, 80), (40, 20)] {
            for stretch in [true, false] {
                let (y, uv) = convert(&gpu, &t, &src, size, stretch, (false, false));
                assert!(y.iter().all(|&v| v == 16), "luma leaked {size:?}");
                assert!(uv.iter().all(|&v| v == (128, 128)), "chroma leaked {size:?}");
            }
        }
    }

    #[test]
    fn colours_match_bt709() {
        let gpu = Gpu::on(None).unwrap();
        println!("  > {} (software: {})", gpu.name, gpu.software);
        // The values of the standard: white, black, red, green, blue.
        for (bgra, want) in [
            ([255, 255, 255, 255], (235, 128, 128)),
            ([0, 0, 0, 255], (16, 128, 128)),
            ([0, 0, 255, 255], (63, 102, 240)),
            ([0, 255, 0, 255], (173, 42, 26)),
            ([255, 0, 0, 255], (32, 240, 118)),
        ] {
            let t = colour(&gpu, 16, 16, |_, _| bgra);
            let (y, uv) = convert(&gpu, &t, &look(16, 16), (16, 16), false, (false, false));
            let close = |a: u16, b: u16| a.abs_diff(b) <= 1;
            assert!(close(y[40], want.0) && close(uv[10].0, want.1) && close(uv[10].1, want.2), "{bgra:?}: {} {:?}, wanted {want:?}", y[40], uv[10]);
            let (y, uv) = convert(&gpu, &t, &look(16, 16), (16, 16), false, (true, false));
            assert!(y[40].abs_diff(want.0 * 4) <= 4 && uv[10].0.abs_diff(want.1 * 4) <= 4, "10 bit {bgra:?}: {} {:?}", y[40], uv[10]);
        }
    }

    #[test]
    fn one_to_one_is_exact() {
        let gpu = Gpu::on(None).unwrap();
        let t = colour(&gpu, 64, 32, |x, y| if (x + y) % 2 == 0 { [255; 4] } else { [0, 0, 0, 255] });
        let (y, _) = convert(&gpu, &t, &look(64, 32), (64, 32), false, (false, false));
        for (n, v) in y.iter().enumerate() {
            assert_eq!(*v, if (n % 64 + n / 64) % 2 == 0 { 235 } else { 16 }, "pixel {n}");
        }
    }

    #[test]
    fn bars_turns_and_parts() {
        let gpu = Gpu::on(None).unwrap();
        // 4:3 into 16:9 leaves bars left and right.
        let white = colour(&gpu, 64, 48, |_, _| [255; 4]);
        let (y, _) = convert(&gpu, &white, &look(64, 48), (128, 72), false, (false, false));
        assert_eq!((y[36 * 128], y[36 * 128 + 64], y[36 * 128 + 127]), (16, 235, 16));
        let (y, _) = convert(&gpu, &white, &look(64, 48), (128, 72), true, (false, false));
        assert_eq!((y[36 * 128], y[36 * 128 + 127]), (235, 235));
        // A screen on its side: the texture lies, people see it standing. Its left column is the bottom row of the texture... turned.
        let t = colour(&gpu, 48, 32, |_, y| if y >= 24 { [255; 4] } else { [0, 0, 0, 255] });
        let turned = Look { whole: (32, 48), part: (0, 0, 32, 48), turn: 1, ..look(32, 48) };
        let (y, _) = convert(&gpu, &t, &turned, (32, 48), false, (false, false));
        assert_eq!((y[2], y[30], y[47 * 32 + 2], y[47 * 32 + 30]), (235, 16, 235, 16));
        // Only the right half.
        let t = colour(&gpu, 64, 32, |x, _| if x >= 32 { [255; 4] } else { [0, 0, 0, 255] });
        let part = Look { part: (32, 0, 32, 32), ..look(64, 32) };
        let (y, _) = convert(&gpu, &t, &part, (32, 32), false, (false, false));
        assert!(y.iter().all(|v| *v == 235));
    }

    #[test]
    fn hdr_becomes_a_normal_picture_or_stays_hdr() {
        let gpu = Gpu::on(None).unwrap();
        let half = |v: f32| -> [u8; 2] {
            // Enough of a half float for the numbers used here.
            let b = v.to_bits();
            if v == 0.0 { [0, 0] } else { ((((b >> 16) & 0x8000) | ((((b >> 23) & 0xFF) - 112) << 10) | ((b >> 13) & 0x3FF)) as u16).to_le_bytes() }
        };
        let scene = |v: f32| {
            let px: Vec<u8> = [v, v, v, 1.0].into_iter().flat_map(half).collect();
            gpu.filled(16, 16, DXGI_FORMAT_R16G16B16A16_FLOAT, 128, &px.repeat(256)).unwrap()
        };
        let hdr = Look { linear: true, white: 2.5, peak: 5.0, ..look(16, 16) };
        // The brightness of a white window on an HDR desktop is white in an ordinary video, and black stays black.
        let luma = |v: f32| convert(&gpu, &scene(v), &hdr, (16, 16), false, (false, false)).0[40];
        assert_eq!(luma(0.0), 16);
        assert!(luma(2.5) >= 222, "{}", luma(2.5));
        assert!(luma(12.5) >= 234, "{}", luma(12.5));
        assert!(luma(1.0) < luma(2.0) && luma(2.0) < luma(2.5) && luma(2.5) < luma(6.0) && luma(6.0) < luma(12.5));
        // 200 nits are 0.579 on the PQ curve, 10 bits limited: 64 + 876 * 0.579.
        let (y, uv) = convert(&gpu, &scene(2.5), &hdr, (16, 16), false, (true, true));
        assert!(y[40].abs_diff(571) <= 3, "{}", y[40]);
        assert!(uv[10].0.abs_diff(512) <= 1 && uv[10].1.abs_diff(512) <= 1);
    }

    #[test]
    fn smaller_pictures_keep_their_brightness() {
        let gpu = Gpu::on(None).unwrap();
        // Thin lines turn into grey and not into a pattern.
        let t = colour(&gpu, 256, 128, |x, _| if x % 2 == 0 { [255; 4] } else { [0, 0, 0, 255] });
        let (y, _) = convert(&gpu, &t, &look(256, 128), (128, 64), false, (false, false));
        let middle = &y[128 * 20 + 10..128 * 20 + 110];
        assert!(middle.iter().all(|v| (115..=136).contains(v)), "{middle:?}");
    }

    #[test]
    fn screens_are_found() {
        let list = screens();
        println!("  > {:?}", list.iter().map(|s| &s.1).collect::<Vec<_>>());
        assert!(list.iter().filter(|s| s.1.main).count() <= 1);
    }

    #[test]
    fn the_fit_is_even_and_centred() {
        assert_eq!(fit((1568, 1080), (3840, 2160)), [352.0, 0.0, 3136.0, 2160.0]);
        assert_eq!(fit((2560, 1080), (1920, 1080)), [0.0, 134.0, 1920.0, 810.0]);
        assert_eq!(fit((1366, 768), (1366, 768)), [0.0, 0.0, 1366.0, 768.0]);
    }
}
