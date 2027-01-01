//! FFmpeg for RePlay: encoders, files and the decoders of the editor.
//!
//! The libraries are loaded when something is recorded or played, not when the program starts, so RePlay needs next to no
//! memory while it only waits. They are separate DLLs that anyone may replace, as the LGPL wants it.

mod decode;
mod encode;
pub mod effects;
pub mod dub;
pub mod inset;
pub mod motion;
mod export;
mod mux;
mod preview;
#[allow(warnings, clippy::all)]
#[rustfmt::skip]
pub mod sys;

pub use decode::*;
pub use encode::*;
pub use export::*;
pub use mux::*;
pub use preview::*;

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::fmt;
use std::sync::OnceLock;
use sys::*;

#[derive(Clone, Debug)]
pub struct Error {
    pub code: i32,
    pub text: String,
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn new(text: impl Into<String>) -> Self {
        Error { code: 0, text: text.into() }
    }

    /// More input is needed, or output has to be collected first.
    pub fn is_again(&self) -> bool {
        self.code == AGAIN
    }

    pub fn is_end(&self) -> bool {
        self.code == END
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.text)
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::new(e.to_string())
    }
}

impl From<Error> for std::io::Error {
    fn from(e: Error) -> Self {
        std::io::Error::other(e.text)
    }
}

/// EAGAIN
pub const AGAIN: i32 = -11;
/// 'EOF '
pub const END: i32 = -0x20464F45;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
}

macro_rules! library {
    ($name:ident: $($dll:literal { $(fn $f:ident($($p:ident: $t:ty),* $(,)?) $(-> $r:ty)?;)* })*) => {
        #[allow(non_snake_case)]
        pub struct $name { $($(pub $f: unsafe extern "C" fn($($p: $t),*) $(-> $r)?,)*)* }
        impl $name {
            fn load() -> Result<Self> {
                unsafe { Ok($name { $($($f: std::mem::transmute::<*mut c_void, unsafe extern "C" fn($($p: $t),*) $(-> $r)?>(find($dll, concat!(stringify!($f), "\0"))?),)*)* }) }
            }
        }
    };
}

type Ctx = *mut AVCodecContext;

library! { Av:
    "avutil-60.dll" {
        fn av_mallocz(size: usize) -> *mut c_void;
        fn av_realloc(p: *mut c_void, size: usize) -> *mut c_void;
        fn av_free(p: *mut c_void);
        fn av_strerror(code: c_int, text: *mut c_char, size: usize) -> c_int;
        fn av_frame_alloc() -> *mut AVFrame;
        fn av_frame_free(f: *mut *mut AVFrame);
        fn av_frame_unref(f: *mut AVFrame);
        fn av_frame_ref(to: *mut AVFrame, from: *const AVFrame) -> c_int;
        fn av_frame_get_buffer(f: *mut AVFrame, align: c_int) -> c_int;
        fn av_frame_make_writable(f: *mut AVFrame) -> c_int;
        fn av_frame_is_writable(f: *mut AVFrame) -> c_int;
        fn av_frame_new_side_data(f: *mut AVFrame, kind: AVFrameSideDataType, size: usize) -> *mut AVFrameSideData;
        fn av_opt_set(o: *mut c_void, name: *const c_char, value: *const c_char, flags: c_int) -> c_int;
        fn av_dict_set(d: *mut *mut AVDictionary, key: *const c_char, value: *const c_char, flags: c_int) -> c_int;
        fn av_dict_get(d: *const AVDictionary, key: *const c_char, prev: *const AVDictionaryEntry, flags: c_int) -> *mut AVDictionaryEntry;
        fn av_dict_free(d: *mut *mut AVDictionary);
        fn av_hwdevice_ctx_alloc(kind: AVHWDeviceType) -> *mut AVBufferRef;
        fn av_hwdevice_ctx_init(d: *mut AVBufferRef) -> c_int;
        fn av_hwdevice_ctx_create_derived(out: *mut *mut AVBufferRef, kind: AVHWDeviceType, from: *mut AVBufferRef, flags: c_int) -> c_int;
        fn av_hwframe_ctx_alloc(d: *mut AVBufferRef) -> *mut AVBufferRef;
        fn av_hwframe_ctx_init(f: *mut AVBufferRef) -> c_int;
        fn av_hwframe_ctx_create_derived(out: *mut *mut AVBufferRef, format: AVPixelFormat, d: *mut AVBufferRef, from: *mut AVBufferRef, flags: c_int) -> c_int;
        fn av_hwframe_get_buffer(f: *mut AVBufferRef, frame: *mut AVFrame, flags: c_int) -> c_int;
        fn av_hwframe_map(to: *mut AVFrame, from: *const AVFrame, flags: c_int) -> c_int;
        fn av_hwframe_transfer_data(to: *mut AVFrame, from: *const AVFrame, flags: c_int) -> c_int;
        fn av_buffer_ref(b: *const AVBufferRef) -> *mut AVBufferRef;
        fn av_buffer_unref(b: *mut *mut AVBufferRef);
        fn av_log_set_level(level: c_int);
        fn av_log_set_callback(f: Option<unsafe extern "C" fn(*mut c_void, c_int, *const c_char, *mut c_void)>);
        fn av_log_format_line2(p: *mut c_void, level: c_int, format: *const c_char, list: *mut c_void, line: *mut c_char, size: c_int, prefix: *mut c_int) -> c_int;
        fn av_channel_layout_default(l: *mut AVChannelLayout, channels: c_int);
        fn av_channel_layout_copy(to: *mut AVChannelLayout, from: *const AVChannelLayout) -> c_int;
        fn av_channel_layout_describe(l: *const AVChannelLayout, text: *mut c_char, size: usize) -> c_int;
        fn av_rescale_q(a: i64, from: AVRational, to: AVRational) -> i64;
        fn av_get_pix_fmt_name(f: AVPixelFormat) -> *const c_char;
        fn av_image_get_buffer_size(f: AVPixelFormat, w: c_int, h: c_int, align: c_int) -> c_int;
        fn av_version_info() -> *const c_char;
    }
    "swresample-6.dll" {
        fn swr_alloc_set_opts2(s: *mut *mut SwrContext, out: *const AVChannelLayout, out_format: AVSampleFormat, out_rate: c_int, from: *const AVChannelLayout, from_format: AVSampleFormat, from_rate: c_int, log: c_int, ctx: *mut c_void) -> c_int;
        fn swr_init(s: *mut SwrContext) -> c_int;
        fn swr_convert(s: *mut SwrContext, out: *const *mut u8, room: c_int, from: *const *const u8, count: c_int) -> c_int;
        fn swr_free(s: *mut *mut SwrContext);
    }
    "avcodec-62.dll" {
        fn avcodec_find_encoder_by_name(name: *const c_char) -> *const AVCodec;
        fn avcodec_find_decoder(id: AVCodecID) -> *const AVCodec;
        fn avcodec_alloc_context3(c: *const AVCodec) -> Ctx;
        fn avcodec_free_context(c: *mut Ctx);
        fn avcodec_open2(c: Ctx, codec: *const AVCodec, options: *mut *mut AVDictionary) -> c_int;
        fn avcodec_send_frame(c: Ctx, f: *const AVFrame) -> c_int;
        fn avcodec_receive_packet(c: Ctx, p: *mut AVPacket) -> c_int;
        fn avcodec_send_packet(c: Ctx, p: *const AVPacket) -> c_int;
        fn avcodec_receive_frame(c: Ctx, f: *mut AVFrame) -> c_int;
        fn avcodec_flush_buffers(c: Ctx);
        fn avcodec_parameters_from_context(p: *mut AVCodecParameters, c: *const AVCodecContext) -> c_int;
        fn avcodec_parameters_to_context(c: Ctx, p: *const AVCodecParameters) -> c_int;
        fn avcodec_parameters_copy(to: *mut AVCodecParameters, from: *const AVCodecParameters) -> c_int;
        fn avcodec_get_hw_config(c: *const AVCodec, index: c_int) -> *const AVCodecHWConfig;
        fn av_packet_alloc() -> *mut AVPacket;
        fn av_packet_free(p: *mut *mut AVPacket);
        fn av_packet_ref(dst: *mut AVPacket, src: *const AVPacket) -> c_int;
        fn av_packet_unref(p: *mut AVPacket);
        fn av_new_packet(p: *mut AVPacket, size: c_int) -> c_int;
        fn av_packet_rescale_ts(p: *mut AVPacket, from: AVRational, to: AVRational);
    }
    "avformat-62.dll" {
        fn avformat_alloc_output_context2(c: *mut *mut AVFormatContext, f: *const AVOutputFormat, name: *const c_char, file: *const c_char) -> c_int;
        fn avformat_new_stream(c: *mut AVFormatContext, codec: *const AVCodec) -> *mut AVStream;
        fn avio_open2(s: *mut *mut AVIOContext, url: *const c_char, flags: c_int, interrupt: *const AVIOInterruptCB, options: *mut *mut AVDictionary) -> c_int;
        fn avio_closep(s: *mut *mut AVIOContext) -> c_int;
        fn avio_size(s: *mut AVIOContext) -> i64;
        fn avformat_write_header(c: *mut AVFormatContext, options: *mut *mut AVDictionary) -> c_int;
        fn av_interleaved_write_frame(c: *mut AVFormatContext, p: *mut AVPacket) -> c_int;
        fn av_write_trailer(c: *mut AVFormatContext) -> c_int;
        fn avformat_free_context(c: *mut AVFormatContext);
        fn avformat_open_input(c: *mut *mut AVFormatContext, url: *const c_char, f: *const AVInputFormat, options: *mut *mut AVDictionary) -> c_int;
        fn avformat_find_stream_info(c: *mut AVFormatContext, options: *mut *mut AVDictionary) -> c_int;
        fn av_read_frame(c: *mut AVFormatContext, p: *mut AVPacket) -> c_int;
        fn avformat_seek_file(c: *mut AVFormatContext, stream: c_int, min: i64, t: i64, max: i64, flags: c_int) -> c_int;
        fn avformat_close_input(c: *mut *mut AVFormatContext);
        fn av_guess_frame_rate(c: *mut AVFormatContext, s: *mut AVStream, f: *mut AVFrame) -> AVRational;
    }
}

library! { Filters:
    "swscale-9.dll" {
        fn sws_getContext(w: c_int, h: c_int, f: AVPixelFormat, dw: c_int, dh: c_int, df: AVPixelFormat, flags: c_int, a: *mut c_void, b: *mut c_void, p: *const f64) -> *mut SwsContext;
        fn sws_scale(c: *mut SwsContext, src: *const *const u8, stride: *const c_int, y: c_int, h: c_int, dst: *const *mut u8, dst_stride: *const c_int) -> c_int;
        fn sws_freeContext(c: *mut SwsContext);
        fn sws_getCoefficients(space: c_int) -> *const c_int;
        fn sws_setColorspaceDetails(c: *mut SwsContext, inv: *const c_int, src_range: c_int, table: *const c_int, dst_range: c_int, brightness: c_int, contrast: c_int, saturation: c_int) -> c_int;
    }
    "avfilter-11.dll" {
        fn avfilter_get_by_name(name: *const c_char) -> *const AVFilter;
        fn avfilter_graph_alloc() -> *mut AVFilterGraph;
        fn avfilter_graph_create_filter(out: *mut *mut AVFilterContext, f: *const AVFilter, name: *const c_char, args: *const c_char, opaque: *mut c_void, g: *mut AVFilterGraph) -> c_int;
        fn avfilter_graph_parse_ptr(g: *mut AVFilterGraph, text: *const c_char, inputs: *mut *mut AVFilterInOut, outputs: *mut *mut AVFilterInOut, log: *mut c_void) -> c_int;
        fn avfilter_graph_config(g: *mut AVFilterGraph, log: *mut c_void) -> c_int;
        fn avfilter_graph_free(g: *mut *mut AVFilterGraph);
        fn avfilter_inout_alloc() -> *mut AVFilterInOut;
        fn avfilter_inout_free(i: *mut *mut AVFilterInOut);
        fn av_buffersrc_add_frame_flags(c: *mut AVFilterContext, f: *mut AVFrame, flags: c_int) -> c_int;
        fn av_buffersink_get_frame(c: *mut AVFilterContext, f: *mut AVFrame) -> c_int;
    }
}

fn folder() -> std::path::PathBuf {
    if let Some(f) = std::env::var_os("REPLAY_AV") {
        return f.into();
    }
    replay_core::paths::program_folder().join("av")
}

/// The libraries that are not where they should be. People copy the program without its folder, or start it inside of
/// an archive.
pub fn missing() -> Vec<&'static str> {
    missing_in(&folder())
}

fn missing_in(folder: &std::path::Path) -> Vec<&'static str> {
    ["avutil-60.dll", "swresample-6.dll", "avcodec-62.dll", "avformat-62.dll", "swscale-9.dll", "avfilter-11.dll"].into_iter().filter(|n| !folder.join(n).is_file()).collect()
}

unsafe fn find(dll: &str, function: &'static str) -> Result<*mut c_void> {
    const ALTERED_SEARCH_PATH: u32 = 8;
    let path = folder().join(dll);
    let wide: Vec<u16> = path.as_os_str().to_string_lossy().encode_utf16().chain([0]).collect();
    unsafe {
        let module = LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), ALTERED_SEARCH_PATH);
        if module.is_null() {
            return Err(Error::new(format!("{}: {}", path.display(), std::io::Error::last_os_error())));
        }
        let f = GetProcAddress(module, function.as_ptr() as _);
        if f.is_null() { Err(Error::new(format!("{dll} has no {}", function.trim_end_matches('\0')))) } else { Ok(f) }
    }
}

/// The libraries, loaded the first time they are needed.
pub fn av() -> Result<&'static Av> {
    static AV: OnceLock<Result<Av>> = OnceLock::new();
    AV.get_or_init(|| {
        let av = Av::load()?;
        unsafe {
            (av.av_log_set_level)(AV_LOG_WARNING as c_int);
            (av.av_log_set_callback)(Some(note));
        }
        Ok(av)
    })
    .as_ref()
    .map_err(Clone::clone)
}

pub fn filters() -> Result<&'static Filters> {
    static FILTERS: OnceLock<Result<Filters>> = OnceLock::new();
    av()?;
    FILTERS.get_or_init(Filters::load).as_ref().map_err(Clone::clone)
}

/// For code that only runs after the libraries were loaded.
pub(crate) fn a() -> &'static Av {
    av().expect("FFmpeg is loaded")
}

/// What FFmpeg complains about goes into the log, but not a hundred times.
unsafe extern "C" fn note(source: *mut c_void, level: c_int, format: *const c_char, list: *mut c_void) {
    use std::sync::Mutex;
    static LAST: Mutex<(String, u32)> = Mutex::new((String::new(), 0));
    if level > AV_LOG_WARNING as c_int {
        return;
    }
    let mut line = [0 as c_char; 512];
    let mut prefix = 1;
    let text = unsafe {
        (a().av_log_format_line2)(source, level, format, list, line.as_mut_ptr(), 512, &mut prefix);
        CStr::from_ptr(line.as_ptr()).to_string_lossy().trim().to_string()
    };
    // FFmpeg says this about the names of tracks that it wrote itself.
    if text.ends_with("UDTA parsing failed retrying raw") {
        return;
    }
    // Addresses would make the same line a new one every time.
    let text = match (text.find(" @ "), text.find(']')) {
        (Some(a), Some(b)) if a < b => format!("{}{}", &text[..a], &text[b..]),
        _ => text,
    };
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if last.0 == text {
        last.1 += 1;
        return;
    }
    if last.1 > 0 {
        replay_core::log!("FFmpeg: the last line came {} more times", last.1);
    }
    replay_core::log!("FFmpeg: {text}");
    *last = (text, 0);
}

/// Turns an FFmpeg result into a Rust one.
pub(crate) fn check(code: c_int, what: &str) -> Result<c_int> {
    if code >= 0 {
        return Ok(code);
    }
    let mut text = [0 as c_char; 256];
    let text = unsafe {
        (a().av_strerror)(code, text.as_mut_ptr(), 256);
        CStr::from_ptr(text.as_ptr()).to_string_lossy().into_owned()
    };
    Err(Error { code, text: format!("{what}: {text}") })
}

pub(crate) fn c(text: &str) -> CString {
    CString::new(text.replace('\0', " ")).unwrap()
}

pub(crate) fn q(num: i32, den: i32) -> AVRational {
    AVRational { num, den }
}

/// Options by name, as on FFmpeg's command line.
pub(crate) struct Options(pub *mut AVDictionary);

impl Options {
    pub fn new(list: &[(String, String)]) -> Self {
        let mut o = Options(std::ptr::null_mut());
        for (key, value) in list {
            o.set(key, value);
        }
        o
    }

    pub fn set(&mut self, key: &str, value: &str) {
        unsafe { (a().av_dict_set)(&mut self.0, c(key).as_ptr(), c(value).as_ptr(), 0) };
    }

    /// Names that nobody took.
    pub fn left(&self) -> Vec<String> {
        let mut names = Vec::new();
        let mut e: *const AVDictionaryEntry = std::ptr::null();
        loop {
            e = unsafe { (a().av_dict_get)(self.0, c"".as_ptr(), e, AV_DICT_IGNORE_SUFFIX as c_int) };
            if e.is_null() {
                return names;
            }
            names.push(unsafe { CStr::from_ptr((*e).key).to_string_lossy().into_owned() });
        }
    }
}

impl Drop for Options {
    fn drop(&mut self) {
        unsafe { (a().av_dict_free)(&mut self.0) };
    }
}

/// A picture or a piece of sound. Clones share the data.
pub struct Frame(*mut AVFrame);

unsafe impl Send for Frame {}

impl Frame {
    pub fn empty() -> Result<Self> {
        let f = unsafe { (av()?.av_frame_alloc)() };
        if f.is_null() { Err(Error::new("out of memory")) } else { Ok(Frame(f)) }
    }

    pub fn raw(&self) -> *mut AVFrame {
        self.0
    }

    #[allow(clippy::should_implement_trait)]
    pub fn get(&self) -> &AVFrame {
        unsafe { &*self.0 }
    }

    pub fn get_mut(&mut self) -> &mut AVFrame {
        unsafe { &mut *self.0 }
    }

    /// The Direct3D texture and its slice, for pictures that live on the graphics card.
    pub fn texture(&self) -> Option<(*mut c_void, usize)> {
        let f = self.get();
        (f.format == AV_PIX_FMT_D3D11).then_some((f.data[0] as *mut c_void, f.data[1] as usize))
    }

    /// An NV12, P010 or BGRA picture in memory.
    pub fn picture(width: i32, height: i32, format: AVPixelFormat) -> Result<Self> {
        let mut f = Frame::empty()?;
        let inner = f.get_mut();
        (inner.width, inner.height, inner.format) = (width, height, format);
        check(unsafe { (a().av_frame_get_buffer)(f.0, 0) }, "picture buffer")?;
        Ok(f)
    }
}

impl Clone for Frame {
    fn clone(&self) -> Self {
        let f = Frame::empty().expect("memory for a frame");
        unsafe { (a().av_frame_ref)(f.0, self.0) };
        f
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        unsafe { (a().av_frame_free)(&mut self.0) };
    }
}

pub(crate) struct Pack(pub *mut AVPacket);

unsafe impl Send for Pack {}

impl Pack {
    pub fn new() -> Result<Self> {
        let p = unsafe { (av()?.av_packet_alloc)() };
        if p.is_null() { Err(Error::new("out of memory")) } else { Ok(Pack(p)) }
    }

    pub fn bytes(&self) -> &[u8] {
        unsafe {
            let p = &*self.0;
            if p.size == 0 { &[] } else { std::slice::from_raw_parts(p.data, p.size as usize) }
        }
    }
}

impl Drop for Pack {
    fn drop(&mut self) {
        unsafe { (a().av_packet_free)(&mut self.0) };
    }
}

/// A counted reference to something of FFmpeg.
pub(crate) struct Shared(pub *mut AVBufferRef);

unsafe impl Send for Shared {}

impl Shared {
    pub fn again(&self) -> *mut AVBufferRef {
        unsafe { (a().av_buffer_ref)(self.0) }
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        unsafe { (a().av_buffer_unref)(&mut self.0) };
    }
}

pub fn version() -> String {
    av().map_or_else(|e| e.text, |a| unsafe { CStr::from_ptr((a.av_version_info)()).to_string_lossy().into_owned() })
}

/// AVD3D11VADeviceContext and AVD3D11VAFramesContext of libavutil/hwcontext_d3d11va.h.
#[repr(C)]
pub(crate) struct D3d11Device {
    pub device: *mut c_void,
    pub context: *mut c_void,
    pub video_device: *mut c_void,
    pub video_context: *mut c_void,
    pub lock: Option<unsafe extern "C" fn(*mut c_void)>,
    pub unlock: Option<unsafe extern "C" fn(*mut c_void)>,
    pub lock_ctx: *mut c_void,
    pub bind_flags: u32,
    pub misc_flags: u32,
}

#[repr(C)]
pub(crate) struct D3d11Frames {
    pub texture: *mut c_void,
    pub bind_flags: u32,
    pub misc_flags: u32,
    pub infos: *mut c_void,
}

/// A Direct3D 11 device that FFmpeg may use. The pointer is an `ID3D11Device`, FFmpeg takes a reference of its own.
pub(crate) fn d3d11_device(device: *mut c_void) -> Result<Shared> {
    #[repr(C)]
    struct Unknown {
        table: *const [unsafe extern "system" fn(*mut c_void) -> u32; 3],
    }
    unsafe {
        let d = Shared((av()?.av_hwdevice_ctx_alloc)(AV_HWDEVICE_TYPE_D3D11VA));
        if d.0.is_null() {
            return Err(Error::new("no Direct3D support"));
        }
        // AddRef, because FFmpeg releases the device when it is done.
        ((*(*(device as *mut Unknown)).table)[1])(device);
        let context = (*d.0).data as *mut AVHWDeviceContext;
        (*((*context).hwctx as *mut D3d11Device)).device = device;
        check((a().av_hwdevice_ctx_init)(d.0), "Direct3D device")?;
        Ok(d)
    }
}

#[cfg(test)]
mod missing_tests {
    #[test]
    fn a_folder_without_libraries_is_noticed() {
        assert_eq!(super::missing(), Vec::<&str>::new());
        let empty = std::env::temp_dir().join(format!("replay-empty-{}", std::process::id()));
        std::fs::create_dir_all(&empty).unwrap();
        std::fs::write(empty.join("avutil-60.dll"), "").unwrap();
        let list = super::missing_in(&empty);
        std::fs::remove_dir_all(empty).unwrap();
        assert_eq!((list.len(), list[0]), (5, "swresample-6.dll"));
    }
}
