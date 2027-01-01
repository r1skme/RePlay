//! The replay buffer: the last seconds, minutes or hours of finished video and sound.
//!
//! Packets go into chunks that always start with a keyframe. A chunk is one block of memory or one file, and every packet
//! carries its own small header, so the index in memory is a few dozen bytes per chunk. That is what makes 24 hours
//! possible: keeping track of every packet would take more memory than a short replay itself.
//!
//! Chunk files start with a description of the streams. After a crash or a power cut each file can be read alone, so the
//! replay of an evening is not lost with the PC.

use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::os::windows::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum Codec {
    #[default]
    H264,
    Hevc,
    Av1,
    Aac,
    Flac,
    Pcm,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(default)]
pub struct Stream {
    pub codec: Codec,
    /// One tick is `tick.0 / tick.1` seconds.
    pub tick: (i32, i32),
    pub extradata: Vec<u8>,
    pub bitrate: i64,
    pub title: String,
    // Video
    pub width: i32,
    pub height: i32,
    pub fps: (i32, i32),
    pub ten_bit: bool,
    pub hdr: bool,
    // Sound
    pub rate: i32,
    pub channels: i32,
    pub frame: i32,
}

impl Stream {
    pub fn is_video(&self) -> bool {
        self.width > 0
    }

    /// Round the boundary only once. At 60 fps, independently truncating
    /// the timestamp and frame duration loses a microsecond every session.
    fn frame_end(&self, pts: i64) -> i64 {
        if self.tick == (self.fps.1, self.fps.0) {
            return self.micros(pts.saturating_add(1));
        }
        let den = i128::from(self.tick.1.max(1));
        let fps = i128::from(self.fps.0.max(1));
        let time = i128::from(pts) * i128::from(self.tick.0) * 1_000_000;
        let partial = time.rem_euclid(den) * fps + i128::from(self.fps.1.max(1)) * 1_000_000 * den;
        (time.div_euclid(den) + partial / (den * fps)).clamp(i64::MIN as i128, i64::MAX as i128) as i64
    }

    /// Microseconds.
    pub fn micros(&self, t: i64) -> i64 {
        (t as i128 * self.tick.0 as i128 * 1_000_000 / self.tick.1.max(1) as i128) as i64
    }
}

/// What a file needs to know about the streams. Stream 0 is the video.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(default)]
pub struct Format {
    pub streams: Vec<Stream>,
    /// Unix time in milliseconds of time 0 of the streams.
    pub began: i64,
    pub game: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Packet<'a> {
    pub stream: u8,
    pub key: bool,
    pub pts: i64,
    pub dts: i64,
    pub data: &'a [u8],
    /// Optional local guide data. Never passed as payload to a media muxer.
    pub pointer: Option<crate::guide::Trace>,
}

const HEAD: usize = 22;
const MAGIC: &[u8; 8] = b"RePlay\x00\x01";
pub const EXTENSION: &str = "rpchunk";

fn put(out: &mut Vec<u8>, p: &Packet) {
    let count = p.pointer.map_or(0, |p| p.earlier().len() as u8);
    let size = p.data.len() + if p.pointer.is_some() { crate::guide::Trace::packed_size(count) } else { 0 };
    out.reserve(HEAD + size);
    out.push(p.stream);
    out.push(p.key as u8 | (u8::from(p.pointer.is_some()) << 1) | (count << 2));
    out.extend_from_slice(&(size as u32).to_le_bytes());
    out.extend_from_slice(&p.pts.to_le_bytes());
    out.extend_from_slice(&p.dts.to_le_bytes());
    out.extend_from_slice(p.data);
    if let Some(trace) = p.pointer {
        trace.pack(out);
    }
}

enum Body {
    Memory(Vec<u8>),
    Disk { file: Option<File>, path: PathBuf, head: u64, remove: AtomicBool },
}

struct Chunk {
    format: Arc<Format>,
    session: u32,
    /// Microseconds of the first and after the newest video frame.
    start: i64,
    body: Body,
}

impl Drop for Chunk {
    fn drop(&mut self) {
        if let Body::Disk { file, path, remove, .. } = &mut self.body
            && remove.load(Ordering::Relaxed)
        {
            drop(file.take());
            let _ = std::fs::remove_file(path);
        }
    }
}

#[derive(Clone)]
struct Part {
    chunk: Arc<Chunk>,
    length: u64,
    end: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    Memory,
    Disk(PathBuf),
}

#[derive(Clone)]
pub struct Settings {
    pub keep_secs: u32,
    pub place: Place,
    /// 0 for no limit.
    pub max_bytes: u64,
}

/// Chunks of a replay on a disk are this long. In memory every group of pictures is one.
const DISK_CHUNK: i64 = 10_000_000;
const WRITE_AT: usize = 1 << 20;
/// A quiet screen makes little data. A crash still must not cost more than these microseconds.
const WRITE_AFTER: i64 = 2_000_000;

// Parallel displays can share both the process and exact start timestamp.
// Sorting by this id keeps every recovered take contiguous on disk.
static NEXT_RING: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
pub struct Ring {
    id: u32,
    settings: Settings,
    format: Option<Arc<Format>>,
    session: u32,
    done: VecDeque<Part>,
    open: Option<Open>,
    sealed_bytes: u64,
    /// A sum of spans, independent of the PTS origin of each capture session.
    sealed_micros: i64,
    rotate: bool,
    /// The size of the last chunk in memory, to ask for the right amount at once.
    usual: usize,
    counter: u32,
}

struct Open {
    chunk: Arc<Chunk>,
    /// Everything in memory mode, and what is not written yet on a disk.
    buffer: Vec<u8>,
    written: u64,
    /// The end of the video when it was written last.
    saved: i64,
    end: i64,
}

impl Part {
    fn micros(&self) -> i64 {
        self.end.saturating_sub(self.chunk.start).max(0)
    }
}

impl Ring {
    pub fn new(settings: Settings) -> io::Result<Self> {
        if let Place::Disk(folder) = &settings.place {
            std::fs::create_dir_all(folder)?;
        }
        Ok(Ring {
            id: NEXT_RING.fetch_add(1, Ordering::Relaxed),
            settings,
            format: None,
            session: 0,
            done: VecDeque::new(),
            open: None,
            sealed_bytes: 0,
            sealed_micros: 0,
            rotate: false,
            usual: 1 << 20,
            counter: 0,
        })
    }

    /// Existing chunks own their storage. Switch only at the next keyframe,
    /// leaving the old frames available even across RAM/disk changes.
    pub fn reconfigure(&mut self, settings: Settings) -> io::Result<()> {
        if self.settings.place != settings.place {
            if let Place::Disk(path) = &settings.place {
                std::fs::create_dir_all(path)?;
            }
            self.rotate = true;
        }
        self.settings = settings;
        self.forget();
        Ok(())
    }

    /// The streams changed. What was kept stays, and is saved as a file of its own.
    pub fn set_format(&mut self, format: Format) -> io::Result<()> {
        self.seal()?;
        self.format = Some(Arc::new(format));
        self.session += 1;
        Ok(())
    }

    pub fn push(&mut self, p: &Packet) -> io::Result<()> {
        let Some(format) = self.format.clone() else { return Ok(()) };
        let Some(stream) = format.streams.get(p.stream as usize) else { return Ok(()) };
        if stream.is_video() {
            let t = stream.micros(p.pts);
            let shortest = if self.settings.place == Place::Memory { 0 } else { DISK_CHUNK };
            if p.key && (self.rotate || self.open.as_ref().is_none_or(|o| t - o.chunk.start >= shortest)) {
                if let Some(old) = &mut self.open {
                    old.end = old.end.max(t);
                }
                self.seal()?;
                self.begin(format.clone(), t)?;
                self.rotate = false;
                self.forget();
            }
            if let Some(o) = &mut self.open {
                o.end = o.end.max(stream.frame_end(p.pts));
            }
        }
        // Sound from before the first keyframe has no picture.
        let Some(o) = &mut self.open else { return Ok(()) };
        put(&mut o.buffer, p);
        if matches!(o.chunk.body, Body::Disk { .. }) && (o.buffer.len() >= WRITE_AT || o.end - o.saved >= WRITE_AFTER) {
            o.write()?;
        }
        Ok(())
    }

    fn begin(&mut self, format: Arc<Format>, start: i64) -> io::Result<()> {
        let mut written = 0;
        let (body, room) = match &self.settings.place {
            Place::Memory => (Body::Memory(Vec::new()), self.usual + self.usual / 8),
            Place::Disk(folder) => {
                // Never truncate an older live snapshot or a recoverable file.
                let (file, path) = loop {
                    self.counter = self.counter.checked_add(1).ok_or(io::ErrorKind::InvalidData)?;
                    let path = folder.join(format!("{:013}-{}-{:08X}-{:06}.{EXTENSION}", format.began.max(0), std::process::id(), self.id, self.counter));
                    match OpenOptions::new().read(true).write(true).create_new(true).share_mode(1).open(&path) {
                        Ok(file) => break (file, path),
                        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                        Err(e) => return Err(e),
                    }
                };
                let text = serde_json::to_vec(&*format)?;
                let mut head = MAGIC.to_vec();
                head.extend_from_slice(&(text.len() as u32).to_le_bytes());
                head.extend_from_slice(&text);
                write_at(&file, &head, 0)?;
                written = head.len() as u64;
                (Body::Disk { file: Some(file), path, head: written, remove: AtomicBool::new(true) }, WRITE_AT + (WRITE_AT >> 1))
            }
        };
        let chunk = Arc::new(Chunk { format, session: self.session, start, body });
        self.open = Some(Open { chunk, buffer: Vec::with_capacity(room), written, saved: start, end: start });
        Ok(())
    }

    fn seal(&mut self) -> io::Result<()> {
        let Some(mut o) = self.open.take() else { return Ok(()) };
        let part = match &o.chunk.body {
            Body::Memory(_) => {
                self.usual = o.buffer.len().clamp(1 << 16, 1 << 28);
                // Savers only ever get copies of an open chunk, so it has one owner here.
                o.buffer.shrink_to(o.buffer.len() + o.buffer.len() / 4);
                let length = o.buffer.len() as u64;
                let (format, session, start) = (o.chunk.format.clone(), o.chunk.session, o.chunk.start);
                Part { chunk: Arc::new(Chunk { format, session, start, body: Body::Memory(o.buffer) }), length, end: o.end }
            }
            Body::Disk { .. } => {
                o.write()?;
                // A short, optional footer speeds up recovery of long buffers.
                // Older readers ignore tails shorter than a packet header.
                if let Body::Disk { file: Some(file), .. } = &o.chunk.body {
                    let mut footer = [0u8; 20];
                    footer[..4].copy_from_slice(b"RPT1");
                    footer[4..12].copy_from_slice(&o.chunk.start.to_le_bytes());
                    footer[12..20].copy_from_slice(&o.end.to_le_bytes());
                    write_at(file, &footer, o.written)?;
                }
                Part { chunk: o.chunk, length: o.written, end: o.end }
            }
        };
        self.sealed_bytes += part.length;
        self.sealed_micros += part.micros();
        self.done.push_back(part);
        Ok(())
    }

    fn micros(&self) -> i64 {
        self.sealed_micros + self.open.as_ref().map_or(0, |o| o.end.saturating_sub(o.chunk.start).max(0))
    }

    /// Retain a complete keyframe group at the left boundary. Independent
    /// clocks in successive sessions must never keep stale data indefinitely.
    fn forget(&mut self) {
        let keep = self.settings.keep_secs as i64 * 1_000_000;
        while let Some(first) = self.done.front() {
            let old = self.micros() - first.micros() >= keep;
            let much = self.settings.max_bytes > 0 && self.sealed_bytes > self.settings.max_bytes;
            if !old && !much {
                break;
            }
            self.drop_oldest();
        }
    }

    /// True when there was something to drop. For a drive that is running full.
    pub fn drop_oldest(&mut self) -> bool {
        let Some(p) = self.done.pop_front() else { return false };
        self.sealed_bytes -= p.length;
        self.sealed_micros -= p.micros();
        true
    }

    pub fn clear(&mut self) {
        self.done.clear();
        self.open = None;
        self.sealed_bytes = 0;
        self.sealed_micros = 0;
    }

    /// Total time and bytes currently available across capture sessions.
    pub fn held(&self) -> (f64, u64) {
        (self.micros() as f64 / 1e6, self.sealed_bytes + self.open.as_ref().map_or(0, |o| o.written + o.buffer.len() as u64))
    }

    /// Everything from the last `seconds`, one part for every session, oldest first.
    pub fn snapshot(&mut self, seconds: Option<f64>) -> io::Result<Vec<Snapshot>> {
        // A 15-second clip out of a day should touch just the tail of the queue.
        let mut first = self.done.len();
        let mut left = seconds.map_or(i64::MAX, |s| (s * 1e6) as i64);
        left = left.saturating_sub(self.micros() - self.sealed_micros);
        for part in self.done.iter().rev() {
            if left <= 0 {
                break;
            }
            left = left.saturating_sub(part.micros());
            first -= 1;
        }
        let mut parts: Vec<Part> = self.done.range(first.saturating_sub(1)..).cloned().collect();
        if let Some(o) = &mut self.open {
            parts.push(match &o.chunk.body {
                Body::Memory(_) => {
                    let (format, session, start) = (o.chunk.format.clone(), o.chunk.session, o.chunk.start);
                    let length = o.buffer.len() as u64;
                    Part { chunk: Arc::new(Chunk { format, session, start, body: Body::Memory(o.buffer.clone()) }), length, end: o.end }
                }
                Body::Disk { .. } => {
                    o.write()?;
                    Part { chunk: o.chunk.clone(), length: o.written, end: o.end }
                }
            });
        }
        let mut snapshots: Vec<Snapshot> = Vec::new();
        for p in parts {
            match snapshots.last_mut() {
                Some(s) if s.parts[0].chunk.session == p.chunk.session => s.parts.push(p),
                _ => snapshots.push(Snapshot { format: p.chunk.format.clone(), parts: vec![p], from: i64::MIN }),
            }
        }
        if let Some(seconds) = seconds {
            // Sessions have clocks of their own, so the rest is counted in lengths, from the newest back.
            let mut left = (seconds * 1e6) as i64;
            let mut keep = snapshots.len();
            for s in snapshots.iter_mut().rev() {
                if left <= 0 {
                    break;
                }
                keep -= 1;
                let (start, end) = (s.parts[0].chunk.start, s.parts.last().unwrap().end);
                // Times are rounded, and a keyframe exactly at the wanted moment must not be missed for a microsecond.
                s.from = (end - left + 1_000).max(start);
                left -= end - start;
                // One chunk more, because its sound may belong to the next one.
                let first = s.parts.iter().rposition(|p| p.chunk.start <= s.from).unwrap_or(0).saturating_sub(1);
                s.parts.drain(..first);
            }
            snapshots.drain(..keep);
        }
        Ok(snapshots)
    }
}

impl Open {
    fn write(&mut self) -> io::Result<()> {
        if let Body::Disk { file: Some(file), .. } = &self.chunk.body {
            write_at(file, &self.buffer, self.written)?;
            self.written += self.buffer.len() as u64;
            self.buffer.clear();
            self.saved = self.end;
        }
        Ok(())
    }
}

fn write_at(file: &File, data: &[u8], at: u64) -> io::Result<()> {
    let mut done = 0;
    while done < data.len() {
        let n = file.seek_write(&data[done..], at + done as u64)?;
        if n == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        done += n;
    }
    Ok(())
}

/// A piece of the replay that stays readable while the recording goes on.
pub struct Snapshot {
    pub format: Arc<Format>,
    parts: Vec<Part>,
    from: i64,
}

impl Snapshot {
    /// Hands over the packets, starting with the last keyframe at or before the wanted time. Returns the time of that
    /// keyframe and the end, in microseconds.
    pub fn read(&self, mut out: impl FnMut(Packet) -> io::Result<()>) -> io::Result<(i64, i64)> {
        let from = self.from.max(self.parts.iter().map(|p| p.chunk.start).min().unwrap_or(0));
        let begin = self.keyframe_before(from)?;
        let mut started = false;
        // Sound of the first moments can be stored before its picture.
        let mut early: Vec<(u8, i64, i64, Vec<u8>)> = Vec::new();
        for part in &self.parts {
            walk(part, |p| {
                let Some(stream) = self.format.streams.get(p.stream as usize) else { return Ok(()) };
                let t = stream.micros(p.pts);
                if stream.is_video() {
                    if !started && !(p.key && t >= begin) {
                        return Ok(());
                    }
                    if !started {
                        started = true;
                        out(p)?;
                        for (stream, pts, dts, data) in early.drain(..) {
                            out(Packet { pointer: None, stream, key: true, pts, dts, data: &data })?;
                        }
                        return Ok(());
                    }
                    out(p)
                } else if t < begin {
                    Ok(())
                } else if started {
                    out(p)
                } else {
                    early.push((p.stream, p.pts, p.dts, p.data.to_vec()));
                    Ok(())
                }
            })?;
        }
        Ok((begin, self.parts.last().map_or(begin, |p| p.end)))
    }

    fn keyframe_before(&self, from: i64) -> io::Result<i64> {
        let n = self.parts.iter().rposition(|p| p.chunk.start <= from).unwrap_or(0);
        let Some(part) = self.parts.get(n) else { return Ok(from) };
        let mut best = part.chunk.start;
        if let Body::Disk { .. } = part.chunk.body {
            walk(part, |p| {
                let Some(stream) = self.format.streams.get(p.stream as usize) else { return Ok(()) };
                let t = stream.micros(p.pts);
                if p.key && stream.is_video() && t <= from {
                    best = best.max(t);
                }
                Ok(())
            })?;
        }
        Ok(best)
    }

    pub fn is_recovery(&self) -> bool {
        self.parts.first().is_some_and(|p| matches!(&p.chunk.body,Body::Disk{remove,..} if !remove.load(Ordering::Relaxed)))
    }

    /// Only successful publication or an explicit discard may consume
    /// recovered data. Failed exports can be retried on the next launch.
    pub fn remove_after_use(&self) {
        for p in &self.parts {
            if let Body::Disk { remove, .. } = &p.chunk.body {
                remove.store(true, Ordering::Relaxed);
            }
        }
    }

    pub fn seconds(&self) -> f64 {
        let start = self.from.max(self.parts.first().map_or(0, |p| p.chunk.start));
        (self.parts.last().map_or(start, |p| p.end) - start).max(0) as f64 / 1e6
    }

    /// Start and end in microseconds on the clock of the streams.
    pub fn span(&self) -> (i64, i64) {
        let start = self.from.max(self.parts.first().map_or(0, |p| p.chunk.start));
        (start, self.parts.last().map_or(start, |p| p.end))
    }
}

fn walk(part: &Part, mut out: impl FnMut(Packet) -> io::Result<()>) -> io::Result<()> {
    match &part.chunk.body {
        Body::Memory(data) => {
            let mut rest = &data[..];
            while let Some((p, next)) = cut(rest) {
                out(p)?;
                rest = next;
            }
            Ok(())
        }
        Body::Disk { file, head, .. } => {
            let file = file.as_ref().ok_or(io::ErrorKind::NotFound)?;
            walk_file(file, *head, part.length, &mut out)
        }
    }
}

fn cut(data: &[u8]) -> Option<(Packet<'_>, &[u8])> {
    let head = data.get(..HEAD)?;
    let size = u32::from_le_bytes(head[2..6].try_into().unwrap()) as usize;
    let body = data.get(HEAD..HEAD + size)?;
    let number = |at: usize| i64::from_le_bytes(head[at..at + 8].try_into().unwrap());
    let (body, pointer) = if head[1] & 2 != 0 {
        let count = head[1] >> 2;
        let (payload, tag) = body.split_at(size.checked_sub(crate::guide::Trace::packed_size(count))?);
        (payload, Some(crate::guide::Trace::unpack(count, tag)?))
    } else if head[1] & !1 == 0 {
        (body, None)
    } else {
        return None;
    };
    Some((Packet { pointer, stream: head[0], key: head[1] & 1 != 0, pts: number(6), dts: number(14), data: body }, &data[HEAD + size..]))
}

fn walk_file(file: &File, mut at: u64, length: u64, out: &mut impl FnMut(Packet) -> io::Result<()>) -> io::Result<()> {
    let mut buffer = vec![0u8; 1 << 20];
    let mut filled = 0;
    loop {
        while filled < buffer.len() && at < length {
            let room = (buffer.len() - filled).min((length - at) as usize);
            match file.seek_read(&mut buffer[filled..filled + room], at)? {
                0 => break,
                n => {
                    filled += n;
                    at += n as u64;
                }
            }
        }
        let mut rest = &buffer[..filled];
        let before = rest.len();
        while let Some((p, next)) = cut(rest) {
            out(p)?;
            rest = next;
        }
        let used = before - rest.len();
        if at >= length || (used == 0 && filled < buffer.len()) {
            return Ok(());
        }
        buffer.copy_within(used..filled, 0);
        filled -= used;
        if used == 0 {
            // A single packet that is larger than the buffer.
            if buffer.len() > 1 << 30 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            buffer.resize(buffer.len() * 2, 0);
        }
    }
}

/// What a crash left behind in the folder, one snapshot for every session.
pub fn leftovers(folder: &Path) -> Vec<Snapshot> {
    let mut files: Vec<PathBuf> =
        std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == EXTENSION)).collect();
    files.sort();
    let mut found: Vec<Snapshot> = Vec::new();
    for path in files {
        // Files of a running RePlay can't be opened for writing.
        let Ok(part) = reopen(&path) else { continue };
        match found.last_mut() {
            Some(s) if *s.format == *part.chunk.format => s.parts.push(part),
            _ => found.push(Snapshot { format: part.chunk.format.clone(), parts: vec![part], from: i64::MIN }),
        }
    }
    found
}

/// The same as `leftovers`, but the files stay where they are.
pub fn leftovers_seconds(folder: &Path) -> f64 {
    // Iterate one file at a time. Merely looking at a recovery prompt neither
    // consumes the files nor leaks the paths, handles or format descriptions.
    std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|ext| ext == EXTENSION))
        .filter_map(|path| reopen(&path).ok())
        .map(|part| part.micros() as f64 / 1e6)
        .sum()
}

fn reopen(path: &Path) -> io::Result<Part> {
    let mut file = OpenOptions::new().read(true).write(true).share_mode(1).open(path)?;
    let size = file.metadata()?.len();
    let mut head = [0u8; 12];
    file.read_exact(&mut head)?;
    let length = u32::from_le_bytes(head[8..].try_into().unwrap()) as usize;
    if &head[..8] != MAGIC || length > 1 << 20 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut text = vec![0; length];
    file.read_exact(&mut text)?;
    let format: Format = serde_json::from_slice(&text)?;
    let base = 12 + length as u64;
    let mut trailer = [0u8; 20];
    let index = if size > base + 20 && file.seek_read(&mut trailer, size - 20)? == 20 && &trailer[..4] == b"RPT1" {
        let start = i64::from_le_bytes(trailer[4..12].try_into().unwrap());
        let end = i64::from_le_bytes(trailer[12..20].try_into().unwrap());
        (end > start && end.saturating_sub(start) <= 3_600_000_000).then_some((start, end, size - 20))
    } else {
        None
    };
    let (start, end, size) = if let Some(index) = index {
        index
    } else {
        // Legacy files and the final chunk interrupted by an outage.
        let (mut start, mut end) = (None, 0);
        walk_file(&file, base, size, &mut |p| {
            if let Some(s) = format.streams.get(p.stream as usize).filter(|s| s.is_video()) {
                let t = s.micros(p.pts);
                start.get_or_insert(t);
                end = end.max(s.frame_end(p.pts));
            }
            Ok(())
        })?;
        (start.ok_or(io::ErrorKind::InvalidData)?, end, size)
    };
    let body = Body::Disk { file: Some(file), path: path.into(), head: base, remove: AtomicBool::new(false) };
    Ok(Part { chunk: Arc::new(Chunk { format: Arc::new(format), session: 0, start, body }), length: size, end })
}

/// Removes what a crash left behind, when the user does not want it.
pub fn discard_leftovers(folder: &Path) {
    for saved in leftovers(folder) {
        saved.remove_after_use();
    }
    // Only our own incomplete files. A matching extension alone is not proof.
    for e in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = e.path();
        if path.extension().is_some_and(|ext| ext == EXTENSION)
            && e.file_type().is_ok_and(|t| t.is_file())
            && let Ok(mut f) = OpenOptions::new().read(true).write(true).share_mode(1).open(&path)
        {
            let mut magic = [0u8; 8];
            if f.read_exact(&mut magic).is_ok() && magic == *MAGIC {
                drop(f);
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn optional_pointer_round_trips_without_changing_encoded_packets() {
        let mut bytes = Vec::new();
        let plain = Packet { stream: 0, key: true, pts: 18, dts: 18, data: b"frame", pointer: None };
        let guided = Packet { pointer: Some(crate::guide::Point::at(0.8, 0.12, 2).into()), ..plain };
        put(&mut bytes, &plain);
        put(&mut bytes, &guided);
        let (a, rest) = cut(&bytes).unwrap();
        assert_eq!(a, plain);
        assert_eq!(cut(rest).unwrap(), (guided, &[][..]));
        assert!(cut(&rest[..rest.len() - 1]).is_none());
        let mut short = rest.to_vec();
        short[2..6].copy_from_slice(&3u32.to_le_bytes());
        assert!(cut(&short).is_none());
        let mut trace = guided.pointer.unwrap();
        for age in [62, 33, 17, 7] {
            assert!(trace.add(age, crate::guide::Point::at(0.7, 0.13, 0)));
        }
        assert!(!trace.add(3, crate::guide::Point::HIDDEN));
        let sub = Packet { pointer: Some(trace), ..plain };
        let mut bytes = vec![];
        put(&mut bytes, &sub);
        assert_eq!(cut(&bytes).unwrap(), (sub, &[][..]));
        bytes[1] |= 0x80;
        assert!(cut(&bytes).is_none());
        bytes[1] &= !0x80;
        bytes[HEAD + plain.data.len()] = 0;
        assert!(cut(&bytes).is_none());
    }

    use super::*;

    fn format() -> Format {
        let video = Stream { tick: (1, 60), width: 1920, height: 1080, fps: (60, 1), extradata: vec![1, 2, 3], ..Default::default() };
        let sound = Stream { codec: Codec::Aac, tick: (1, 48000), rate: 48000, channels: 2, frame: 1024, ..Default::default() };
        Format { streams: vec![video, sound], began: 1_700_000_000_000, game: "Test".into() }
    }

    /// `seconds` of video at 60 FPS with a keyframe every second, and sound that arrives 100 ms late.
    fn feed(ring: &mut Ring, from: i64, seconds: i64, size: usize) {
        let data = vec![7u8; size];
        for n in from * 60..(from + seconds) * 60 {
            ring.push(&Packet { pointer: None, stream: 0, key: n % 60 == 0, pts: n, dts: n, data: &data }).unwrap();
            let pts = (n - 6) * 800;
            if pts >= 0 {
                ring.push(&Packet { pointer: None, stream: 1, key: true, pts, dts: pts, data: &pts.to_le_bytes() }).unwrap();
            }
        }
    }

    fn folder(name: &str) -> PathBuf {
        let f = std::env::temp_dir().join(format!("replay-ring-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&f);
        f
    }

    fn files(f: &Path) -> usize {
        std::fs::read_dir(f).unwrap().count()
    }

    fn collect(s: &Snapshot) -> (Vec<i64>, Vec<i64>) {
        let (mut v, mut a) = (vec![], vec![]);
        s.read(|p| {
            if p.stream == 0 {
                v.push(p.pts)
            } else {
                a.push(p.pts)
            }
            Ok(())
        })
        .unwrap();
        (v, a)
    }

    #[test]
    fn two_save_commands_use_the_same_rolling_window() {
        for limit in [20 * 60, 30 * 60] {
            let disk = folder(&format!("last-{limit}"));
            for place in [Place::Memory, Place::Disk(disk.clone())] {
                let mut r = Ring::new(Settings { keep_secs: limit, place: place.clone(), max_bytes: 0 }).unwrap();
                r.set_format(format()).unwrap();
                let limit = i64::from(limit);
                let end = limit + 5 * 60;
                feed(&mut r, 0, end, 12);
                let save = |r: &mut Ring, seconds: i64, end: i64| {
                    let files = r.snapshot(Some(seconds as f64)).unwrap();
                    assert_eq!(files.len(), 1);
                    let (video, audio) = collect(&files[0]);
                    assert_eq!((video[0], *video.last().unwrap(), video.len()), ((end - seconds) * 60, end * 60 - 1, seconds as usize * 60));
                    assert_eq!(audio[0], (end - seconds) * 48000);
                    println!("history {} min at {} min: saved {}..{} s, {} frames", limit / 60, end / 60, end - seconds, end, video.len());
                    files
                };
                let before = r.held();
                let first = save(&mut r, limit, end);
                let quick = save(&mut r, 120, end);
                assert_eq!(r.held(), before);
                // Force the complete original window past the left edge
                // while its snapshots are still being read by exporters.
                feed(&mut r, end, end, 12);
                drop(save(&mut r, limit, end * 2));
                let (old, _) = collect(&first[0]);
                assert_eq!(old[0], 300 * 60);
                assert_eq!(collect(&quick[0]).0[0], (end - 120) * 60);
                let (held, _) = r.held();
                assert!((limit as f64..=limit as f64 + 21.).contains(&held));
                drop(first);
                drop(quick);
                if let Place::Disk(folder) = &place {
                    assert!(files(folder) <= limit as usize / 10 + 3);
                }
            }
            assert_eq!(files(&disk), 0);
            std::fs::remove_dir(&disk).unwrap();
        }
    }

    #[test]
    fn keeps_the_last_seconds_in_memory_and_on_a_disk() {
        let disk = folder("keep");
        for place in [Place::Memory, Place::Disk(disk.clone())] {
            let mut r = Ring::new(Settings { keep_secs: 30, place: place.clone(), max_bytes: 0 }).unwrap();
            r.set_format(format()).unwrap();
            feed(&mut r, 0, 100, 3000);
            let (held, _) = r.held();
            assert!((30.0..=51.0).contains(&held), "{place:?} {held}");
            let s = r.snapshot(Some(30.0)).unwrap();
            assert_eq!(s.len(), 1);
            let (v, a) = collect(&s[0]);
            assert_eq!((v[0], *v.last().unwrap(), v.len()), (70 * 60, 100 * 60 - 1, 30 * 60), "{place:?}");
            assert_eq!(a[0], 70 * 48000, "the sound of the first moment is there: {place:?}");
            // A time between keyframes starts at the one before.
            let (v, _) = collect(&r.snapshot(Some(4.5)).unwrap()[0]);
            assert_eq!(v[0], 95 * 60);
            // Everything.
            let (v, _) = collect(&r.snapshot(None).unwrap()[0]);
            assert_eq!(v[0] % 60, 0);
            assert!(v.len() >= 30 * 60);
        }
        assert_eq!(files(&disk), 0, "a clean end leaves no files");
        let _ = std::fs::remove_dir_all(disk);
    }

    #[test]
    fn saving_survives_what_the_ring_forgets() {
        let disk = folder("save");
        let mut r = Ring::new(Settings { keep_secs: 10, place: Place::Disk(disk.clone()), max_bytes: 0 }).unwrap();
        r.set_format(format()).unwrap();
        feed(&mut r, 0, 25, 100);
        let s = r.snapshot(Some(10.0)).unwrap();
        feed(&mut r, 25, 60, 100);
        let (v, _) = collect(&s[0]);
        assert_eq!((v[0], *v.last().unwrap()), (15 * 60, 25 * 60 - 1));
        let before = files(&disk);
        drop(s);
        assert!(files(&disk) < before);
        drop(r);
        let _ = std::fs::remove_dir_all(disk);
    }

    #[test]
    fn a_new_format_becomes_a_file_of_its_own() {
        let mut r = Ring::new(Settings { keep_secs: 60, place: Place::Memory, max_bytes: 0 }).unwrap();
        r.set_format(format()).unwrap();
        feed(&mut r, 0, 20, 10);
        r.set_format(Format { game: "Other".into(), ..format() }).unwrap();
        feed(&mut r, 0, 5, 10);
        let s = r.snapshot(Some(15.0)).unwrap();
        assert_eq!(s.len(), 2);
        assert_eq!((s[0].seconds().round(), s[1].seconds().round()), (10.0, 5.0));
        assert_eq!(r.snapshot(Some(3.0)).unwrap().len(), 1);
    }

    #[test]
    fn a_crash_loses_nothing_that_was_written() {
        let disk = folder("crash");
        let mut r = Ring::new(Settings { keep_secs: 60, place: Place::Disk(disk.clone()), max_bytes: 0 }).unwrap();
        r.set_format(format()).unwrap();
        feed(&mut r, 0, 35, 20_000);
        // What a power cut leaves: the files without the running program, the last one cut off in a packet.
        let copy = folder("crash2");
        std::fs::create_dir_all(&copy).unwrap();
        for e in std::fs::read_dir(&disk).unwrap().flatten() {
            std::fs::copy(e.path(), copy.join(e.file_name())).unwrap();
        }
        let found = leftovers(&copy);
        assert_eq!(found.len(), 1);
        let (v, _) = collect(&found[0]);
        assert_eq!(v[0], 0);
        assert!(v.len() > 33 * 60, "{}", v.len());
        drop(found);
        assert!(files(&copy) > 0, "reading recovery data must leave it intact");
        let count = files(&copy);
        assert!(leftovers_seconds(&copy) >= 33.);
        assert_eq!(files(&copy), count);
        for s in leftovers(&copy) {
            s.remove_after_use();
        }
        assert_eq!(files(&copy), 0);
        assert!(leftovers(&disk).is_empty() || files(&disk) > 0);
        drop(r);
        let _ = std::fs::remove_dir_all(disk);
        let _ = std::fs::remove_dir_all(copy);
    }

    #[test]
    fn a_size_limit_wins_over_the_length() {
        let mut r = Ring::new(Settings { keep_secs: 3600, place: Place::Memory, max_bytes: 3_000_000 }).unwrap();
        r.set_format(format()).unwrap();
        feed(&mut r, 0, 120, 5000);
        assert!(r.held().1 < 3_700_000, "{}", r.held().1);
    }

    #[test]
    fn changing_duration_or_storage_retains_the_current_keyframe_group() {
        let disk = folder("move");
        let mut ring = Ring::new(Settings { keep_secs: 15, place: Place::Memory, max_bytes: 0 }).unwrap();
        ring.set_format(format()).unwrap();
        feed(&mut ring, 0, 12, 32);
        ring.reconfigure(Settings { keep_secs: 40, place: Place::Disk(disk.clone()), max_bytes: 0 }).unwrap();
        feed(&mut ring, 12, 12, 32);
        assert!(ring.held().0 > 23.9);
        assert!(files(&disk) > 0);
        let snapshot = ring.snapshot(Some(24.)).unwrap();
        ring.reconfigure(Settings { keep_secs: 12, place: Place::Memory, max_bytes: 0 }).unwrap();
        feed(&mut ring, 24, 17, 32);
        let (v, _) = collect(&snapshot[0]);
        assert_eq!(v, (0..24 * 60).collect::<Vec<_>>());
        let (tail, _) = collect(&ring.snapshot(Some(12.)).unwrap()[0]);
        assert_eq!(tail, (29 * 60..41 * 60).collect::<Vec<_>>());
        drop(snapshot);
        drop(ring);
        assert_eq!(files(&disk), 0);
        std::fs::remove_dir(disk).unwrap();
    }

    #[test]
    fn frequent_session_changes_do_not_pin_old_chunks() {
        let mut r = Ring::new(Settings { keep_secs: 20, place: Place::Memory, max_bytes: 0 }).unwrap();
        for n in 0..128 {
            r.set_format(Format { began: n, ..format() }).unwrap();
            feed(&mut r, 0, 2, 64);
        }
        assert!((19.9..21.1).contains(&r.held().0), "{:?}", r.held());
        assert!(r.done.len() <= 21);
        let s = r.snapshot(Some(11.)).unwrap();
        assert_eq!(s.len(), 6);
        assert_eq!(s[0].format.began, 122);
        assert_eq!(s[5].format.began, 127);
    }

    #[test]
    fn a_virtual_day_includes_the_last_half_minute_exactly() {
        // A small payload per second exercises every segment and wrap without
        // recording or encoding any real screen data.
        let mut r = Ring::new(Settings { keep_secs: 86400, place: Place::Memory, max_bytes: 0 }).unwrap();
        let mut fmt = format();
        fmt.streams[0].fps = (1, 1);
        fmt.streams[0].tick = (1, 1);
        r.set_format(fmt).unwrap();
        for n in 0..90_000 {
            r.push(&Packet { pointer: None, stream: 0, key: true, pts: n, dts: n, data: &n.to_le_bytes() }).unwrap();
        }
        assert!((86_400.0..=86_401.0).contains(&r.held().0));
        let clip = r.snapshot(Some(30.)).unwrap();
        assert_eq!(clip.len(), 1);
        assert!(clip[0].parts.len() <= 32);
        assert_eq!(collect(&clip[0]).0, (89970..90000).collect::<Vec<_>>());
    }

    #[test]
    fn discard_does_not_remove_unrelated_files() {
        let disk = folder("discards");
        std::fs::create_dir_all(&disk).unwrap();
        let alien = disk.join("notes.rpchunk");
        std::fs::write(&alien, b"not a replay").unwrap();
        discard_leftovers(&disk);
        assert_eq!(std::fs::read(&alien).unwrap(), b"not a replay");
        std::fs::remove_file(alien).unwrap();
        std::fs::remove_dir(disk).unwrap();
    }

    #[test]
    fn a_day_needs_little_memory() {
        // 24 hours in 10 second chunks.
        let per_chunk = size_of::<Part>() + size_of::<Chunk>() + 200;
        assert!(per_chunk * 8640 < 4_000_000);
    }

    #[test]
    fn large_packets_are_read_back() {
        let disk = folder("large");
        let mut r = Ring::new(Settings { keep_secs: 60, place: Place::Disk(disk.clone()), max_bytes: 0 }).unwrap();
        r.set_format(format()).unwrap();
        let big = vec![9u8; 5 << 20];
        for n in 0..4 {
            r.push(&Packet { pointer: None, stream: 0, key: n == 0, pts: n, dts: n, data: &big }).unwrap();
        }
        let mut sizes = vec![];
        r.snapshot(None).unwrap()[0]
            .read(|p| {
                sizes.push(p.data.len());
                Ok(())
            })
            .unwrap();
        assert_eq!(sizes, [big.len(); 4]);
        drop(r);
        let _ = std::fs::remove_dir_all(disk);
    }
}
