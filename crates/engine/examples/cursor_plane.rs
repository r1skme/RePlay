//! Opt-in desktop diagnostic. Does Windows offer the pointer as a
//! separate DXGI shape while WGC runs? This depends on the OS and driver.
//! No input, image readback, position logging, audio or saved recordings.
use replay_engine::gpu::{self, Gpu};
use windows::{
    Foundation::TimeSpan,
    Graphics::{
        Capture::*,
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
    },
    Win32::{
        Graphics::{
            Dxgi::*,
            Gdi::{HMONITOR, MONITOR_DEFAULTTONULL, MonitorFromPoint},
        },
        System::WinRT::{Direct3D11::*, Graphics::Capture::IGraphicsCaptureItemInterop},
        UI::WindowsAndMessaging::{CURSOR_SHOWING, CURSORINFO, GetCursorInfo},
    },
    core::{Interface, Result, factory},
};

fn sample(gpu: &Gpu, output: &IDXGIOutput1, monitor: HMONITOR, with_wgc: Option<bool>) -> Result<()> {
    unsafe {
        let capture = if let Some(include) = with_wgc {
            let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
            let item: GraphicsCaptureItem = interop.CreateForMonitor(monitor)?;
            let device: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&gpu.device.cast::<IDXGIDevice>()?)?.cast()?;
            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&device, DirectXPixelFormat::B8G8R8A8UIntNormalized, 3, item.Size()?)?;
            let session = pool.CreateCaptureSession(&item)?;
            session.SetIsCursorCaptureEnabled(include)?;
            let _ = session.SetMinUpdateInterval(TimeSpan { Duration: 75_000 });
            let _ = session.SetIsBorderRequired(false);
            session.StartCapture()?;
            Some((pool, session))
        } else {
            None
        };
        for _ in 0..20 {
            if let Some((pool, _)) = &capture
                && let Ok(f) = pool.TryGetNextFrame()
            {
                let _ = f.Close();
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let dxgi = output.DuplicateOutput(&gpu.device)?;
        let mut info = CURSORINFO { cbSize: size_of::<CURSORINFO>() as u32, ..Default::default() };
        GetCursorInfo(&mut info)?;
        let same = info.flags == CURSOR_SHOWING && MonitorFromPoint(info.ptScreenPos, MONITOR_DEFAULTTONULL) == monitor;
        let mut about = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource = None;
        let acquired = dxgi.AcquireNextFrame(200, &mut about, &mut resource).is_ok();
        let updated = about.LastMouseUpdateTime != 0;
        let visible = about.PointerPosition.Visible.as_bool();
        let shape = about.PointerShapeBufferSize != 0;
        if acquired {
            dxgi.ReleaseFrame()?;
        }
        drop(resource);
        drop(dxgi);
        if let Some((pool, session)) = capture {
            session.Close()?;
            pool.Close()?;
        }
        let mode = match with_wgc {
            None => "off",
            Some(true) => "system",
            Some(false) => "excluded",
        };
        println!("{mode},{acquired},{same},{updated},{visible},{shape}");
    }
    Ok(())
}

fn main() -> Result<()> {
    if std::env::args().nth(1).as_deref() != Some("--allow-desktop") {
        eprintln!("Pass --allow-desktop to probe whether the visible cursor is reported separately.");
        return Ok(());
    }
    replay_engine::keep_com();
    let _dpi = gpu::physical_pixels();
    let mut cursor = CURSORINFO { cbSize: size_of::<CURSORINFO>() as u32, ..Default::default() };
    unsafe {
        GetCursorInfo(&mut cursor)?;
    }
    let monitor = unsafe { MonitorFromPoint(cursor.ptScreenPos, MONITOR_DEFAULTTONULL) };
    let Some((_, output)) = gpu::output_of(monitor) else { return Ok(()) };
    let output = output.cast()?;
    let gpu = Gpu::open(monitor)?;
    println!("wgc_cursor,frame,system_visible,dxgi_update,dxgi_separate,dxgi_shape");
    for state in [None, Some(false), None, Some(true), None, Some(false), None, Some(true), None] {
        sample(&gpu, &output, monitor, state)?;
    }
    Ok(())
}
