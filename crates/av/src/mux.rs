//! Writes finished packets into a file.

use crate::sys::*;
use crate::*;
use replay_core::config::Container;
use replay_core::ring::{Codec, Format, Packet, Stream};
use std::path::Path;

#[derive(Clone, Debug, Default)]
pub struct FileOptions {
    pub container: Container,
    /// A file that stays playable when the PC goes off in the middle.
    pub survives: bool,
    pub title: String,
    /// Which streams of the format go in, all when empty.
    pub streams: Vec<usize>,
}

pub struct Muxer {
    ctx: *mut AVFormatContext,
    packet: Pack,
    /// For every stream of the format: its place in the file.
    places: Vec<Option<usize>>,
    ticks: Vec<AVRational>,
    last: Vec<i64>,
    /// Microseconds that become 0 in the file.
    pub base: i64,
    chapters: Vec<(i64, String)>,
    end: i64,
    open: bool,
    bytes: u64,
}

unsafe impl Send for Muxer {}

pub fn extension(c: Container) -> &'static str {
    match c {
        Container::Mp4 => "mp4",
        Container::Mkv => "mkv",
        Container::Mov => "mov",
    }
}

pub(crate) fn codec_id(c: Codec) -> AVCodecID {
    match c {
        Codec::H264 => AV_CODEC_ID_H264,
        Codec::Hevc => AV_CODEC_ID_HEVC,
        Codec::Av1 => AV_CODEC_ID_AV1,
        Codec::Aac => AV_CODEC_ID_AAC,
        Codec::Flac => AV_CODEC_ID_FLAC,
        Codec::Pcm => AV_CODEC_ID_PCM_S24LE,
    }
}

impl Muxer {
    pub fn create(path: &Path, format: &Format, options: &FileOptions, base: i64) -> Result<Self> {
        Self::with_audio(path, format, options, base, None)
    }

    pub(crate) fn with_audio(path: &Path, format: &Format, options: &FileOptions, base: i64, audio: Option<(&Reader, &[usize])>) -> Result<Self> {
        let name = match options.container {
            Container::Mp4 => "mp4",
            Container::Mkv => "matroska",
            Container::Mov => "mov",
        };
        let used: Vec<usize> = if options.streams.is_empty() { (0..format.streams.len()).collect() } else { options.streams.clone() };
        let streams: Vec<&Stream> = used.iter().filter_map(|n| format.streams.get(*n)).collect();
        // A file with only sound is an .m4a.
        let name = if name == "mp4" && streams.iter().all(|s| !s.is_video()) { "ipod" } else { name };
        let mut m = Self::begin(path, name, base)?;
        m.places = vec![None; format.streams.len()];
        unsafe {
            for (place, n) in used.iter().enumerate() {
                let Some(s) = format.streams.get(*n) else { continue };
                m.places[*n] = Some(place);
                m.add(s, place)?;
            }
            let info = &mut (*m.ctx).metadata;
            let mut set = |key: &str, value: &str| {
                if !value.is_empty() {
                    (a().av_dict_set)(info, c(key).as_ptr(), c(value).as_ptr(), 0);
                }
            };
            set("title", &options.title);
            set("comment", "RePlay");
            if format.began > 0 {
                set("creation_time", &iso(format.began + base / 1000));
            }
        }
        let mut list = Vec::new();
        if name != "matroska" {
            // Repaired by any player after a crash, and an ordinary file once it is finished. The delayed header can say
            // that the sound starts a little before the picture. Without it the picture would be moved instead.
            let flags = if options.survives { "+hybrid_fragmented+frag_keyframe+delay_moov+use_metadata_tags" } else { "+faststart+use_metadata_tags" };
            list.push(("movflags".to_string(), flags.to_string()));
            if options.survives {
                // A few seconds in one piece, so an hour does not make thousands of them.
                list.push(("min_frag_duration".into(), "4000000".into()));
            }
        } else {
            list.push(("cluster_time_limit".into(), "2000".into()));
            list.push(("cues_to_front".into(), if options.survives { "0" } else { "1" }.into()));
        }
        if let Some((reader, tracks)) = audio {
            for &stream in tracks {
                m.copy_stream(reader, stream)?;
            }
        }
        m.write_header(&list)?;
        Ok(m)
    }

    pub(crate) fn begin(path: &Path, name: &str, base: i64) -> Result<Self> {
        let file = c(&path.to_string_lossy());
        let mut m = Muxer {
            ctx: std::ptr::null_mut(),
            packet: Pack::new()?,
            places: Vec::new(),
            ticks: Vec::new(),
            last: Vec::new(),
            base,
            chapters: Vec::new(),
            end: 0,
            open: false,
            bytes: 0,
        };
        unsafe {
            check((av()?.avformat_alloc_output_context2)(&mut m.ctx, std::ptr::null(), c(name).as_ptr(), file.as_ptr()), "file format")?;
            check((a().avio_open2)(&mut (*m.ctx).pb, file.as_ptr(), AVIO_FLAG_WRITE as i32, std::ptr::null(), std::ptr::null_mut()), &path.to_string_lossy())?;
        }
        Ok(m)
    }

    fn write_header(&mut self, list: &[(String, String)]) -> Result<()> {
        let mut o = Options::new(list);
        check(unsafe { (a().avformat_write_header)(self.ctx, &mut o.0) }, "file header")?;
        let left = o.left();
        if !left.is_empty() {
            replay_core::log!("File options nobody knows: {left:?}");
        }
        self.open = true;
        Ok(())
    }

    unsafe fn add(&mut self, s: &Stream, place: usize) -> Result<()> {
        unsafe {
            let st = (a().avformat_new_stream)(self.ctx, std::ptr::null());
            if st.is_null() {
                return Err(Error::new("out of memory"));
            }
            let st = &mut *st;
            let tick = q(s.tick.0, s.tick.1);
            st.time_base = tick;
            let p = &mut *st.codecpar;
            p.codec_id = codec_id(s.codec);
            p.bit_rate = s.bitrate;
            if !s.extradata.is_empty() {
                let room = (a().av_mallocz)(s.extradata.len() + AV_INPUT_BUFFER_PADDING_SIZE as usize) as *mut u8;
                if room.is_null() {
                    return Err(Error::new("out of memory"));
                }
                std::ptr::copy_nonoverlapping(s.extradata.as_ptr(), room, s.extradata.len());
                (p.extradata, p.extradata_size) = (room, s.extradata.len() as i32);
            }
            let set = |d: &mut *mut AVDictionary, key: &str, value: &str| {
                (a().av_dict_set)(d, c(key).as_ptr(), c(value).as_ptr(), 0);
            };
            if s.is_video() {
                p.codec_type = AVMEDIA_TYPE_VIDEO;
                (p.width, p.height) = (s.width, s.height);
                p.format = if s.ten_bit { AV_PIX_FMT_YUV420P10LE } else { AV_PIX_FMT_YUV420P };
                p.sample_aspect_ratio = q(1, 1);
                p.framerate = q(s.fps.0, s.fps.1);
                p.color_range = AVCOL_RANGE_MPEG;
                p.chroma_location = AVCHROMA_LOC_LEFT;
                (p.color_primaries, p.color_trc, p.color_space) =
                    if s.hdr { (AVCOL_PRI_BT2020, AVCOL_TRC_SMPTE2084, AVCOL_SPC_BT2020_NCL) } else { (AVCOL_PRI_BT709, AVCOL_TRC_BT709, AVCOL_SPC_BT709) };
                st.avg_frame_rate = q(s.fps.0, s.fps.1);
                st.r_frame_rate = st.avg_frame_rate;
                if s.codec == Codec::Hevc {
                    // Apple and many editors only take HEVC with this mark.
                    p.codec_tag = u32::from_le_bytes(*b"hvc1");
                }
            } else {
                p.codec_type = AVMEDIA_TYPE_AUDIO;
                (p.sample_rate, p.frame_size) = (s.rate, if s.codec == Codec::Pcm { 0 } else { s.frame });
                (a().av_channel_layout_default)(&mut p.ch_layout, s.channels);
                p.format = if s.codec == Codec::Aac { AV_SAMPLE_FMT_FLTP } else { AV_SAMPLE_FMT_S32 };
                if s.codec != Codec::Aac {
                    (p.bits_per_coded_sample, p.bits_per_raw_sample) = (24, 24);
                }
                if s.codec == Codec::Aac {
                    p.initial_padding = 1024;
                }
                // Players take the first sound track unless another one is marked.
                let first = (0..place).all(|n| (*(*(*(*self.ctx).streams.add(n))).codecpar).codec_type != AVMEDIA_TYPE_AUDIO);
                if first {
                    st.disposition |= AV_DISPOSITION_DEFAULT as i32;
                }
                if !s.title.is_empty() {
                    set(&mut st.metadata, "title", &s.title);
                    set(&mut st.metadata, "handler_name", &s.title);
                }
            }
            self.ticks.push(tick);
            self.last.push(i64::MIN);
            Ok(())
        }
    }

    /// Pair a copied video track with a new mix. The video retains its original
    /// extradata, colour tags and time base, including HDR.
    pub(crate) fn add_mix(&mut self, stream: &Stream) -> Result<()> {
        let index = self.ticks.len();
        if index == 0 || index > 254 || stream.is_video() {
            return Err(Error::new("invalid mix layout"));
        }
        unsafe {
            self.add(stream, index)?;
        }
        self.places = (0..=index).map(Some).collect();
        Ok(())
    }

    pub fn write(&mut self, p: &Packet) -> Result<()> {
        let Some(place) = self.places.get(p.stream as usize).copied().flatten() else { return Ok(()) };
        self.write_at(place, p, 1)
    }

    /// A short freshly encoded section using the time base of the original track.
    pub(crate) fn prefix(&mut self, at: f64, duration: f64, key: bool, data: &[u8]) -> Result<()> {
        let tick = self.ticks[0];
        let ticks = |time: f64| (time * tick.den as f64 / tick.num as f64).round() as i64;
        let pts = ticks(at);
        let packet = Packet { stream: 0, key, pts, dts: pts, data, pointer: None };
        self.write_at(0, &packet, (ticks(at + duration) - pts).max(1))
    }

    fn write_at(&mut self, place: usize, p: &Packet, duration: i64) -> Result<()> {
        unsafe {
            let st = &**(*self.ctx).streams.add(place);
            let tick = self.ticks[place];
            let micro = q(1, 1_000_000);
            // Everything is counted from the same moment, rounded once.
            let base = (a().av_rescale_q)(self.base, micro, tick);
            let (pts, mut dts) = (p.pts - base, p.dts - base);
            if dts <= self.last[place] {
                dts = self.last[place] + 1;
            }
            let pts = pts.max(dts);
            self.last[place] = dts;
            check((a().av_new_packet)(self.packet.0, p.data.len() as i32), "packet")?;
            let out = &mut *self.packet.0;
            std::ptr::copy_nonoverlapping(p.data.as_ptr(), out.data, p.data.len());
            (out.pts, out.dts, out.stream_index) = (pts, dts, place as i32);
            out.duration = if (*st.codecpar).codec_type == AVMEDIA_TYPE_VIDEO { duration } else { (*st.codecpar).frame_size as i64 };
            out.flags = if p.key { AV_PKT_FLAG_KEY as i32 } else { 0 };
            self.end = self.end.max((a().av_rescale_q)(pts + out.duration, tick, micro));
            (a().av_packet_rescale_ts)(self.packet.0, tick, st.time_base);
            self.bytes += p.data.len() as u64;
            check((a().av_interleaved_write_frame)(self.ctx, self.packet.0), "writing the file")?;
        }
        Ok(())
    }

    pub(crate) fn about(&mut self, key: &str, value: &str) {
        if !value.is_empty() {
            unsafe { (a().av_dict_set)(&mut (*self.ctx).metadata, c(key).as_ptr(), c(value).as_ptr(), 0) };
        }
    }

    /// A stream with the same content as one of another file.
    pub(crate) fn copy_stream(&mut self, from: &Reader, stream: usize) -> Result<()> {
        unsafe {
            let s = from.stream(stream);
            let st = (a().avformat_new_stream)(self.ctx, std::ptr::null());
            if st.is_null() {
                return Err(Error::new("out of memory"));
            }
            check((a().avcodec_parameters_copy)((*st).codecpar, s.codecpar), "stream")?;
            let hevc = (*s.codecpar).codec_id == AV_CODEC_ID_HEVC;
            (*(*st).codecpar).codec_tag = if hevc { u32::from_le_bytes(*b"hvc1") } else { 0 };
            ((*st).time_base, (*st).avg_frame_rate, (*st).r_frame_rate, (*st).disposition) = (s.time_base, s.avg_frame_rate, s.r_frame_rate, s.disposition);
            for key in [c"title", c"handler_name"] {
                let e = (a().av_dict_get)(s.metadata, key.as_ptr(), std::ptr::null(), 0);
                if !e.is_null() {
                    (a().av_dict_set)(&mut (*st).metadata, key.as_ptr(), (*e).value, 0);
                }
            }
            self.ticks.push(s.time_base);
            self.last.push(i64::MIN);
            Ok(())
        }
    }

    /// A stream that an encoder fills.
    pub(crate) unsafe fn encoder_stream(&mut self, encoder: *const AVCodecContext, tick: AVRational) -> Result<()> {
        unsafe {
            let st = (a().avformat_new_stream)(self.ctx, std::ptr::null());
            if st.is_null() {
                return Err(Error::new("out of memory"));
            }
            check((a().avcodec_parameters_from_context)((*st).codecpar, encoder), "stream")?;
            ((*st).time_base, (*st).avg_frame_rate) = (tick, q(tick.den, tick.num));
            self.ticks.push(tick);
            self.last.push(i64::MIN);
            Ok(())
        }
    }

    pub(crate) fn start(&mut self, options: &[(&str, &str)]) -> Result<()> {
        self.write_header(&options.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<Vec<_>>())
    }

    /// Writes a packet of another file, moved by `shift` seconds.
    pub(crate) fn copy(&mut self, p: &Piece, place: usize, shift: f64) -> Result<()> {
        unsafe {
            let tick = self.ticks[place];
            let from = &*p.packet.0;
            let second = tick.den as f64 / tick.num as f64;
            let pts = ((p.time + shift) * second).round() as i64;
            let behind = if from.dts == i64::MIN || from.pts == i64::MIN { 0 } else { from.pts - from.dts };
            let mut dts = pts - behind;
            if dts <= self.last[place] {
                dts = self.last[place] + 1;
            }
            self.last[place] = dts;
            // Keep reference-counted packet data and skip-sample side data.
            // The demuxer remains free to reuse its packet on the next read.
            (a().av_packet_unref)(self.packet.0);
            check((a().av_packet_ref)(self.packet.0, p.packet.0), "packet")?;
            let to = &mut *self.packet.0;
            (to.pts, to.dts, to.stream_index, to.pos) = (pts.max(dts), dts, place as i32, -1);
            self.end = self.end.max(((p.time + shift) * 1e6) as i64);
            self.bytes += from.size as u64;
            (a().av_packet_rescale_ts)(self.packet.0, tick, (**(*self.ctx).streams.add(place)).time_base);
            check((a().av_interleaved_write_frame)(self.ctx, self.packet.0), "writing the file")?;
        }
        Ok(())
    }

    pub(crate) fn copy_raw(&mut self, p: &Pack, place: usize, tick: AVRational) -> Result<()> {
        unsafe {
            (*p.0).stream_index = place as i32;
            (a().av_packet_rescale_ts)(p.0, tick, (**(*self.ctx).streams.add(place)).time_base);
            check((a().av_interleaved_write_frame)(self.ctx, p.0), "writing the file")?;
        }
        Ok(())
    }

    /// A chapter that begins at `at` microseconds on the clock of the streams.
    pub fn chapter(&mut self, at: i64, name: &str) {
        self.chapters.push(((at - self.base).max(0), name.into()));
    }

    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    pub fn seconds(&self) -> f64 {
        self.end as f64 / 1e6
    }

    pub fn finish(mut self) -> Result<()> {
        unsafe { self.add_chapters() };
        self.open = false;
        let written = check(unsafe { (a().av_write_trailer)(self.ctx) }, "finishing the file");
        let closed = check(unsafe { (a().avio_closep)(&mut (*self.ctx).pb) }, "closing the file");
        written.and(closed).map(|_| ())
    }

    unsafe fn add_chapters(&mut self) {
        let end = self.end;
        self.chapters.retain(|c| c.0 < end);
        if self.chapters.is_empty() {
            return;
        }
        self.chapters.sort();
        // The time before the first marker needs a chapter too.
        if self.chapters[0].0 > 0 {
            self.chapters.insert(0, (0, replay_core::tr("Начало", "Start").into()));
        }
        unsafe {
            let count = self.chapters.len();
            let list = (a().av_mallocz)(count * size_of::<*mut AVChapter>()) as *mut *mut AVChapter;
            for (n, (start, name)) in self.chapters.iter().enumerate() {
                let ch = (a().av_mallocz)(size_of::<AVChapter>()) as *mut AVChapter;
                (*ch).id = n as i64 + 1;
                (*ch).time_base = q(1, 1_000_000);
                (*ch).start = *start;
                (*ch).end = self.chapters.get(n + 1).map_or(end, |c| c.0);
                (a().av_dict_set)(&mut (*ch).metadata, c"title".as_ptr(), c(name).as_ptr(), 0);
                *list.add(n) = ch;
            }
            ((*self.ctx).chapters, (*self.ctx).nb_chapters) = (list, count as u32);
        }
    }
}

impl Drop for Muxer {
    fn drop(&mut self) {
        unsafe {
            if !self.ctx.is_null() {
                if self.open {
                    (a().av_write_trailer)(self.ctx);
                }
                (a().avio_closep)(&mut (*self.ctx).pb);
                (a().avformat_free_context)(self.ctx);
            }
        }
    }
}

/// `2026-12-31T18:30:05Z`
fn iso(ms: i64) -> String {
    let (days, rest) = (ms.div_euclid(86_400_000), ms.rem_euclid(86_400_000) / 1000);
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + (m <= 2) as i64;
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rest / 3600, rest / 60 % 60, rest % 60)
}

#[cfg(test)]
mod tests {
    #[test]
    fn dates() {
        assert_eq!(super::iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(super::iso(1_798_741_805_000), "2026-12-31T18:30:05Z");
        assert_eq!(super::iso(1_709_164_800_000), "2024-02-29T00:00:00Z");
    }
}
