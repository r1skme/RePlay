//! Pictures of a screen or a window. Two ways lead there, and both only ask Windows: nothing is put into the game.

pub mod window;
use crate::gpu::{self, Gpu, Look, Pointer, now};
use replay_core::SECOND;
use replay_core::config::Method;
use std::time::Duration;
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Graphics::Capture::*;
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::{ClientToScreen, HMONITOR, MONITOR_DEFAULTTONEAREST, MonitorFromWindow};
use windows::Win32::System::Threading::*;
use windows::Win32::System::WinRT::Direct3D11::*;
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, IsIconic, IsWindow};
use windows::core::{Error, Interface, Result, factory};

/// A Windows event that closes itself.
#[derive(Debug)]
pub struct Signal(pub HANDLE);

unsafe impl Send for Signal {}
unsafe impl Sync for Signal {}

impl Signal {
    pub fn new(manual: bool) -> Result<Self> {
        Ok(Signal(unsafe { CreateEventW(None, manual, false, None)? }))
    }

    pub fn set(&self) {
        let _ = unsafe { SetEvent(self.0) };
    }

    pub(crate) fn wait_or_stop(&self, stop: &Signal) -> bool {
        unsafe { WaitForMultipleObjects(&[stop.0, self.0], false, INFINITE).0 == WAIT_OBJECT_0.0 + 1 }
    }
    pub fn is_set(&self) -> bool {
        unsafe { WaitForSingleObject(self.0, 0) == WAIT_OBJECT_0 }
    }
}

impl Drop for Signal {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Waits exactly without raising the timer speed of the whole PC.
pub struct Timer(HANDLE);

unsafe impl Send for Timer {}

impl Timer {
    pub fn new() -> Result<Self> {
        unsafe {
            let made = CreateWaitableTimerExW(None, None, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS.0);
            // Windows before 1803 only has the ordinary one.
            made.or_else(|_| CreateWaitableTimerExW(None, None, 0, TIMER_ALL_ACCESS.0)).map(Timer)
        }
    }

    /// A high-resolution deadline can be interrupted by either shutdown or a
    /// freshly captured texture. Does not change system timer resolution.
    fn until_arrival(&self, time: i64, stop: &Signal, arrived: &Signal) -> bool {
        let left = time - now();
        if left <= 0 {
            return true;
        }
        unsafe {
            if SetWaitableTimer(self.0, &-left, 0, None, None, false).is_ok() {
                WaitForMultipleObjects(&[stop.0, arrived.0, self.0], false, 2000) != WAIT_OBJECT_0
            } else {
                let ms = ((left + 9999) / 10000).clamp(1, 1000) as u32;
                WaitForMultipleObjects(&[stop.0, arrived.0], false, ms) != WAIT_OBJECT_0
            }
        }
    }

    /// False when `stop` came first.
    pub fn until(&self, time: i64, stop: &Signal) -> bool {
        let left = time - now();
        if left <= 0 {
            return true;
        }
        unsafe {
            if SetWaitableTimer(self.0, &-left, 0, None, None, false).is_err() {
                std::thread::sleep(Duration::from_millis((left / 10_000) as u64));
                return true;
            }
            WaitForMultipleObjects(&[self.0, stop.0], false, 2000) != WAIT_EVENT(WAIT_OBJECT_0.0 + 1)
        }
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Wanted {
    Screen(HMONITOR),
    Region(HMONITOR, replay_core::config::Crop),
    Window(HWND),
}

unsafe impl Send for Wanted {}

impl Wanted {
    pub fn monitor(&self) -> HMONITOR {
        match *self {
            Wanted::Screen(m) | Wanted::Region(m, _) => m,
            Wanted::Window(w) => unsafe { MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST) },
        }
    }
}

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Got {
    /// A new picture, and when Windows showed it.
    New(i64),
    /// Nothing until the time was over.
    Nothing,
    /// The screen is another one now, or the window is gone. Start again.
    Changed,
}

#[derive(Clone)]
pub struct Options {
    pub method: Method,
    pub cursor: bool,
    pub fps: f64,
    /// Keeps the light of an HDR screen instead of letting Windows cut it off.
    pub hdr: bool,
}

enum Kind {
    Graphics(Graphics),
    Duplicate(Box<Duplicate>),
}

pub struct Source {
    kind: Kind,
    gpu: Gpu,
    wanted: Wanted,
    options: Options,
    opened: i64,
    /// A picture came. Until then nobody knows whether this way works here.
    alive: bool,
}

/// A way to film that shows nothing for this long after its start never will.
const SILENT: i64 = SECOND * 3 / 2;

// WGC can move a separate hardware cursor into the desktop compositor
// even with pointer capture disabled. For clean Auto recordings, verify
// that DXGI actually supplies a separate cursor before using its frames.
fn prefer_duplication(wanted: Wanted, options: &Options) -> bool {
    matches!(wanted, Wanted::Screen(_) | Wanted::Region(..)) && options.method != Method::Wgc
}

impl Source {
    pub fn open(gpu: &Gpu, wanted: Wanted, options: &Options) -> Result<Self> {
        let kind = Self::choose(gpu, wanted, options)?;
        let source = Source { kind, gpu: gpu.clone(), wanted, options: options.clone(), opened: now(), alive: false };
        if !source.valid_area() {
            return Err(Error::new(E_INVALIDARG, "selected region no longer fits the display"));
        }
        Ok(source)
    }

    fn duplicate(gpu: &Gpu, wanted: Wanted, options: &Options, why: &str) -> Result<Kind> {
        let (Wanted::Screen(m) | Wanted::Region(m, _)) = wanted else { return Err(Error::new(E_NOTIMPL, "only screens can be duplicated")) };
        let mut d = Duplicate::open(gpu, m, options)?;
        if options.method == Method::Auto && !options.cursor {
            let first = d.wait(0, now() + SECOND / 10, &Signal::new(true)?)?;
            let Got::New(t) = first else { return Err(Error::new(E_NOTIMPL, "desktop cursor status unavailable")) };
            // A secondary display with no cursor must not force every
            // output onto WGC. Recheck on each delivered frame, including
            // the first frame after the pointer crosses displays.
            if d.may_have_pointer() {
                return Err(Error::new(E_NOTIMPL, "no separate desktop pointer"));
            }
            d.first = Some(t);
        }
        replay_core::log!("Screen capture: duplication{why}");
        Ok(Kind::Duplicate(Box::new(d)))
    }

    fn choose(gpu: &Gpu, wanted: Wanted, options: &Options) -> Result<Kind> {
        let duplicate = |why: &str| Self::duplicate(gpu, wanted, options, why);
        if prefer_duplication(wanted, options)
            && let Ok(s) = duplicate("")
        {
            return Ok(s);
        }
        match Graphics::open(gpu, wanted, options) {
            // Windows 10 draws a yellow border around the screen that nobody can turn off. The older way has none.
            Ok(g) if g.border && options.method == Method::Auto => match duplicate(", because this Windows would draw a border") {
                Ok(s) => Ok(s),
                Err(_) => Ok(Kind::Graphics(g)),
            },
            Ok(g) => Ok(Kind::Graphics(g)),
            Err(e) => {
                replay_core::log!("Windows.Graphics.Capture: {} ({:#010x})", e.message(), e.code().0);
                duplicate("")
            }
        }
    }

    /// Retire the old duplication before opening a replacement. DXGI
    /// permits one interface per process and display. The stale source
    /// must never force a working recorder onto a compositor capture.
    pub(crate) fn release_duplication(&mut self) {
        if let Kind::Duplicate(d) = &mut self.kind {
            d.let_go();
            d.first = None;
            d.source = None;
        }
    }

    pub fn name(&self) -> &'static str {
        match self.kind {
            Kind::Graphics(_) => "WGC",
            Kind::Duplicate(_) => "DXGI",
        }
    }

    /// Waits for a picture until `until`. One that comes before `earliest` may be skipped.
    pub fn wait(&mut self, earliest: i64, until: i64, stop: &Signal) -> Result<Got> {
        let got = match &mut self.kind {
            Kind::Graphics(g) => g.wait(until, stop),
            Kind::Duplicate(d) => d.wait(earliest, until, stop),
        }?;
        if self.options.method == Method::Auto
            && !self.options.cursor
            && matches!(got, Got::New(_))
            && let Kind::Duplicate(d) = &self.kind
            && d.may_have_pointer()
        {
            // A driver reset, another capture or a cursor mode change can
            // end hardware composition. Never feed a suspect frame to the
            // guide encoder. Keep the same clock and ring through fallback.
            let old = self.look().whole;
            self.kind = Kind::Graphics(Graphics::open(&self.gpu, self.wanted, &self.options)?);
            self.opened = now();
            self.alive = false;
            replay_core::log!("The desktop pointer is no longer separate. Using WGC for clean capture.");
            return Ok(if self.look().whole == old && self.valid_area() { Got::Nothing } else { Got::Changed });
        }
        match got {
            Got::New(_) => self.alive = true,
            Got::Nothing if !self.alive && now() - self.opened > SILENT => self.change()?,
            _ => {}
        }
        // A backend change or a driver reset can alter the physical size.
        // Never feed a texture with a stale selection to the video shader.
        if !self.valid_area() {
            return Ok(Got::Changed);
        }
        Ok(got)
    }

    fn valid_area(&self) -> bool {
        match self.wanted {
            Wanted::Region(_, crop) => crop.valid_for(self.look().whole),
            _ => true,
        }
    }

    /// Tries the other way after this one stayed silent.
    fn change(&mut self) -> Result<()> {
        self.opened = now();
        let size = self.size();
        let silent = self.name();
        let other = match self.kind {
            Kind::Graphics(_) => Self::duplicate(&self.gpu, self.wanted, &self.options, "")
                .or_else(|_| Graphics::open(&self.gpu, self.wanted, &self.options).map(Kind::Graphics)),
            Kind::Duplicate(_) => Graphics::open(&self.gpu, self.wanted, &self.options).map(Kind::Graphics),
        };
        if let Ok(kind) = other {
            self.kind = kind;
            replay_core::log!("{silent} gave no picture, now {} ({size:?} to {:?})", self.name(), self.size());
        }
        Ok(())
    }

    /// Whether `picture` is still there after the next `wait` that brought nothing.
    pub fn keeps(&self) -> bool {
        matches!(self.kind, Kind::Graphics(_))
    }

    pub fn picture(&self) -> Option<&ID3D11Texture2D> {
        match &self.kind {
            Kind::Graphics(g) => g.texture.as_ref(),
            Kind::Duplicate(d) => d.held.as_ref(),
        }
    }

    pub fn look(&self) -> Look {
        let mut look = match &self.kind {
            Kind::Graphics(g) => g.look,
            Kind::Duplicate(d) => d.look,
        };
        if let Wanted::Region(_, crop) = self.wanted {
            let (x, y, w, h) = crop.area;
            look.part = (x as i32, y as i32, w, h);
        }
        look
    }

    pub fn pointer(&self) -> Option<(&Pointer, (i32, i32))> {
        match &self.kind {
            Kind::Graphics(g) => g.overlay.as_ref()?.current(),
            Kind::Duplicate(d) => d.pointer.as_ref().filter(|_| d.pointer_visible && d.with_pointer).map(|p| (p, d.pointer_at)),
        }
    }

    /// The size of the picture as people see it.
    pub fn size(&self) -> (u32, u32) {
        let p = self.look().part;
        (p.2, p.3)
    }
}
/// Windows.Graphics.Capture with an optional independent GPU pointer overlay.
pub struct Graphics {
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    device: IDirect3DDevice,
    size: SizeInt32,
    format: DirectXPixelFormat,
    arrived: std::sync::Arc<Signal>,
    timer: Timer,
    frame: Option<Direct3D11CaptureFrame>,
    texture: Option<ID3D11Texture2D>,
    look: Look,
    window: Option<HWND>,
    checked: i64,
    border: bool,
    overlay: Option<Box<crate::cursor::Overlay>>,
}

unsafe impl Send for Graphics {}

// The compositor presents on whole refresh boundaries. Leave one refresh
// of headroom, otherwise a 7 ms request on a 320 Hz panel can turn into
// three refreshes (9.375 ms), causing regular duplicates at 120 FPS.
fn capture_interval(fps: f64, hz: u32) -> i64 {
    let period = SECOND as f64 / fps.max(1.);
    let refresh = SECOND as f64 / hz.max(1) as f64;
    (period - refresh - 2500.).min(period * 0.85).max(0.) as i64
}

impl Graphics {
    fn open(gpu: &Gpu, wanted: Wanted, options: &Options) -> Result<Self> {
        unsafe {
            if !GraphicsCaptureSession::IsSupported()? {
                return Err(Error::new(E_NOTIMPL, "not supported by this Windows"));
            }
            let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
            let item: GraphicsCaptureItem = match wanted {
                Wanted::Screen(m) | Wanted::Region(m, _) => interop.CreateForMonitor(m)?,
                Wanted::Window(w) => interop.CreateForWindow(w)?,
            };
            let size = item.Size()?;
            let device: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&gpu.device.cast::<IDXGIDevice>()?)?.cast()?;
            let (hdr, white, peak) = if options.hdr { gpu::hdr_of(wanted.monitor()) } else { (false, 1.0, 1.0) };
            let format = if hdr { DirectXPixelFormat::R16G16B16A16Float } else { DirectXPixelFormat::B8G8R8A8UIntNormalized };
            // One is always held here, one is ready, one is being written.
            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&device, format, 3, size)?;
            let session = pool.CreateCaptureSession(&item)?;
            let border = session.SetIsBorderRequired(false).is_err();
            // Request a clean frame. Draw the pointer on our GPU pass so it
            // can keep moving over an otherwise completely static desktop.
            let overlay = match session.SetIsCursorCaptureEnabled(false) {
                Ok(()) if options.cursor => Some(Box::new(crate::cursor::Overlay::new(gpu, wanted, options.fps))),
                Err(e) if !options.cursor => return Err(e),
                Err(_) => {
                    replay_core::log!("Cursor compositing unavailable on this Windows version");
                    None
                }
                _ => None,
            };
            // Windows 11 24H2 can leave out pictures that nobody wants, before they cost the graphics card anything.
            let hz = gpu::info(wanted.monitor()).map_or(0, |(_, name, _)| gpu::refresh_of(&name));
            let _ = session.SetMinUpdateInterval(TimeSpan { Duration: capture_interval(options.fps, hz) });
            let arrived = std::sync::Arc::new(Signal::new(false)?);
            let signal = arrived.clone();
            pool.FrameArrived(&TypedEventHandler::new(move |_, _| {
                signal.set();
                Ok(())
            }))?;
            session.StartCapture()?;
            let whole = (size.Width.max(2) as u32, size.Height.max(2) as u32);
            let look = Look { whole, part: (0, 0, whole.0, whole.1), turn: 0, linear: hdr, white, peak };
            let window = if let Wanted::Window(w) = wanted { Some(w) } else { None };
            let mut g = Graphics {
                pool,
                session,
                device,
                size,
                format,
                arrived,
                timer: Timer::new()?,
                frame: None,
                texture: None,
                look,
                window,
                checked: 0,
                border,
                overlay,
            };
            g.crop();
            Ok(g)
        }
    }

    /// Leaves out the title bar and the frame of a window.
    fn crop(&mut self) {
        let Some(w) = self.window else { return };
        unsafe {
            let (mut outer, mut inner, mut corner) = (RECT::default(), RECT::default(), POINT::default());
            let found = DwmGetWindowAttribute(w, DWMWA_EXTENDED_FRAME_BOUNDS, &mut outer as *mut _ as _, size_of::<RECT>() as u32).is_ok()
                && GetClientRect(w, &mut inner).is_ok()
                && ClientToScreen(w, &mut corner).as_bool();
            if !found || inner.right < 16 || inner.bottom < 16 {
                return;
            }
            let (left, top) = ((corner.x - outer.left).max(0), (corner.y - outer.top).max(0));
            let (width, height) = (inner.right.min(self.size.Width - left), inner.bottom.min(self.size.Height - top));
            if width >= 16 && height >= 16 {
                self.look.part = (left, top, width as u32 & !1, height as u32 & !1);
            }
        }
    }

    fn wait(&mut self, until: i64, stop: &Signal) -> Result<Got> {
        loop {
            if stop.is_set() {
                return Ok(Got::Nothing);
            }
            // Only the newest counts. Bound draining by the pool size so
            // a producer at high refresh cannot starve the encoder or stop.
            let mut newest = None;
            for _ in 0..3 {
                let Ok(f) = self.pool.TryGetNextFrame() else { break };
                newest = Some(f);
            }
            if let Some(f) = newest {
                let size = f.ContentSize()?;
                if size != self.size {
                    if self.window.is_none() || size.Width < 16 || size.Height < 16 {
                        return Ok(Got::Changed);
                    }
                    self.size = size;
                    self.look.whole = (size.Width as u32, size.Height as u32);
                    self.look.part = (0, 0, size.Width as u32, size.Height as u32);
                    self.crop();
                    (self.frame, self.texture) = (None, None);
                    drop(f);
                    self.pool.Recreate(&self.device, self.format, 3, size)?;
                    continue;
                }
                let access: IDirect3DDxgiInterfaceAccess = f.Surface()?.cast()?;
                self.texture = Some(unsafe { access.GetInterface()? });
                let time = f.SystemRelativeTime()?.Duration;
                if let Some(old) = self.frame.replace(f) {
                    let _ = old.Close();
                }
                if let Some(pointer) = &mut self.overlay {
                    pointer.update(now(), &self.look);
                }
                return Ok(Got::New(time));
            }
            let t = now();
            let mut wake = until;
            if self.texture.is_some()
                && let Some(pointer) = &mut self.overlay
            {
                if pointer.update(t, &self.look) {
                    // The pointer can be the only change on a static screen.
                    return Ok(Got::New(t));
                }
                wake = wake.min(pointer.due);
            }
            if let Some(w) = self.window
                && t - self.checked > SECOND
            {
                self.checked = t;
                if !unsafe { IsWindow(Some(w)) }.as_bool() {
                    return Ok(Got::Changed);
                }
                if !unsafe { IsIconic(w) }.as_bool() {
                    self.crop();
                }
            }
            if t >= until {
                return Ok(Got::Nothing);
            }
            if !self.timer.until_arrival(wake, stop, &self.arrived) {
                return Ok(Got::Nothing);
            }
        }
    }
}

impl Drop for Graphics {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

/// Desktop duplication. Sees every kind of full screen, but hands the pointer over separately.
pub struct Duplicate {
    gpu: Gpu,
    monitor: HMONITOR,
    output: IDXGIOutput1,
    hdr: bool,
    /// None while Windows shows something private, such as the question for a password.
    source: Option<IDXGIOutputDuplication>,
    held: Option<ID3D11Texture2D>,
    holding: bool,
    first: Option<i64>,
    look: Look,
    timer: Timer,
    poll: i64,
    with_pointer: bool,
    pointer: Option<Pointer>,
    pointer_visible: bool,
    pointer_at: (i32, i32),
    retry: i64,
}

unsafe impl Send for Duplicate {}

impl Duplicate {
    fn open(gpu: &Gpu, monitor: HMONITOR, options: &Options) -> Result<Self> {
        let (_, output) = gpu::output_of(monitor).ok_or(Error::new(E_INVALIDARG, "the screen is gone"))?;
        let mut d = Duplicate {
            gpu: gpu.clone(),
            monitor,
            output: output.cast()?,
            hdr: options.hdr && gpu::hdr_of(monitor).0,
            source: None,
            held: None,
            holding: false,
            first: None,
            look: Look { whole: (2, 2), part: (0, 0, 2, 2), turn: 0, linear: false, white: 1.0, peak: 1.0 },
            timer: Timer::new()?,
            poll: (SECOND as f64 / options.fps / 3.).clamp(8_000., 60_000.) as i64,
            with_pointer: options.cursor,
            pointer: None,
            pointer_visible: false,
            pointer_at: (0, 0),
            retry: 0,
        };
        d.start()?;
        Ok(d)
    }

    fn start(&mut self) -> Result<()> {
        unsafe {
            let source = match self.output.cast::<IDXGIOutput5>() {
                Ok(o) if self.hdr => o.DuplicateOutput1(&self.gpu.device, 0, &[DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_B8G8R8A8_UNORM]),
                _ => self.output.DuplicateOutput(&self.gpu.device),
            }?;
            let about = source.GetDesc();
            let turn = match about.Rotation {
                DXGI_MODE_ROTATION_ROTATE90 => 1,
                DXGI_MODE_ROTATION_ROTATE180 => 2,
                DXGI_MODE_ROTATION_ROTATE270 => 3,
                _ => 0,
            };
            let r = self.output.GetDesc()?.DesktopCoordinates;
            let mut whole = (about.ModeDesc.Width, about.ModeDesc.Height);
            // The mode is told as the cable carries it.
            if (r.right - r.left > r.bottom - r.top) != (whole.0 > whole.1) {
                whole = (whole.1, whole.0);
            }
            let linear = about.ModeDesc.Format == DXGI_FORMAT_R16G16B16A16_FLOAT;
            let (_, white, peak) = if linear { gpu::hdr_of(self.monitor) } else { (false, 1.0, 1.0) };
            self.look = Look { whole, part: (0, 0, whole.0, whole.1), turn, linear, white, peak };
            self.pointer_visible = false;
            self.pointer = None;
            self.source = Some(source);
            Ok(())
        }
    }

    fn may_have_pointer(&self) -> bool {
        use windows::Win32::{
            Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromPoint},
            UI::WindowsAndMessaging::{CURSOR_SHOWING, CURSORINFO, GetCursorInfo},
        };
        if self.pointer_visible {
            return false;
        }
        let mut cursor = CURSORINFO { cbSize: size_of::<CURSORINFO>() as u32, ..Default::default() };
        unsafe {
            GetCursorInfo(&mut cursor).is_err() || cursor.flags == CURSOR_SHOWING && MonitorFromPoint(cursor.ptScreenPos, MONITOR_DEFAULTTONULL) == self.monitor
        }
    }

    fn let_go(&mut self) {
        self.held = None;
        if std::mem::take(&mut self.holding)
            && let Some(s) = &self.source
        {
            let _ = unsafe { s.ReleaseFrame() };
        }
    }

    fn wait(&mut self, earliest: i64, until: i64, stop: &Signal) -> Result<Got> {
        if let Some(t) = self.first.take() {
            return Ok(Got::New(t));
        }
        // Windows collects changes meanwhile and only copies the last one.
        if !self.timer.until(earliest.min(until), stop) {
            return Ok(Got::Nothing);
        }
        loop {
            if self.source.is_none() {
                let t = now();
                if t < self.retry {
                    self.timer.until(until.min(self.retry), stop);
                    return Ok(Got::Nothing);
                }
                let before = self.look.whole;
                if self.start().is_err() {
                    self.retry = t + SECOND / 2;
                    return Ok(Got::Nothing);
                }
                if before != self.look.whole {
                    return Ok(Got::Changed);
                }
            }
            self.let_go();
            let t = now();
            if t >= until || stop.is_set() {
                return Ok(Got::Nothing);
            }
            // A timed AcquireNextFrame holds the shared D3D multithread
            // lock on some drivers. Even a 1–3 ms timeout may last a whole
            // scheduler tick and starve NVENC. Poll once, then sleep
            // *outside* DXGI using the per-session high-resolution timer.
            let mut about = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource = None;
            let source = self.source.clone().unwrap();
            match unsafe { source.AcquireNextFrame(0, &mut about, &mut resource) } {
                Ok(()) => {
                    self.holding = true;
                    let moved = about.LastMouseUpdateTime != 0;
                    if moved {
                        self.pointer_visible = about.PointerPosition.Visible.as_bool();
                        self.pointer_at = (about.PointerPosition.Position.x, about.PointerPosition.Position.y);
                        if about.PointerShapeBufferSize > 0 && self.with_pointer {
                            self.pointer = self.shape(&source, about.PointerShapeBufferSize).unwrap_or(None).or(self.pointer.take());
                        }
                    }
                    if about.LastPresentTime == 0 && !(moved && self.with_pointer) {
                        continue;
                    }
                    self.held = resource.and_then(|r| r.cast().ok());
                    let time = if about.LastPresentTime != 0 { about.LastPresentTime } else { about.LastMouseUpdateTime };
                    return Ok(Got::New(gpu::from_counter(time)));
                }
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                    if !self.timer.until(until.min(now() + self.poll), stop) {
                        return Ok(Got::Nothing);
                    }
                }
                Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST || e.code() == DXGI_ERROR_INVALID_CALL => {
                    // Another resolution, another full screen game, or the lock screen.
                    self.holding = false;
                    (self.held, self.source) = (None, None);
                    self.retry = 0;
                }
                Err(e) => return Err(e),
            }
        }
    }

    fn shape(&self, source: &IDXGIOutputDuplication, size: u32) -> Result<Option<Pointer>> {
        let mut data = vec![0u8; size as usize];
        let (mut needed, mut about) = (0, DXGI_OUTDUPL_POINTER_SHAPE_INFO::default());
        unsafe { source.GetFramePointerShape(size, data.as_mut_ptr() as _, &mut needed, &mut about)? };
        let Some((w, h, colours, flips)) = unpack(&data, &about) else { return Ok(None) };
        let shape = self.gpu.filled(w, h, DXGI_FORMAT_B8G8R8A8_UNORM, w * 4, &colours)?;
        let flip = self.gpu.filled(w, h, DXGI_FORMAT_R8_UNORM, w, &flips)?;
        Ok(Some(Pointer { shape: self.gpu.view(&shape)?, flip: self.gpu.view(&flip)?, size: (w, h) }))
    }
}

/// A pointer as premultiplied colours, and the places where it turns the picture into its negative.
fn unpack(data: &[u8], about: &DXGI_OUTDUPL_POINTER_SHAPE_INFO) -> Option<(u32, u32, Vec<u8>, Vec<u8>)> {
    let (w, pitch) = (about.Width as usize, about.Pitch as usize);
    let single = about.Type == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME.0 as u32;
    let h = about.Height as usize / if single { 2 } else { 1 };
    if w == 0 || h == 0 || data.len() < pitch * about.Height as usize {
        return None;
    }
    let (mut colours, mut flips) = (vec![0u8; w * h * 4], vec![0u8; w * h]);
    for y in 0..h {
        for x in 0..w {
            let n = y * w + x;
            let out = &mut colours[n * 4..n * 4 + 4];
            if single {
                let bit = |row: usize| data[row * pitch + x / 8] >> (7 - x % 8) & 1;
                match (bit(y), bit(y + h)) {
                    (0, 0) => out.copy_from_slice(&[0, 0, 0, 255]),
                    (0, _) => out.copy_from_slice(&[255; 4]),
                    (_, 1) => flips[n] = 255,
                    _ => {}
                }
            } else {
                let p = &data[y * pitch + x * 4..y * pitch + x * 4 + 4];
                if about.Type == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR.0 as u32 {
                    if p[3] == 0 {
                        out.copy_from_slice(&[p[0], p[1], p[2], 255]);
                    } else if p[0] | p[1] | p[2] != 0 {
                        flips[n] = 255;
                    }
                } else {
                    let a = p[3] as u32;
                    for c in 0..3 {
                        out[c] = (p[c] as u32 * a / 255) as u8;
                    }
                    out[3] = p[3];
                }
            }
        }
    }
    Some((w as u32, h as u32, colours, flips))
}

impl Drop for Duplicate {
    fn drop(&mut self) {
        self.let_go();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::main_monitor;

    #[test]
    fn auto_keeps_the_desktop_pointer_independent() {
        let screen = Wanted::Screen(HMONITOR::default());
        let window = Wanted::Window(HWND::default());
        for method in [Method::Auto, Method::Wgc, Method::Duplication] {
            for cursor in [false, true] {
                let options = Options { method, cursor, fps: 60., hdr: true };
                assert!(!prefer_duplication(window, &options));
                assert_eq!(
                    prefer_duplication(screen, &options),
                    match method {
                        Method::Auto | Method::Duplication => true,
                        Method::Wgc => false,
                    }
                );
            }
        }
    }

    #[test]
    fn capture_clock_accounts_for_refresh_quantization() {
        for rate in [30, 60, 120, 144, 240, 360, 500] {
            for hz in [0, 60, 75, 120, 144, 165, 240, 320, 360, 500] {
                let t = capture_interval(rate as f64, hz);
                if hz <= rate {
                    assert_eq!(t, 0);
                } else {
                    let actual = (t * hz as i64 + SECOND - 1) / SECOND;
                    assert!(actual <= (hz / rate) as i64, "{rate} FPS at {hz} Hz");
                }
            }
        }
    }

    #[test]
    fn pointers_of_every_kind() {
        let about =
            |kind: i32, w, h, pitch| DXGI_OUTDUPL_POINTER_SHAPE_INFO { Type: kind as u32, Width: w, Height: h, Pitch: pitch, HotSpot: POINT::default() };
        // Black, white, nothing, negative.
        let (w, h, c, f) = unpack(&[0b0011_0000, 0b0101_0000], &about(DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME.0, 4, 2, 1)).unwrap();
        assert_eq!((w, h), (4, 1));
        assert_eq!(c, [0, 0, 0, 255, 255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(f, [0, 0, 0, 255]);
        let (_, _, c, _) = unpack(&[200, 100, 50, 128], &about(DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR.0, 1, 1, 4)).unwrap();
        assert_eq!(c, [100, 50, 25, 128]);
        assert!(unpack(&[0], &about(DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR.0, 8, 8, 32)).is_none());
    }

    /// Both ways on the screen of this session. Prints what works, because servers and locked PCs refuse some.
    #[test]
    #[ignore = "requires explicit desktop capture permission and a local interactive session"]
    fn screens_give_pictures() {
        let gpu = Gpu::open(main_monitor()).unwrap();
        let stop = Signal::new(true).unwrap();
        for method in [Method::Wgc, Method::Duplication] {
            let options = Options { method, cursor: true, fps: 60.0, hdr: true };
            match Source::open(&gpu, Wanted::Screen(main_monitor()), &options) {
                Ok(mut s) => {
                    let (begin, mut pictures) = (now(), 0);
                    while now() - begin < SECOND {
                        if let Got::New(t) = s.wait(0, now() + SECOND / 10, &stop).unwrap() {
                            assert!((now() - t).abs() < 30 * SECOND, "a time stamp from another clock");
                            pictures += 1;
                        }
                    }
                    println!("  > {method:?} became {}: {:?}, {pictures} pictures in a second", s.name(), s.look());
                }
                Err(e) => println!("  > {method:?}: {} ({:#010x})", e.message(), e.code().0),
            }
        }
    }

    #[test]
    #[ignore = "Opens two desktop sources for three seconds. No pixels or input stored."]
    fn auto_clean_rechecks_hardware_pointer_after_a_second_capture() {
        crate::keep_com();
        use windows::Win32::{
            Graphics::Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint},
            UI::WindowsAndMessaging::GetCursorPos,
        };
        let _scale = gpu::physical_pixels();
        let monitor = unsafe {
            let mut pos = POINT::default();
            GetCursorPos(&mut pos).unwrap();
            MonitorFromPoint(pos, MONITOR_DEFAULTTOPRIMARY)
        };
        let gpu = Gpu::open(monitor).unwrap();
        let stop = Signal::new(true).unwrap();
        let options = Options { method: Method::Auto, cursor: false, fps: 60., hdr: true };
        let mut source = Source::open(&gpu, Wanted::Screen(monitor), &options).unwrap();
        for phase in 0..3 {
            let mut peer = if phase == 1 {
                let device = Gpu::open(monitor).unwrap();
                Graphics::open(&device, Wanted::Screen(monitor), &options).ok()
            } else {
                None
            };
            let start = now();
            let mut frames = 0;
            while now() < start + SECOND {
                let got = source.wait(0, now() + SECOND / 40, &stop).unwrap();
                if let Some(peer) = peer.as_mut() {
                    peer.wait(now() + SECOND / 100, &stop).unwrap();
                }
                if let Got::New(_) = got {
                    frames += 1;
                    assert!(source.pointer().is_none());
                    assert!(source.picture().is_some());
                }
            }
            println!("clean {phase} · {} · {frames} pictures, peer {}", source.name(), peer.is_some());
            if phase == 0 {
                assert!(frames > 0);
            }
        }
    }

    #[test]
    #[ignore = "Requires explicit desktop capture permission and a DXGI display."]
    fn replace_duplication_on_the_same_monitor() {
        crate::keep_com();
        let _scale = gpu::physical_pixels();
        let monitor = main_monitor();
        let gpu = Gpu::open(monitor).unwrap();
        let stop = Signal::new(true).unwrap();
        let options = Options { method: Method::Duplication, cursor: true, fps: 60., hdr: true };
        let open = || Source::open(&gpu, Wanted::Screen(monitor), &options).unwrap();
        let mut source = open();
        for _ in 0..4 {
            assert_eq!(source.name(), "DXGI");
            assert!(matches!(source.wait(0, now() + SECOND, &stop).unwrap(), Got::New(_)));
            source.release_duplication();
            assert!(source.picture().is_none());
            source = open();
        }
        assert_eq!(source.name(), "DXGI");
    }

    /// A screenshot must not disturb a running recording.
    #[test]
    #[ignore = "requires explicit desktop capture permission and a local interactive session"]
    fn two_at_once() {
        let gpu = Gpu::open(main_monitor()).unwrap();
        let stop = Signal::new(true).unwrap();
        let options = Options { method: Method::Wgc, cursor: true, fps: 60.0, hdr: true };
        let count = |s: &mut Graphics| {
            let (begin, mut pictures) = (now(), 0);
            while now() - begin < SECOND {
                if let Got::New(_) = s.wait(now() + SECOND / 10, &stop).unwrap() {
                    pictures += 1;
                }
            }
            pictures
        };
        let mut first = Graphics::open(&gpu, Wanted::Screen(main_monitor()), &options).unwrap();
        let alone = count(&mut first);
        let other = Gpu::open(main_monitor()).unwrap();
        let mut second = Graphics::open(&other, Wanted::Screen(main_monitor()), &options).unwrap();
        let (a, b) = (count(&mut first), count(&mut second));
        drop(second);
        let after = count(&mut first);
        println!("  > alone {alone}, with a second one {a} and {b}, after it {after}");
        assert!(alone < 10 || (a * 2 > alone && after * 2 > alone));
    }
}
