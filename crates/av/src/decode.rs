//! Opens clips: what is in them, their packets, pictures and sound.

use crate::encode::RATE;
use crate::sys::*;
use crate::*;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SoundInfo {
    pub title: String,
    pub stream: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Info {
    pub path: PathBuf,
    pub seconds: f64,
    pub bytes: u64,
    pub width: u32,
    pub height: u32,
    pub fps: (i32, i32),
    pub codec: String,
    pub ten_bit: bool,
    pub hdr: bool,
    /// Bits per second of the picture.
    pub bitrate: i64,
    pub sound: Vec<SoundInfo>,
    pub chapters: Vec<(f64, String)>,
    pub title: String,
}

impl Info {
    pub fn rate(&self) -> f64 {
        self.fps.0 as f64 / self.fps.1.max(1) as f64
    }
}

pub struct Reader {
    pub(crate) ctx: *mut AVFormatContext,
    pub(crate) packet: Pack,
    pub video: Option<usize>,
    pub sound: Vec<usize>,
    info: Info,
}

unsafe impl Send for Reader {}

/// A packet that was just read.
pub struct Piece<'a> {
    pub stream: usize,
    /// Seconds.
    pub time: f64,
    pub key: bool,
    pub(crate) packet: &'a Pack,
}

impl Piece<'_> {
    /// Encoded packet contents. Valid only until this reader advances.
    pub fn bytes(&self) -> &[u8] {
        self.packet.bytes()
    }
}

impl Reader {
    pub fn open(path: &Path) -> Result<Self> {
        unsafe {
            let mut r = Reader { ctx: std::ptr::null_mut(), packet: Pack::new()?, video: None, sound: Vec::new(), info: Info::default() };
            let file = c(&path.to_string_lossy());
            check((av()?.avformat_open_input)(&mut r.ctx, file.as_ptr(), std::ptr::null(), std::ptr::null_mut()), "opening the file")?;
            check((a().avformat_find_stream_info)(r.ctx, std::ptr::null_mut()), "reading the file")?;
            let f = &*r.ctx;
            let text = |d: *mut AVDictionary, key: &std::ffi::CStr| {
                let e = (a().av_dict_get)(d, key.as_ptr(), std::ptr::null(), 0);
                if e.is_null() { String::new() } else { CStr::from_ptr((*e).value).to_string_lossy().into_owned() }
            };
            let info = &mut r.info;
            info.path = path.into();
            info.seconds = f.duration.max(0) as f64 / 1e6;
            info.bytes = std::fs::metadata(path).map_or(0, |m| m.len());
            info.title = text(f.metadata, c"title");
            for n in 0..f.nb_streams as usize {
                let st = *f.streams.add(n);
                let p = &*(*st).codecpar;
                // A cover picture is not a video.
                if p.codec_type == AVMEDIA_TYPE_VIDEO && r.video.is_none() && (*st).disposition & AV_DISPOSITION_ATTACHED_PIC as i32 == 0 {
                    r.video = Some(n);
                    (info.width, info.height) = (p.width.max(0) as u32, p.height.max(0) as u32);
                    let rate = (a().av_guess_frame_rate)(r.ctx, st, std::ptr::null_mut());
                    info.fps = if rate.num > 0 && rate.den > 0 { (rate.num, rate.den) } else { (60, 1) };
                    info.codec = match p.codec_id {
                        AV_CODEC_ID_H264 => "H.264",
                        AV_CODEC_ID_HEVC => "HEVC",
                        AV_CODEC_ID_AV1 => "AV1",
                        AV_CODEC_ID_VP9 => "VP9",
                        _ => "Video",
                    }
                    .into();
                    info.ten_bit = matches!(p.format, AV_PIX_FMT_YUV420P10LE | AV_PIX_FMT_P010LE);
                    info.hdr = p.color_trc == AVCOL_TRC_SMPTE2084;
                    info.bitrate = if p.bit_rate > 0 { p.bit_rate } else { (info.bytes as f64 * 8.0 / info.seconds.max(0.1)) as i64 };
                } else if p.codec_type == AVMEDIA_TYPE_AUDIO {
                    r.sound.push(n);
                    let mut title = text((*st).metadata, c"title");
                    if title.is_empty() {
                        title = text((*st).metadata, c"handler_name");
                    }
                    if title == "SoundHandler" {
                        title.clear();
                    }
                    info.sound.push(SoundInfo { title, stream: n });
                }
            }
            for n in 0..f.nb_chapters as usize {
                let ch = &**f.chapters.add(n);
                info.chapters.push((ch.start as f64 * ch.time_base.num as f64 / ch.time_base.den as f64, text(ch.metadata, c"title")));
            }
            Ok(r)
        }
    }

    pub fn info(&self) -> &Info {
        &self.info
    }

    pub(crate) fn stream(&self, n: usize) -> &AVStream {
        unsafe { &**(*self.ctx).streams.add(n) }
    }

    pub(crate) fn seconds(&self, stream: usize, t: i64) -> f64 {
        let s = self.stream(stream);
        let start = unsafe { (*self.ctx).start_time };
        let start = if start == i64::MIN { 0.0 } else { start as f64 / 1e6 };
        t as f64 * s.time_base.num as f64 / s.time_base.den as f64 - start
    }

    /// Only these streams are handed out. The others are skipped while reading.
    pub fn select(&mut self, streams: &[usize]) {
        for n in 0..unsafe { (*self.ctx).nb_streams as usize } {
            let st = unsafe { &mut **(*self.ctx).streams.add(n) };
            st.discard = if streams.contains(&n) { AVDISCARD_DEFAULT } else { AVDISCARD_ALL };
        }
    }

    pub fn read(&mut self) -> Result<Option<Piece<'_>>> {
        unsafe {
            loop {
                (a().av_packet_unref)(self.packet.0);
                let code = (a().av_read_frame)(self.ctx, self.packet.0);
                if code == END {
                    return Ok(None);
                }
                check(code, "reading the file")?;
                let p = &*self.packet.0;
                let stream = p.stream_index as usize;
                if stream >= (*self.ctx).nb_streams as usize {
                    return Err(Error::new("invalid media stream"));
                }
                // Probing may already have queued packets from other streams
                // before select() set AVDISCARD_ALL. Never send a video packet
                // to an audio decoder or leak another track into an extraction.
                if self.stream(stream).discard == AVDISCARD_ALL {
                    continue;
                }
                let pts = if p.pts != i64::MIN { p.pts } else { p.dts };
                return Ok(Some(Piece { stream, time: self.seconds(stream, pts), key: p.flags & AV_PKT_FLAG_KEY as i32 != 0, packet: &self.packet }));
            }
        }
    }

    /// Goes to the last keyframe at or before `seconds`.
    pub fn seek(&mut self, seconds: f64) -> Result<()> {
        unsafe {
            let start = (*self.ctx).start_time;
            let t = (seconds.max(0.0) * 1e6) as i64 + if start == i64::MIN { 0 } else { start };
            check((a().avformat_seek_file)(self.ctx, -1, i64::MIN, t, t, 0), "seeking")?;
        }
        Ok(())
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        unsafe { (a().avformat_close_input)(&mut self.ctx) };
    }
}

pub struct VideoDecoder {
    ctx: *mut AVCodecContext,
    tick: AVRational,
    start: f64,
    pub hardware: bool,
}

unsafe impl Send for VideoDecoder {}

/// Takes pictures on the graphics card when the decoder offers them.
unsafe extern "C" fn prefer_d3d11(_: *mut AVCodecContext, formats: *const AVPixelFormat) -> AVPixelFormat {
    unsafe {
        let mut n = 0;
        while *formats.add(n) != AV_PIX_FMT_NONE {
            if *formats.add(n) == AV_PIX_FMT_D3D11 {
                return AV_PIX_FMT_D3D11;
            }
            n += 1;
        }
        // The list goes from best to most compatible.
        let mut n = 0;
        while *formats.add(n) != AV_PIX_FMT_NONE {
            if !matches!(*formats.add(n), AV_PIX_FMT_D3D11VA_VLD | AV_PIX_FMT_DXVA2_VLD) {
                return *formats.add(n);
            }
            n += 1;
        }
        AV_PIX_FMT_NONE
    }
}

impl VideoDecoder {
    /// With a device (`ID3D11Device`) the graphics card decodes, if it can.
    pub fn open(reader: &Reader, device: Option<*mut c_void>, threads: u32) -> Result<Self> {
        let n = reader.video.ok_or(Error::new("no video in this file"))?;
        let st = reader.stream(n);
        unsafe {
            let codec = (a().avcodec_find_decoder)((*st.codecpar).codec_id);
            if codec.is_null() {
                return Err(Error::new("RePlay can't decode this video"));
            }
            let ctx = (a().avcodec_alloc_context3)(codec);
            let mut d = VideoDecoder { ctx, tick: st.time_base, start: 0.0, hardware: false };
            d.start = -reader.seconds(n, 0);
            check((a().avcodec_parameters_to_context)(ctx, st.codecpar), "video decoder")?;
            let x = &mut *ctx;
            x.pkt_timebase = st.time_base;
            x.thread_count = threads as i32;
            if let Some(device) = device
                && (0..).map(|i| (a().avcodec_get_hw_config)(codec, i)).take_while(|c| !c.is_null()).any(|c| (*c).pix_fmt == AV_PIX_FMT_D3D11)
            {
                let device = d3d11_device(device)?;
                x.hw_device_ctx = device.again();
                x.get_format = Some(prefer_d3d11);
                // Some stay on the screen and in the queue of the player.
                x.extra_hw_frames = 8;
                d.hardware = true;
            }
            check((a().avcodec_open2)(ctx, codec, std::ptr::null_mut()), "video decoder")?;
            Ok(d)
        }
    }

    pub fn send(&mut self, p: &Piece) -> Result<()> {
        check(unsafe { (a().avcodec_send_packet)(self.ctx, p.packet.0) }, "video decoder").map(|_| ())
    }

    pub fn finish(&mut self) {
        unsafe { (a().avcodec_send_packet)(self.ctx, std::ptr::null()) };
    }

    /// The next picture and its time in seconds.
    pub fn receive(&mut self) -> Result<Option<(Frame, f64)>> {
        let f = Frame::empty()?;
        let code = unsafe { (a().avcodec_receive_frame)(self.ctx, f.raw()) };
        if code == AGAIN || code == END {
            return Ok(None);
        }
        check(code, "video decoder")?;
        let t = f.get().best_effort_timestamp;
        let time = t as f64 * self.tick.num as f64 / self.tick.den as f64 - self.start;
        Ok(Some((f, time)))
    }

    pub fn flush(&mut self) {
        unsafe { (a().avcodec_flush_buffers)(self.ctx) };
    }
}

impl Drop for VideoDecoder {
    fn drop(&mut self) {
        unsafe { (a().avcodec_free_context)(&mut self.ctx) };
    }
}

/// Copies a picture from the graphics card into memory.
pub fn download(f: &Frame) -> Result<Frame> {
    if f.texture().is_none() {
        return Ok(f.clone());
    }
    let out = Frame::empty()?;
    check(unsafe { (a().av_hwframe_transfer_data)(out.raw(), f.raw(), 0) }, "copying the picture")?;
    Ok(out)
}

/// Any sound track as 48 kHz stereo floats.
pub struct SoundDecoder {
    ctx: *mut AVCodecContext,
    convert: *mut SwrContext,
    frame: Frame,
    tick: AVRational,
    start: f64,
    pub stream: usize,
    samples: Vec<f32>,
}

unsafe impl Send for SoundDecoder {}

impl SoundDecoder {
    pub fn open(reader: &Reader, stream: usize) -> Result<Self> {
        let st = reader.stream(stream);
        unsafe {
            let codec = (a().avcodec_find_decoder)((*st.codecpar).codec_id);
            if codec.is_null() {
                return Err(Error::new("RePlay can't decode this sound"));
            }
            let ctx = (a().avcodec_alloc_context3)(codec);
            let d = SoundDecoder {
                ctx,
                convert: std::ptr::null_mut(),
                frame: Frame::empty()?,
                tick: st.time_base,
                start: -reader.seconds(stream, 0),
                stream,
                samples: vec![],
            };
            check((a().avcodec_parameters_to_context)(ctx, st.codecpar), "sound decoder")?;
            (*ctx).pkt_timebase = st.time_base;
            check((a().avcodec_open2)(ctx, codec, std::ptr::null_mut()), "sound decoder")?;
            Ok(d)
        }
    }

    /// Calls `out` with the time of the first sample and the samples.
    pub fn decode(&mut self, p: &Piece, mut out: impl FnMut(f64, &[f32])) -> Result<()> {
        unsafe {
            // A damaged piece is no reason to stop playing.
            if (a().avcodec_send_packet)(self.ctx, p.packet.0) < 0 {
                return Ok(());
            }
            while (a().avcodec_receive_frame)(self.ctx, self.frame.raw()) >= 0 {
                let f = self.frame.get();
                if self.convert.is_null() {
                    let mut stereo: AVChannelLayout = std::mem::zeroed();
                    (a().av_channel_layout_default)(&mut stereo, 2);
                    let made = (a().swr_alloc_set_opts2)(
                        &mut self.convert,
                        &stereo,
                        AV_SAMPLE_FMT_FLT,
                        RATE as i32,
                        &f.ch_layout,
                        f.format,
                        f.sample_rate,
                        0,
                        std::ptr::null_mut(),
                    );
                    check(made, "sound converter")?;
                    check((a().swr_init)(self.convert), "sound converter")?;
                }
                let room = (f.nb_samples as i64 * RATE as i64 / f.sample_rate.max(1) as i64 + 64) as usize;
                self.samples.resize(room * 2, 0.);
                let samples = &mut self.samples;
                let to = [samples.as_mut_ptr() as *mut u8];
                let count =
                    check((a().swr_convert)(self.convert, to.as_ptr(), room as i32, f.extended_data as *const *const u8, f.nb_samples), "sound converter")?;
                let time = f.best_effort_timestamp as f64 * self.tick.num as f64 / self.tick.den as f64 - self.start;
                out(time, &samples[..count as usize * 2]);
            }
        }
        Ok(())
    }

    pub fn flush(&mut self) {
        unsafe {
            (a().avcodec_flush_buffers)(self.ctx);
            // Discard pending resampler history from before a seek.
            (a().swr_free)(&mut self.convert);
        }
    }
}

impl Drop for SoundDecoder {
    fn drop(&mut self) {
        unsafe {
            (a().avcodec_free_context)(&mut self.ctx);
            (a().swr_free)(&mut self.convert);
        }
    }
}
