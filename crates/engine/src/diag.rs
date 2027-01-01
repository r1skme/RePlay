//! Tries out what this PC can do, and writes a report that a tester can send.

use crate::capture::{Got, Options, Signal, Source, Wanted};
use crate::gpu::{self, Converter, Gpu, now};
use crate::{game, sound};
use replay_av::{AMD, INTEL, NVIDIA, VideoEncoder, Wish, codec_of};
use replay_core::SECOND;
use replay_core::config::{CodecWish, Config, Method, Quality};
use replay_core::ipc::Encoder;
use replay_core::ring::Codec;
use std::fmt::Write;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::core::Interface;

fn names(vendor: u32) -> &'static [&'static str] {
    match vendor {
        NVIDIA => &["h264_nvenc", "hevc_nvenc", "av1_nvenc"],
        AMD => &["h264_amf", "hevc_amf", "av1_amf"],
        INTEL => &["h264_qsv", "hevc_qsv", "av1_qsv"],
        _ => &["h264_mf", "hevc_mf", "av1_mf"],
    }
}

fn wish(codec: Codec, width: u32, height: u32, fps: u32, ten_bit: bool, vendor: u32) -> Wish {
    let codec = match codec {
        Codec::Hevc => CodecWish::Hevc,
        Codec::Av1 => CodecWish::Av1,
        _ => CodecWish::H264,
    };
    Wish { width, height, fps: (fps, 1), codec, quality: Quality::High, ten_bit, vendor, ..Default::default() }
}

/// Fast discovery. Opening Settings must not start extra encoder sessions,
/// allocate 8K surfaces, or stall the recorder while the driver loads.
pub fn devices(selected: Option<&str>, test: bool) -> replay_core::ipc::Devices {
    crate::keep_com();
    let screens = gpu::screens();
    let display =
        screens.iter().find(|(_, s)| Some(s.id.as_str()) == selected).or_else(|| screens.iter().find(|(_, s)| s.main)).map_or_else(gpu::main_monitor, |s| s.0);
    let (card, encoders) = if test {
        encoders(display)
    } else {
        let name =
            gpu::output_of(display).and_then(|(adapter, _)| unsafe { adapter.GetDesc1() }.ok()).map(|desc| gpu::text(&desc.Description)).unwrap_or_default();
        (name, Vec::new())
    };
    replay_core::ipc::Devices {
        screens: screens.into_iter().map(|(_, s)| s).collect(),
        card,
        encoders,
        tested: test,
        microphones: sound::devices(true),
        outputs: sound::devices(false),
    }
}

/// A user-initiated 720p trial on this display's adapter. The full report
/// separately measures throughput at larger sizes. An encoder opening
/// at 7680 pixels does not prove it can accept 8192.
pub fn encoders(monitor: HMONITOR) -> (String, Vec<Encoder>) {
    let mut list = Vec::new();
    let Ok(gpu) = Gpu::open(monitor) else { return (String::new(), list) };
    if !gpu.software {
        for name in names(gpu.vendor) {
            let codec = codec_of(name);
            let opens = |w, h, ten| VideoEncoder::open_named(name, codec, &wish(codec, w, h, 60, ten, gpu.vendor), Some(gpu.device.as_raw())).is_ok();
            if opens(1280, 720, false) {
                list.push(Encoder { name: name.to_string(), codec, hardware: true, ten_bit: codec != Codec::H264 && opens(1280, 720, true), max_width: 0 });
            }
        }
    }
    if VideoEncoder::open_named("h264_mf", Codec::H264, &wish(Codec::H264, 1280, 720, 30, false, 0), None).is_ok() {
        list.push(Encoder { name: "h264_mf".into(), codec: Codec::H264, hardware: false, ten_bit: false, max_width: 0 });
    }
    (gpu.name, list)
}

/// How many pictures a second an encoder takes, and how long its first packet needs.
fn speed(gpu: &Gpu, name: &str, width: u32, height: u32, ten_bit: bool) -> Result<String, String> {
    let codec = codec_of(name);
    let hardware = !gpu.software && name != "h264_mf";
    let w = wish(codec, width, height, 60, ten_bit, gpu.vendor);
    let mut e = VideoEncoder::open_named(name, codec, &w, hardware.then_some(gpu.device.as_raw())).map_err(|e| e.to_string())?;
    let mut c = Converter::new(gpu, (width, height), false, ten_bit, false, !hardware).map_err(|e| e.message())?;
    // Something to draw: coloured noise in blocks.
    let side = 256;
    let noise: Vec<u8> =
        (0..side * side).flat_map(|n: u32| ((n / 8 % 32 * 73 ^ n / 2048 * 151).wrapping_mul(2_654_435_761) | 0xFF00_0000).to_le_bytes()).collect();
    let t = gpu.filled(side, side, windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM, side * 4, &noise).map_err(|e| e.message())?;
    let mut pictures = e.pictures();
    let (begin, mut sent, mut got, mut bytes, mut first) = (now(), 0i64, 0, 0usize, 0);
    while now() - begin < SECOND && sent < 1200 {
        let mut f = pictures.next().map_err(|e| e.to_string())?;
        let x = (sent % 64) as i32;
        let look = crate::gpu::Look { whole: (side, side), part: (x, 0, side - 64, side), turn: 0, linear: false, white: 1.0, peak: 1.0 };
        c.convert(&t, &look, None, &mut f).map_err(|e| e.message())?;
        match e.send(&f, sent, sent == 0) {
            Err(x) if x.is_again() => {}
            other => other.map_err(|e| e.to_string())?,
        }
        sent += 1;
        e.receive(|o| {
            got += 1;
            bytes += o.data.len();
            if first == 0 {
                first = now() - begin;
            }
        })
        .map_err(|e| e.to_string())?;
    }
    e.finish().map_err(|e| e.to_string())?;
    e.receive(|o| {
        got += 1;
        bytes += o.data.len();
    })
    .map_err(|e| e.to_string())?;
    let seconds = (now() - begin) as f64 / SECOND as f64;
    if got < sent {
        return Err(format!("{got} packets for {sent} pictures"));
    }
    Ok(format!("{:.0} FPS, first packet after {} ms, {} KB", got as f64 / seconds, first / 10_000, bytes / 1024))
}

/// Write only the requested settings, not the user's raw configuration.
/// Do not include paths, identifiers, window handles, app names or tokens.
fn settings(c: &Config) -> String {
    use replay_core::config::Target;
    let v = &c.video;
    let source = match &v.target {
        Target::Auto => "automatic",
        Target::Screen(_) => "display",
        Target::Screens(_) => "displays",
        Target::Window(_) => "window",
        Target::Region { .. } => "region",
        Target::Game => "game",
    };
    let r = &c.replay;
    let a = &c.audio;
    serde_json::json!({
        "source":source,"size":v.size,"fit":v.fit,"fps":v.fps,"constant":v.constant,
        "codec":v.codec,"ten_bit":v.ten_bit,"hdr":v.hdr,"quality":v.quality,"mbps":v.mbps,
        "method":v.method,"priority":v.priority,"cursor":v.cursor,"guide":v.guide,
        "replay":{"run":r.run,"seconds":r.seconds,"lead_in":r.lead_in,"keep":r.keep,"limit_gb":r.limit_gb},
        "audio":{"codec":a.codec,"kbps":a.kbps,"separate":a.separate,"gate":a.mic_gate,
            "tracks":a.tracks.iter().map(|t|(t.source,t.on,t.volume)).collect::<Vec<_>>()}
    })
    .to_string()
}

pub fn report(c: &Config, mut progress: impl FnMut(&str)) -> String {
    checked_report(c, |s| {
        progress(s);
        true
    })
    .unwrap_or_default()
}

/// Stop between short probes. Never publish a partially completed report.
pub fn checked_report(c: &Config, mut progress: impl FnMut(&str) -> bool) -> Option<String> {
    if !progress("devices") {
        return None;
    }
    // Without it Windows lists no sound devices.
    crate::keep_com();
    let mut r = String::new();
    let mut line = |text: String| {
        let _ = writeln!(r, "{text}");
    };
    line(format!("RePlay {}, FFmpeg {}", env!("CARGO_PKG_VERSION"), replay_av::version()));
    line(format!(
        "Windows {}, {} threads, {} GB",
        windows_version(),
        std::thread::available_parallelism().map_or(0, |n| n.get()),
        (crate::total_memory() + (1 << 29)) >> 30
    ));
    line(String::new());
    unsafe {
        if let Ok(f) = CreateDXGIFactory1::<IDXGIFactory1>() {
            for n in 0.. {
                let Ok(a) = f.EnumAdapters1(n) else { break };
                let Ok(d) = a.GetDesc1() else { continue };
                let driver = a
                    .CheckInterfaceSupport(&IDXGIDevice::IID)
                    .map_or(String::new(), |v| format!(", driver {}.{}.{}.{}", v >> 48 & 0xFFFF, v >> 32 & 0xFFFF, v >> 16 & 0xFFFF, v & 0xFFFF));
                line(format!("Card {n}: {} ({:04x}:{:04x}), {} MB{driver}", gpu::text(&d.Description), d.VendorId, d.DeviceId, d.DedicatedVideoMemory >> 20));
            }
        }
    }
    let screens = gpu::screens();
    for (_, s) in &screens {
        line(format!("Screen {}: {}x{} at {} Hz{}{}", s.name, s.width, s.height, s.hz, if s.hdr { ", HDR" } else { "" }, if s.main { ", main" } else { "" }));
    }
    line(format!("Other recorders: {:?}, NVIDIA overlay: {}", game::recorders(), game::has_nvidia_overlay()));
    line(format!("Sound: {} outputs, {} microphones", sound::devices(false).len(), sound::devices(true).len()));
    let free = crate::free_space(&c.output.folder).unwrap_or(0) >> 30;
    line(format!("Free: {free} GB"));
    line(String::new());

    let main = screens.iter().find(|s| s.1.main).map_or_else(gpu::main_monitor, |s| s.0);
    let Ok(gpu) = Gpu::open(main) else {
        line("Direct3D does not work.".into());
        return Some(r);
    };
    for method in [Method::Wgc, Method::Duplication] {
        if !progress("screen") {
            return None;
        }
        let text = match Source::open(&gpu, Wanted::Screen(main), &Options { method, cursor: true, fps: 500.0, hdr: true }) {
            Ok(mut s) => {
                let (Ok(stop), begin, mut pictures) = (Signal::new(true), now(), 0) else { continue };
                while now() - begin < SECOND {
                    if let Ok(Got::New(_)) = s.wait(0, now() + SECOND / 10, &stop) {
                        pictures += 1;
                    }
                }
                format!("{}, {pictures} pictures in a second, {:?}", s.name(), s.look())
            }
            Err(e) => format!("{} ({:#010x})", e.message(), e.code().0),
        };
        line(format!("{method:?}: {text}"));
    }
    line(String::new());
    let list: Vec<&str> = if gpu.software { vec!["h264_mf"] } else { names(gpu.vendor).iter().copied().chain(["h264_mf"]).collect() };
    for name in list {
        let sizes: &[(u32, u32, bool)] = match codec_of(name) {
            _ if name == "h264_mf" => &[(1280, 720, false)],
            Codec::H264 => &[(1920, 1080, false), (3840, 2160, false)],
            _ => &[(1920, 1080, false), (3840, 2160, true), (7680, 4320, false)],
        };
        for (w, h, ten) in sizes {
            if !progress(name) {
                return None;
            }
            let result = speed(&gpu, name, *w, *h, *ten).unwrap_or_else(|e| format!("does not work: {e}"));
            line(format!("{name} {w}x{h}{}: {result}", if *ten { " 10 bit" } else { "" }));
        }
    }
    line(String::new());
    line("Settings:".into());
    line(settings(c));
    progress("complete").then_some(r)
}

fn windows_version() -> String {
    use windows::Win32::System::Registry::*;
    use windows::core::{PCWSTR, w};
    let read = |name: PCWSTR| {
        let (mut text, mut size) = ([0u16; 64], 128u32);
        let found = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"),
                name,
                RRF_RT_REG_SZ,
                None,
                Some(text.as_mut_ptr() as _),
                Some(&mut size),
            )
        };
        if found.is_ok() { gpu::text(&text) } else { String::new() }
    };
    format!("{} {} ({})", read(w!("EditionID")), read(w!("DisplayVersion")), read(w!("CurrentBuildNumber")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_leave_private_settings_out_and_can_be_cancelled() {
        use replay_core::config::Target;
        let private = "private-example-93";
        let mut c = Config::default();
        c.video.target = Target::Screen(private.into());
        c.video.encoder = private.into();
        c.replay.folder = Some(private.into());
        c.output.folder = private.into();
        c.audio.tracks[0].app = private.into();
        c.audio.tracks[0].device = private.into();
        let text = settings(&c);
        assert!(!text.contains(private));
        assert!(text.contains("display") && text.contains("fps"));
        let mut called = 0;
        assert!(
            checked_report(&c, |what| {
                called += 1;
                assert_eq!(what, "devices");
                false
            })
            .is_none()
        );
        assert_eq!(called, 1);
    }

    #[test]
    #[ignore = "requires explicit desktop capture permission and a local interactive session"]
    fn a_report_says_what_works() {
        let text = report(&Config::default(), |_| {});
        println!("{text}");
        // AV1 and 8K are optional. A chip failing one capability probe is not
        // a failure of the report. Still require the software fallback to encode.
        let fallback = text.lines().find(|s| s.starts_with("h264_mf 1280x720: ")).unwrap();
        assert!(fallback.contains(" FPS") && !fallback.contains("does not work"), "{fallback}");
        assert!(
            text.lines()
                .filter(|s| s.contains("_nvenc ") || s.contains("_amf ") || s.contains("_qsv "))
                .all(|s| s.contains(" FPS") || s.contains("does not work: "))
        );
        // The thread of this test has never heard of COM before the report, as the one behind the button.
        assert!(text.contains(&format!("Sound: {} outputs, {} microphones", sound::devices(false).len(), sound::devices(true).len())));
        let (_, list) = encoders(gpu::main_monitor());
        assert!(!list.is_empty());
    }
}
