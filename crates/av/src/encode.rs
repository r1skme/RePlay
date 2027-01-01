//! Video and sound encoders.

use crate::sys::*;
use crate::*;
use replay_core::config::{CodecWish, Quality, SoundCodec};
use replay_core::log;
use replay_core::ring::{Codec, Stream};

/// Who made the graphics card, as in `DXGI_ADAPTER_DESC::VendorId`.
pub const NVIDIA: u32 = 0x10DE;
pub const AMD: u32 = 0x1002;
pub const INTEL: u32 = 0x8086;

#[derive(Clone, PartialEq, Debug)]
pub struct Wish {
    pub width: u32,
    pub height: u32,
    pub fps: (u32, u32),
    pub codec: CodecWish,
    pub quality: Quality,
    pub mbps: u32,
    pub ten_bit: bool,
    /// BT.2020 with the PQ curve.
    pub hdr: bool,
    pub vendor: u32,
    /// Only this encoder, for tests.
    pub only: String,
    /// Steps towards speed after an encoder could not keep up.
    pub faster: u32,
    /// Seconds between keyframes.
    pub gop: f32,
    /// The highest bits per second, for files that must stay small. 0 for the usual limit.
    pub exact_bits: i64,
    /// A complete export can drain reordered frames. A live replay cannot.
    pub offline: bool,
}

impl Default for Wish {
    fn default() -> Self {
        Wish {
            width: 1920,
            height: 1080,
            fps: (60, 1),
            codec: CodecWish::Auto,
            quality: Quality::High,
            mbps: 50,
            ten_bit: false,
            hdr: false,
            vendor: 0,
            only: String::new(),
            faster: 0,
            gop: 1.0,
            exact_bits: 0,
            offline: false,
        }
    }
}

impl Wish {
    fn rate(&self) -> f64 {
        self.fps.0 as f64 / self.fps.1 as f64
    }

    pub fn pixels_per_second(&self) -> f64 {
        self.width as f64 * self.height as f64 * self.rate()
    }

    /// The most bits per second. Quiet scenes need far less, because the encoders aim at a quality.
    pub fn limit(&self, codec: Codec) -> i64 {
        if self.exact_bits > 0 {
            return self.exact_bits;
        }
        if self.quality == Quality::Custom {
            return self.mbps as i64 * 1_000_000;
        }
        let per_pixel = match self.quality {
            Quality::Light => 0.075,
            Quality::Balanced => 0.14,
            Quality::High | Quality::Custom => 0.24,
            Quality::Max => 0.5,
            Quality::Lossless => 2.5,
        };
        // Twice the frames do not need twice the bits, because neighbours look more alike.
        let rate = 60.0 * (self.rate() / 60.0).powf(0.6);
        // The same goes for more pixels.
        let pixels = self.width as f64 * self.height as f64;
        let pixels = pixels * (2_073_600.0 / pixels).powf(0.12);
        let codec = match codec {
            Codec::Hevc => 0.72,
            Codec::Av1 => 0.6,
            _ => 1.0,
        };
        ((pixels * rate * per_pixel * codec) as i64).clamp(1_000_000, 1_500_000_000)
    }

    /// Encoders worth a try, best first.
    fn candidates(&self) -> Vec<(&'static str, Codec)> {
        let codecs: &[Codec] = match self.codec {
            CodecWish::H264 => &[Codec::H264, Codec::Hevc],
            CodecWish::Hevc => &[Codec::Hevc, Codec::H264],
            CodecWish::Av1 => &[Codec::Av1, Codec::Hevc, Codec::H264],
            // H.264 plays everywhere, but ends at 4096 pixels and 8 bit.
            CodecWish::Auto if self.needs_hevc() => &[Codec::Hevc, Codec::Av1],
            CodecWish::Auto => &[Codec::H264, Codec::Hevc],
        };
        let brands: &[&str] = match self.vendor {
            NVIDIA => &["nvenc", "mf"],
            AMD => &["amf", "mf"],
            INTEL => &["qsv", "mf"],
            _ => &["mf", "nvenc", "amf", "qsv"],
        };
        let mut list = Vec::new();
        for codec in codecs {
            if *codec == Codec::H264 && self.needs_hevc() {
                continue;
            }
            for brand in brands {
                let name = match (*brand, codec) {
                    ("nvenc", Codec::H264) => "h264_nvenc",
                    ("nvenc", Codec::Hevc) => "hevc_nvenc",
                    ("nvenc", _) => "av1_nvenc",
                    ("amf", Codec::H264) => "h264_amf",
                    ("amf", Codec::Hevc) => "hevc_amf",
                    ("amf", _) => "av1_amf",
                    ("qsv", Codec::H264) => "h264_qsv",
                    ("qsv", Codec::Hevc) => "hevc_qsv",
                    ("qsv", _) => "av1_qsv",
                    (_, Codec::H264) => "h264_mf",
                    (_, Codec::Hevc) => "hevc_mf",
                    _ => "av1_mf",
                };
                list.push((name, *codec));
            }
        }
        list
    }

    pub fn needs_hevc(&self) -> bool {
        self.width > 4096 || self.height > 4096 || self.ten_bit || self.hdr
    }

    /// The step between slow and fine (0) and fast (6) that suits this many pixels.
    fn speed(&self) -> u32 {
        self.speed_for(self.pixels_per_second())
    }

    /// Simultaneous displays on the same adapter share encoder capacity.
    /// Preserve the per-file size, bitrate and target quality. Only adjust
    /// the work spent on compression when the combined load is substantial.
    pub fn share_adapter(&mut self, other_pixels_per_frame: u64) {
        let combined = self.pixels_per_second() + other_pixels_per_frame as f64 * self.rate();
        if other_pixels_per_frame == 0 || self.offline {
            return;
        }
        self.faster += self.speed_for(combined).saturating_sub(self.speed());
    }

    fn speed_for(&self, rate: f64) -> u32 {
        let base = match rate / 1e6 {
            p if p <= 260.0 => 1,
            p if p <= 520.0 => 2,
            p if p <= 800.0 => 3,
            p if p <= 1100.0 => 4,
            _ => 5,
        };
        let base = if self.quality == Quality::Max && base < 3 { base - 1 } else { base };
        (base + self.faster).min(6)
    }
}

pub struct VideoEncoder {
    ctx: *mut AVCodecContext,
    frames: Option<Shared>,
    /// For Intel: the same pool as Direct3D textures.
    textures: Option<Shared>,
    packet: Pack,
    pub name: String,
    pub codec: Codec,
    pub hardware: bool,
    pub wish: Wish,
    /// Pictures the encoder holds on to, so the newest moments come out a little later.
    pub delay: u32,
}

unsafe impl Send for VideoEncoder {}

/// Hands out pictures for the encoder. They come back by themselves when it is done with them.
pub struct Pictures {
    pool: Option<Shared>,
    size: (i32, i32),
    format: AVPixelFormat,
    /// Used again and again, because new memory costs more than the picture in it.
    memory: Vec<Frame>,
}

impl Pictures {
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Result<Frame> {
        if let Some(pool) = &self.pool {
            let f = Frame::empty()?;
            check(unsafe { (a().av_hwframe_get_buffer)(pool.0, f.raw(), 0) }, "picture")?;
            return Ok(f);
        }
        if let Some(f) = self.memory.iter().find(|f| unsafe { (a().av_frame_is_writable)(f.raw()) } > 0) {
            return Ok(f.clone());
        }
        let f = Frame::picture(self.size.0, self.size.1, self.format)?;
        if self.memory.len() < 24 {
            self.memory.push(f.clone());
        }
        Ok(f)
    }
}

/// One finished picture.
pub struct Out<'a> {
    pub data: &'a [u8],
    pub pts: i64,
    pub dts: i64,
    pub key: bool,
}

impl VideoEncoder {
    /// Opens the best encoder that works. `device` is an `ID3D11Device`.
    pub fn open(wish: &Wish, device: *mut c_void) -> Result<Self> {
        av()?;
        let mut last = Error::new("no video encoder");
        if wish.only.is_empty() {
            for (name, codec) in wish.candidates() {
                match Self::open_named(name, codec, wish, Some(device)) {
                    Ok(e) => return Ok(e),
                    Err(e) => {
                        log!("{name}: {e}");
                        last = e;
                    }
                }
            }
        } else {
            let codec = codec_of(&wish.only);
            return Self::open_named(&wish.only.clone(), codec, wish, Some(device)).or_else(|_| Self::open_named(&wish.only, codec, wish, None));
        }
        // No chip can do it: Windows has an encoder that runs on the CPU.
        if !wish.hdr && !wish.ten_bit {
            log!("No encoder on the graphics card works. Encoding on the CPU.");
            return Self::open_named("h264_mf", Codec::H264, wish, None);
        }
        Err(last)
    }

    /// For pictures that are in memory: a chip if there is one, or else the CPU.
    pub fn open_in_memory(wish: &Wish) -> Result<Self> {
        for (name, codec) in wish.candidates() {
            if name.ends_with("_mf") {
                continue;
            }
            match Self::open_named(name, codec, wish, None) {
                Ok(mut e) => {
                    e.hardware = true;
                    return Ok(e);
                }
                Err(e) => log!("{name}: {e}"),
            }
        }
        Self::open_named("h264_mf", Codec::H264, &Wish { ten_bit: false, hdr: false, ..wish.clone() }, None)
    }

    /// With a device the pictures stay on the graphics card.
    pub fn open_named(name: &str, codec: Codec, wish: &Wish, device: Option<*mut c_void>) -> Result<Self> {
        let found = unsafe { (av()?.avcodec_find_encoder_by_name)(c(name).as_ptr()) };
        if found.is_null() {
            return Err(Error::new(format!("FFmpeg has no {name}")));
        }
        let mut last = Error::new("");
        for attempt in 0..attempts(name) {
            match Self::attempt(found, name, codec, wish, device, attempt) {
                Ok(e) => return Ok(e),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    fn attempt(found: *const AVCodec, name: &str, codec: Codec, wish: &Wish, device: Option<*mut c_void>, attempt: u32) -> Result<Self> {
        unsafe {
            let ctx = (a().avcodec_alloc_context3)(found);
            if ctx.is_null() {
                return Err(Error::new("out of memory"));
            }
            let mut e = VideoEncoder {
                ctx,
                frames: None,
                textures: None,
                packet: Pack::new()?,
                name: name.into(),
                codec,
                hardware: device.is_some(),
                wish: wish.clone(),
                delay: 0,
            };
            let x = &mut *ctx;
            (x.width, x.height) = (wish.width as i32, wish.height as i32);
            x.time_base = q(wish.fps.1 as i32, wish.fps.0 as i32);
            x.framerate = q(wish.fps.0 as i32, wish.fps.1 as i32);
            x.sample_aspect_ratio = q(1, 1);
            x.gop_size = ((wish.rate() * wish.gop as f64).round() as i32).max(1);
            x.flags |= AV_CODEC_FLAG_GLOBAL_HEADER as i32;
            x.color_range = AVCOL_RANGE_MPEG;
            x.chroma_sample_location = AVCHROMA_LOC_LEFT;
            if wish.hdr {
                (x.color_primaries, x.color_trc, x.colorspace) = (AVCOL_PRI_BT2020, AVCOL_TRC_SMPTE2084, AVCOL_SPC_BT2020_NCL);
            } else {
                (x.color_primaries, x.color_trc, x.colorspace) = (AVCOL_PRI_BT709, AVCOL_TRC_BT709, AVCOL_SPC_BT709);
            }
            let memory = if wish.ten_bit || wish.hdr { AV_PIX_FMT_P010LE } else { AV_PIX_FMT_NV12 };
            e.options(attempt)?;
            match device {
                None => x.pix_fmt = memory,
                Some(device) => {
                    let intel = name.ends_with("_qsv");
                    let device = d3d11_device(device)?;
                    let frames = Shared((a().av_hwframe_ctx_alloc)(device.0));
                    if frames.0.is_null() {
                        return Err(Error::new("encoder frame allocation failed"));
                    }
                    let f = &mut *((*frames.0).data as *mut AVHWFramesContext);
                    (f.format, f.sw_format, f.width, f.height) = (AV_PIX_FMT_D3D11, memory, x.width, x.height);
                    // Without a fixed size every picture is a texture of its own, which every driver can draw on.
                    f.initial_pool_size = 0;
                    (*(f.hwctx as *mut D3d11Frames)).bind_flags = 0x20; // D3D11_BIND_RENDER_TARGET
                    check((a().av_hwframe_ctx_init)(frames.0), "pictures on the graphics card")?;
                    if intel {
                        let mut qsv = Shared(std::ptr::null_mut());
                        check((a().av_hwdevice_ctx_create_derived)(&mut qsv.0, AV_HWDEVICE_TYPE_QSV, device.0, 0), "Intel encoder")?;
                        let mut derived = Shared(std::ptr::null_mut());
                        let how = AV_HWFRAME_MAP_DIRECT as i32 | AV_HWFRAME_MAP_READ as i32;
                        check((a().av_hwframe_ctx_create_derived)(&mut derived.0, AV_PIX_FMT_QSV, qsv.0, frames.0, how), "Intel pictures")?;
                        x.pix_fmt = AV_PIX_FMT_QSV;
                        x.hw_device_ctx = qsv.again();
                        x.hw_frames_ctx = derived.again();
                        e.textures = Some(frames);
                        e.frames = Some(derived);
                    } else {
                        x.pix_fmt = AV_PIX_FMT_D3D11;
                        x.hw_frames_ctx = frames.again();
                        x.hw_device_ctx = device.again();
                        e.frames = Some(frames);
                    }
                }
            }
            check((a().avcodec_open2)(ctx, found, std::ptr::null_mut()), name)?;
            Ok(e)
        }
    }

    fn set(&self, key: &str, value: &str) -> bool {
        const CHILDREN: i32 = 1; // AV_OPT_SEARCH_CHILDREN
        unsafe { (a().av_opt_set)(self.ctx as _, c(key).as_ptr(), c(value).as_ptr(), CHILDREN) >= 0 }
    }

    /// Every later attempt asks for less, because older cards refuse what they do not know.
    fn options(&mut self, attempt: u32) -> Result<()> {
        let w = self.wish.clone();
        let x = unsafe { &mut *self.ctx };
        let limit = w.limit(self.codec);
        let rate = w.rate();
        let exact = w.exact_bits > 0;
        let by_rate = exact || w.quality == Quality::Custom;
        let level = match w.quality {
            Quality::Light => 30,
            Quality::Balanced => 26,
            Quality::Max => 17,
            _ => 21,
        };
        x.rc_max_rate = if exact { limit * 3 / 2 } else { limit };
        x.rc_buffer_size = (x.rc_max_rate * if exact { 1 } else { 2 }).min(i32::MAX as i64) as i32;
        x.bit_rate = if by_rate { limit } else { 0 };
        x.max_b_frames = 0;
        let async_depth = if w.offline { 8 } else { ((rate / 20.0) as u32).clamp(3, 16) };
        self.delay = async_depth;
        let speed = if w.offline && !matches!(w.quality, Quality::Max | Quality::Lossless) { w.speed().max(3) } else { w.speed() };
        let name = self.name.clone();
        if name.ends_with("_nvenc") {
            self.set("preset", ["p6", "p5", "p4", "p3", "p2", "p1", "p1"][speed as usize]);
            self.set("tune", if w.quality == Quality::Lossless { "lossless" } else { "hq" });
            self.set("forced-idr", "1");
            self.set("strict_gop", "1");
            self.set("a53cc", "0");
            // A replay snapshot or pause can end on any packet. With reordered frames the
            // last P frame can be ahead of two B frames not yet returned by NVENC.
            // Only offline exports can always drain the encoder before cutting.
            let b = if w.offline && attempt == 0 && rate <= 130.0 && self.codec != Codec::Av1 { 2 } else { 0 };
            x.max_b_frames = b;
            if b > 0 {
                self.set("b_ref_mode", "middle");
            }
            if w.quality == Quality::Lossless {
                self.set("rc", "constqp");
                self.set("qp", "0");
                (x.rc_max_rate, x.rc_buffer_size) = (0, 0);
            } else {
                self.set("rc", "vbr");
                if !by_rate {
                    let level = if self.codec == Codec::Av1 { level * 5 / 4 + 1 } else { level + (self.codec == Codec::Hevc) as i32 };
                    self.set("cq", &level.to_string());
                }
                if attempt < 2 {
                    // Runs on the encoder itself. Temporal AQ and lookahead would take time from the game.
                    self.set("spatial-aq", "1");
                    self.set("aq-strength", "8");
                }
                if (exact || w.quality == Quality::Max) && attempt == 0 && speed <= 2 {
                    self.set("multipass", "qres");
                }
            }
            if attempt < 2 {
                let profile = match self.codec {
                    Codec::H264 => "high",
                    Codec::Hevc if w.ten_bit || w.hdr => "main10",
                    _ => "main",
                };
                if self.codec != Codec::Av1 && (w.quality != Quality::Lossless || self.codec != Codec::H264) {
                    self.set("profile", profile);
                }
            }
            // Finished pictures are collected later, so nobody ever waits for the chip.
            self.set("surfaces", &(async_depth + 6).max(4 * (b as u32 + 1)).to_string());
            self.set("delay", &async_depth.to_string());
            self.delay += b as u32;
        } else if name.ends_with("_amf") {
            self.set("usage", if attempt == 0 { "high_quality" } else { "transcoding" });
            self.set("quality", ["quality", "quality", "balanced", "balanced", "speed", "speed", "speed"][speed as usize]);
            self.set("async_depth", &async_depth.to_string());
            self.set("preanalysis", "0");
            self.set("filler_data", "0");
            self.set("enforce_hrd", "0");
            self.set("bf", "0");
            if w.quality == Quality::Lossless {
                self.set("rc", "cqp");
                for key in ["qp_i", "qp_p"] {
                    self.set(key, "4");
                }
            } else if by_rate || attempt > 1 {
                x.bit_rate = if by_rate { limit } else { limit * 2 / 3 };
                self.set("rc", "vbr_peak");
            } else {
                x.bit_rate = limit * 2 / 3;
                self.set("rc", "qvbr");
                self.set("qvbr_quality_level", &(if self.codec == Codec::H264 { level } else { level + 1 }).to_string());
            }
            if self.codec == Codec::Hevc {
                self.set("header_insertion_mode", "idr");
            }
        } else if name.ends_with("_qsv") {
            self.set("preset", ["slower", "slow", "medium", "fast", "faster", "veryfast", "veryfast"][speed as usize]);
            self.set("async_depth", &async_depth.to_string());
            self.set("forced_idr", "1");
            if attempt > 0 {
                self.set("low_power", "1");
            }
            if by_rate || attempt > 1 {
                x.bit_rate = if by_rate { limit } else { limit * 2 / 3 };
            } else {
                // Intelligent constant quality.
                (x.rc_max_rate, x.rc_buffer_size, x.bit_rate) = (0, 0, 0);
                x.global_quality = if w.quality == Quality::Lossless { 6 } else { level };
            }
        } else {
            self.set("hw_encoding", if self.hardware { "1" } else { "0" });
            x.bit_rate = if self.hardware { limit * if by_rate { 4 } else { 3 } / 4 } else { (limit * 3 / 4).min(40_000_000) };
            match attempt {
                0 => self.set("rate_control", "pc_vbr"),
                1 => self.set("rate_control", "u_vbr"),
                _ => true,
            };
            self.set("scenario", "display_remoting");
            self.delay = 2;
        }
        Ok(())
    }

    pub fn ten_bit(&self) -> bool {
        self.wish.ten_bit || self.wish.hdr
    }

    /// Where pictures to draw on come from. Works on another thread than the encoder.
    pub fn pictures(&self) -> Pictures {
        let pool = self.textures.as_ref().or(self.frames.as_ref()).map(|p| Shared(p.again()));
        Pictures { pool, size: (self.wish.width as i32, self.wish.height as i32), format: unsafe { (*self.ctx).pix_fmt }, memory: Vec::new() }
    }

    pub fn picture(&self) -> Result<Frame> {
        self.pictures().next()
    }

    /// The same picture may be sent again with another time.
    pub fn send(&mut self, picture: &Frame, pts: i64, key: bool) -> Result<()> {
        unsafe {
            let f = match (&self.textures, &self.frames) {
                (Some(_), Some(intel)) => {
                    let mapped = Frame::empty()?;
                    (*mapped.raw()).format = AV_PIX_FMT_QSV;
                    (*mapped.raw()).hw_frames_ctx = intel.again();
                    let how = AV_HWFRAME_MAP_DIRECT as i32 | AV_HWFRAME_MAP_READ as i32;
                    check((a().av_hwframe_map)(mapped.raw(), picture.raw(), how), "Intel picture")?;
                    mapped
                }
                _ => picture.clone(),
            };
            let (r, x) = (&mut *f.raw(), &*self.ctx);
            r.pts = pts;
            r.pict_type = if key { AV_PICTURE_TYPE_I } else { AV_PICTURE_TYPE_NONE };
            (r.color_range, r.color_primaries, r.color_trc, r.colorspace) = (x.color_range, x.color_primaries, x.color_trc, x.colorspace);
            check((a().avcodec_send_frame)(self.ctx, f.raw()), "encoder")?;
            Ok(())
        }
    }

    /// Hands over what is finished. After `finish` until the end.
    pub fn receive(&mut self, mut out: impl FnMut(Out)) -> Result<()> {
        loop {
            let code = unsafe { (a().avcodec_receive_packet)(self.ctx, self.packet.0) };
            if code == AGAIN || code == END {
                return Ok(());
            }
            check(code, "encoder")?;
            let p = unsafe { &*self.packet.0 };
            let dts = if p.dts == i64::MIN { p.pts } else { p.dts };
            out(Out { data: self.packet.bytes(), pts: p.pts, dts, key: p.flags & AV_PKT_FLAG_KEY as i32 != 0 });
            unsafe { (a().av_packet_unref)(self.packet.0) };
        }
    }

    /// Lets everything out that is still inside.
    pub fn finish(&mut self) -> Result<()> {
        check(unsafe { (a().avcodec_send_frame)(self.ctx, std::ptr::null()) }, "encoder")?;
        Ok(())
    }

    /// What a file needs to know. Some encoders only tell with their first keyframe.
    pub fn stream(&self, first: Option<&[u8]>) -> Stream {
        let x = unsafe { &*self.ctx };
        let mut extradata =
            if x.extradata_size > 0 { unsafe { std::slice::from_raw_parts(x.extradata, x.extradata_size as usize).to_vec() } } else { Vec::new() };
        if extradata.is_empty()
            && let Some(data) = first
        {
            extradata = parameter_sets(data, self.codec);
        }
        Stream {
            codec: self.codec,
            tick: (self.wish.fps.1 as i32, self.wish.fps.0 as i32),
            extradata,
            bitrate: self.wish.limit(self.codec),
            width: self.wish.width as i32,
            height: self.wish.height as i32,
            fps: (self.wish.fps.0 as i32, self.wish.fps.1 as i32),
            ten_bit: self.ten_bit(),
            hdr: self.wish.hdr,
            ..Default::default()
        }
    }
}

impl Drop for VideoEncoder {
    fn drop(&mut self) {
        unsafe { (a().avcodec_free_context)(&mut self.ctx) };
    }
}

fn attempts(name: &str) -> u32 {
    if name.ends_with("_nvenc") || name.ends_with("_mf") || name.ends_with("_amf") || name.ends_with("_qsv") { 3 } else { 1 }
}

pub fn codec_of(encoder: &str) -> Codec {
    match encoder.split('_').next() {
        Some("hevc") => Codec::Hevc,
        Some("av1") => Codec::Av1,
        _ => Codec::H264,
    }
}

/// Copies the units that describe the stream out of a keyframe.
pub fn parameter_sets(data: &[u8], codec: Codec) -> Vec<u8> {
    let starts: Vec<usize> = data.windows(3).enumerate().filter(|(_, w)| *w == [0, 0, 1]).map(|(i, _)| i).collect();
    let mut out = Vec::new();
    for (n, &at) in starts.iter().enumerate() {
        let Some(&first) = data.get(at + 3) else { break };
        let wanted = match codec {
            Codec::H264 => matches!(first & 31, 7 | 8),
            Codec::Hevc => matches!(first >> 1 & 63, 32..=34),
            _ => false,
        };
        if wanted {
            let mut end = starts.get(n + 1).copied().unwrap_or(data.len());
            while end > at + 4 && data[end - 1] == 0 {
                end -= 1;
            }
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(&data[at + 3..end]);
        }
    }
    out
}

/// Turns 32-bit float stereo into packets.
pub struct SoundEncoder {
    ctx: *mut AVCodecContext,
    frame: Frame,
    packet: Pack,
    rest: Vec<f32>,
    size: usize,
    next: i64,
    codec: Codec,
    kbps: u32,
}

unsafe impl Send for SoundEncoder {}

pub const RATE: u32 = 48_000;

fn limited(sample: f32) -> f32 {
    if sample.is_finite() { sample.clamp(-1., 1.) } else { 0. }
}

impl SoundEncoder {
    /// `start` is the time of the first sample, in samples.
    pub fn open(codec: SoundCodec, kbps: u32, start: i64) -> Result<Self> {
        let (name, format, codec) = match codec {
            SoundCodec::Aac => (c"aac", AV_SAMPLE_FMT_FLTP, Codec::Aac),
            SoundCodec::Flac => (c"flac", AV_SAMPLE_FMT_S32, Codec::Flac),
            SoundCodec::Pcm => (c"pcm_s24le", AV_SAMPLE_FMT_S32, Codec::Pcm),
        };
        unsafe {
            let found = (av()?.avcodec_find_encoder_by_name)(name.as_ptr());
            if found.is_null() {
                return Err(Error::new(format!("FFmpeg has no {name:?}")));
            }
            let ctx = (a().avcodec_alloc_context3)(found);
            if ctx.is_null() {
                return Err(Error::new("audio encoder allocation failed"));
            }
            let mut e = SoundEncoder { ctx, frame: Frame::empty()?, packet: Pack::new()?, rest: Vec::new(), size: 1024, next: start, codec, kbps };
            let x = &mut *ctx;
            (x.sample_fmt, x.sample_rate, x.time_base) = (format, RATE as i32, q(1, RATE as i32));
            (a().av_channel_layout_default)(&mut x.ch_layout, 2);
            x.flags |= AV_CODEC_FLAG_GLOBAL_HEADER as i32;
            if codec == Codec::Aac {
                x.bit_rate = kbps as i64 * 1000;
                // Half the work of the default, and the same sound at the rates offered here.
                (a().av_opt_set)(ctx as _, c"aac_coder".as_ptr(), c"fast".as_ptr(), 1);
            } else {
                x.bits_per_raw_sample = 24;
            }
            check((a().avcodec_open2)(ctx, found, std::ptr::null_mut()), "sound encoder")?;
            if x.frame_size > 0 {
                e.size = x.frame_size as usize;
            }
            let f = e.frame.get_mut();
            (f.nb_samples, f.format, f.sample_rate) = (e.size as i32, format, RATE as i32);
            (a().av_channel_layout_copy)(&mut f.ch_layout, &x.ch_layout);
            check((a().av_frame_get_buffer)(e.frame.raw(), 0), "sound buffer")?;
            Ok(e)
        }
    }

    pub fn push(&mut self, sound: &[f32], mut out: impl FnMut(Out)) -> Result<()> {
        self.rest.extend_from_slice(sound);
        let step = self.size * 2;
        let mut done = 0;
        while self.rest.len() - done >= step {
            self.encode(done, &mut out)?;
            done += step;
        }
        self.rest.drain(..done);
        Ok(())
    }

    fn encode(&mut self, from: usize, out: &mut impl FnMut(Out)) -> Result<()> {
        unsafe {
            check((a().av_frame_make_writable)(self.frame.raw()), "sound buffer")?;
            let samples = &self.rest[from..from + self.size * 2];
            let f = self.frame.get_mut();
            f.pts = self.next;
            self.next += self.size as i64;
            if f.format == AV_SAMPLE_FMT_FLTP {
                let left = std::slice::from_raw_parts_mut(f.data[0] as *mut f32, self.size);
                let right = std::slice::from_raw_parts_mut(f.data[1] as *mut f32, self.size);
                for ((l, r), s) in left.iter_mut().zip(right).zip(samples.chunks_exact(2)) {
                    (*l, *r) = (limited(s[0]), limited(s[1]));
                }
            } else {
                let to = std::slice::from_raw_parts_mut(f.data[0] as *mut i32, self.size * 2);
                for (t, s) in to.iter_mut().zip(samples) {
                    *t = ((limited(*s) * 8_388_607.0) as i32) << 8;
                }
            }
            check((a().avcodec_send_frame)(self.ctx, self.frame.raw()), "sound encoder")?;
        }
        self.receive(out)
    }

    fn receive(&mut self, out: &mut impl FnMut(Out)) -> Result<()> {
        loop {
            let code = unsafe { (a().avcodec_receive_packet)(self.ctx, self.packet.0) };
            if code == AGAIN || code == END {
                return Ok(());
            }
            check(code, "sound encoder")?;
            let p = unsafe { &*self.packet.0 };
            out(Out { data: self.packet.bytes(), pts: p.pts, dts: p.pts, key: true });
            unsafe { (a().av_packet_unref)(self.packet.0) };
        }
    }

    /// Fills the last piece up with silence and lets everything out.
    pub fn finish(&mut self, mut out: impl FnMut(Out)) -> Result<()> {
        if !self.rest.is_empty() {
            self.rest.resize(self.size * 2, 0.0);
            self.encode(0, &mut out)?;
            self.rest.clear();
        }
        check(unsafe { (a().avcodec_send_frame)(self.ctx, std::ptr::null()) }, "sound encoder")?;
        self.receive(&mut out)
    }

    pub fn stream(&self, title: &str) -> Stream {
        let x = unsafe { &*self.ctx };
        let extradata = if x.extradata_size > 0 { unsafe { std::slice::from_raw_parts(x.extradata, x.extradata_size as usize).to_vec() } } else { Vec::new() };
        Stream {
            codec: self.codec,
            tick: (1, RATE as i32),
            extradata,
            bitrate: if self.codec == Codec::Aac { self.kbps as i64 * 1000 } else { RATE as i64 * 48 },
            title: title.into(),
            rate: RATE as i32,
            channels: 2,
            frame: self.size as i32,
            ..Default::default()
        }
    }
}

impl Drop for SoundEncoder {
    fn drop(&mut self) {
        unsafe { (a().avcodec_free_context)(&mut self.ctx) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simultaneous_streams_share_a_speed_budget_only_under_load() {
        let pixels = 2560 * 1440;
        let mut w = Wish { width: 1440, height: 2560, vendor: NVIDIA, ..Default::default() };
        let mut modest = Wish::default();
        modest.share_adapter(1920 * 1080);
        assert_eq!(modest, Wish::default());
        w.share_adapter(pixels);
        assert_eq!(w.speed(), 2);
        w.faster = 0;
        w.fps = (120, 1);
        let bits = w.limit(Codec::H264);
        assert_eq!(w.speed(), 2);
        w.share_adapter(pixels);
        assert_eq!(w.speed(), 4);
        assert_eq!(w.limit(Codec::H264), bits);
        assert_eq!((w.width, w.height, w.fps, w.quality), (1440, 2560, (120, 1), Quality::High));
        let mut single = Wish { width: 3840, height: 2160, fps: (120, 1), ..Default::default() };
        single.share_adapter(0);
        assert_eq!(single.faster, 0);
    }

    #[test]
    fn limits_grow_with_the_picture() {
        let w = Wish::default();
        let mbit = |w: &Wish, c| w.limit(c) / 1_000_000;
        assert!((25..=35).contains(&mbit(&w, Codec::H264)), "{}", mbit(&w, Codec::H264));
        let four_k = Wish { width: 3840, height: 2160, ..w.clone() };
        assert!((85..=115).contains(&mbit(&four_k, Codec::H264)), "{}", mbit(&four_k, Codec::H264));
        assert!(mbit(&four_k, Codec::Av1) < mbit(&four_k, Codec::Hevc));
        assert_eq!(Wish { quality: Quality::Custom, mbps: 77, ..w }.limit(Codec::Hevc), 77_000_000);
    }

    #[test]
    fn large_and_deep_pictures_never_go_to_h264() {
        let w = Wish { width: 7680, height: 4320, vendor: NVIDIA, ..Default::default() };
        assert!(w.candidates().iter().all(|c| c.1 != Codec::H264));
        assert_eq!(Wish { vendor: NVIDIA, ..Default::default() }.candidates()[0].0, "h264_nvenc");
        assert_eq!(Wish { vendor: AMD, codec: CodecWish::Av1, ..Default::default() }.candidates()[0].0, "av1_amf");
    }

    #[test]
    fn finds_the_description_in_a_keyframe() {
        let frame = [0, 0, 0, 1, 9, 16, 0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x68, 3, 0, 0, 1, 0x65, 9, 9];
        assert_eq!(parameter_sets(&frame, Codec::H264), [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x68, 3]);
    }
}
