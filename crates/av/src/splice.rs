//! Shorten a recording without re-encoding every frame. The decoder still
//! starts at the keyframe before the user's in-point. Only the displayed
//! frames up to the next independent IDR are passed to the live encoder.
//! Anything that cannot be proven compatible takes the normal render path.
use super::*;
use replay_core::ring::Codec;

const MAX_PREFIX: usize = 128 * 1024 * 1024;
const EPS: f64 = 0.000_51;

pub(super) struct Prefix {
    codec: Codec,
    pub join: f64,
    pub samples: Vec<Vec<u8>>,
    frames: usize,
    pub step: f64,
    sets: Vec<u8>,
}

impl Prefix {
    pub fn accepts(&self, packet: &Piece<'_>) -> bool {
        packet.key && (packet.time - self.join).abs() < EPS && idr(packet.bytes(), self.codec, &self.sets)
    }
}

fn take<'a>(data: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (a, b) = data.split_at_checked(n)?;
    *data = b;
    Some(a)
}

fn short(data: &mut &[u8]) -> Option<usize> {
    Some(usize::from(u16::from_be_bytes(take(data, 2)?.try_into().ok()?)))
}

fn kind(nal: &[u8], codec: Codec) -> Option<u8> {
    let start = *nal.first()?;
    if start & 128 != 0 {
        return None;
    }
    match codec {
        Codec::H264 if nal.len() >= 2 => Some(start & 31),
        Codec::Hevc if nal.len() >= 3 && nal[1] & 7 != 0 => Some((start >> 1) & 63),
        _ => None,
    }
}

fn sets(codec: Codec) -> &'static [u8] {
    match codec {
        Codec::H264 => &[7, 8],
        Codec::Hevc => &[32, 33, 34],
        _ => &[],
    }
}

fn add(out: &mut Vec<u8>, nal: &[u8]) {
    out.extend_from_slice(&[0, 0, 0, 1]);
    out.extend_from_slice(nal);
}

/// Convert only the supported subset of avcC/hvcC to canonical Annex B.
/// Require 4-byte NAL lengths and one complete set of parameter units.
fn config(mut data: &[u8], codec: Codec) -> Option<Vec<u8>> {
    if data.first() != Some(&1) || data.len() > 64 * 1024 {
        return None;
    }
    let mut out = Vec::new();
    match codec {
        Codec::H264 => {
            let header = take(&mut data, 6)?;
            if header[4] & 3 != 3 || header[5] & 31 != 1 {
                return None;
            }
            for id in [7, 8] {
                if id == 8 && take(&mut data, 1)?[0] != 1 {
                    return None;
                }
                let len = short(&mut data)?;
                let nal = take(&mut data, len)?;
                if kind(nal, codec)? != id {
                    return None;
                }
                add(&mut out, nal);
            }
            if !(data.is_empty() || (data.len() == 4 && data[3] == 0)) {
                return None;
            }
        }
        Codec::Hevc => {
            let header = take(&mut data, 23)?;
            if header[21] & 3 != 3 || header[22] != 3 {
                return None;
            }
            for id in [32, 33, 34] {
                if take(&mut data, 1)?[0] & 63 != id || short(&mut data)? != 1 {
                    return None;
                }
                let len = short(&mut data)?;
                let nal = take(&mut data, len)?;
                if kind(nal, codec)? != id {
                    return None;
                }
                add(&mut out, nal);
            }
            if !data.is_empty() {
                return None;
            }
        }
        _ => return None,
    }
    Some(out)
}

fn is_idr(ty: u8, codec: Codec) -> bool {
    matches!((codec, ty), (Codec::H264, 5) | (Codec::Hevc, 19 | 20))
}

/// The keyframe flag alone can also describe open GOPs. Inspect the
/// length-prefixed access unit and reject changed in-band parameter sets.
fn idr(mut bytes: &[u8], codec: Codec, expected: &[u8]) -> bool {
    let mut picture = false;
    let mut headers = Vec::new();
    while !bytes.is_empty() {
        let Some(size) = take(&mut bytes, 4) else {
            return false;
        };
        let len = u32::from_be_bytes(size.try_into().unwrap()) as usize;
        let Some(nal) = take(&mut bytes, len) else {
            return false;
        };
        let Some(ty) = kind(nal, codec) else {
            return false;
        };
        if sets(codec).contains(&ty) {
            if headers.len() + nal.len() + 4 > expected.len() {
                return false;
            }
            add(&mut headers, nal);
        } else if is_idr(ty, codec) {
            picture = true;
        } else if matches!((codec, ty), (Codec::H264, 1..=4) | (Codec::Hevc, 0..=31)) {
            return false;
        }
    }
    picture && (headers.is_empty() || headers == expected)
}

/// Encoder packets use Annex B start codes. The existing avc1/hvc1
/// description requires length prefixes and out-of-band parameter sets.
fn sample(bytes: &[u8], codec: Codec, expected: &[u8], first: bool) -> Option<Vec<u8>> {
    let mut markers = bytes.windows(3).enumerate().filter_map(|(i, v)| (v == [0, 0, 1]).then_some(i));
    let mut start = markers.next()?;
    if start > 1 || bytes[..start].iter().any(|v| *v != 0) {
        return None;
    }
    let mut sample = Vec::with_capacity(bytes.len());
    let mut headers = Vec::new();
    let mut picture = false;
    for end in markers.chain([bytes.len()]) {
        let mut nal = bytes.get(start + 3..end)?;
        while nal.last() == Some(&0) {
            nal = &nal[..nal.len() - 1];
        }
        let ty = kind(nal, codec)?;
        if sets(codec).contains(&ty) {
            add(&mut headers, nal);
        } else {
            if matches!((codec, ty), (Codec::H264, 1..=5) | (Codec::Hevc, 0..=31)) {
                if first != is_idr(ty, codec) {
                    return None;
                }
                picture = true;
            }
            sample.extend_from_slice(&u32::try_from(nal.len()).ok()?.to_be_bytes());
            sample.extend_from_slice(nal);
        }
        start = end;
    }
    (picture && (headers.is_empty() || headers == expected)).then_some(sample)
}

fn source(r: &Render, part: &Part, reference: &Reader) -> Result<Option<Prefix>> {
    if part.hold.is_some() || part.speed != 1. {
        return Ok(None);
    }
    let mut reader = Reader::open(&part.path)?;
    if part.path != r.parts[0].path && !same_streams(reference, &reader) {
        return Ok(None);
    }
    let Some(video) = reader.video else {
        return Ok(None);
    };
    let i = reader.info();
    let fps = r.fps.0 as f64 / r.fps.1 as f64;
    let step = 1. / fps;
    let p = unsafe { &*reader.stream(video).codecpar };
    if (i.width, i.height) != r.size
        || (i.rate() - fps).abs() > 0.001
        || !(1.0..=500.0).contains(&fps)
        || i.hdr
        || i.ten_bit
        || p.format != AV_PIX_FMT_YUV420P
        || p.video_delay != 0
        || p.extradata.is_null()
        || !(1..=65536).contains(&p.extradata_size)
    {
        return Ok(None);
    }
    let codec = match p.codec_id {
        AV_CODEC_ID_H264 => Codec::H264,
        AV_CODEC_ID_HEVC => Codec::Hevc,
        _ => return Ok(None),
    };
    let extra = unsafe { std::slice::from_raw_parts(p.extradata, p.extradata_size as usize) };
    let Some(sets) = config(extra, codec) else {
        return Ok(None);
    };
    reader.select(&[video]);
    reader.seek(part.from)?;
    let mut n = 0;
    let mut scanned = 0;
    while let Some(packet) = reader.read()? {
        scanned += 1;
        if scanned > 2000 || packet.time >= part.to - EPS || packet.time > part.from + 2.0 {
            break;
        }
        if packet.time < part.from - EPS {
            continue;
        }
        let raw = unsafe { &*packet.packet.0 };
        if (packet.time - (part.from + n as f64 * step)).abs() > EPS
            || raw.pts == i64::MIN
            || raw.pts != raw.dts
            || raw.flags & (AV_PKT_FLAG_DISCARD | AV_PKT_FLAG_CORRUPT) as i32 != 0
        {
            break;
        }
        if packet.key {
            if !idr(packet.bytes(), codec, &sets) {
                break;
            }
            return Ok(Some(Prefix { codec, sets, step, join: packet.time, samples: Vec::with_capacity(n), frames: n }));
        }
        n += 1;
    }
    Ok(None)
}

/// Plan all splices before publishing anything. Cap both scratch space
/// and speculative work for edits with many short cuts.
pub(super) fn prepare(r: &Render, processor: &mut dyn VideoProcessor, progress: Progress) -> Result<Option<Vec<Prefix>>> {
    if r.parts.len() > 64
        || r.codec != CodecWish::Auto
        || r.quality != Quality::High
        || r.most_bytes != 0
        || r.shape != Shape::Bars
        || !r.effects.is_empty()
        || r.seconds() < 1.5
        || r.parts.iter().any(|p| p.hold.is_some() || p.speed != 1.)
    {
        return Ok(None);
    }
    let Some(first) = r.parts.first() else {
        return Ok(None);
    };
    let reference = Reader::open(&first.path)?;
    let mut heads = Vec::with_capacity(r.parts.len());
    let mut starts = Vec::new();
    let mut saved = 0.;
    for part in &r.parts {
        if !progress(0.) {
            return Err(stopped());
        }
        let Some(head) = source(r, part, &reference)? else {
            return Ok(None);
        };
        saved += part.to - head.join;
        starts.extend((0..head.frames).map(|i| i == 0));
        heads.push(head);
    }
    let prefix = &heads[0];
    let frames = starts.len();
    if frames == 0 || frames > 4096 || saved < 0.75 || saved < r.seconds() * 0.4 {
        return Ok(None);
    }
    let vendor = processor.vendor();
    let backend = match vendor {
        NVIDIA => "nvenc",
        AMD => "amf",
        INTEL => "qsv",
        _ => return Ok(None),
    };
    let (stem, codec) = match prefix.codec {
        Codec::H264 => ("h264", CodecWish::H264),
        Codec::Hevc => ("hevc", CodecWish::Hevc),
        _ => return Ok(None),
    };
    let name = format!("{stem}_{backend}");
    let wish = Wish { width: r.size.0, height: r.size.1, fps: r.fps, codec, vendor, ..Default::default() };
    let device = Some(processor.device());
    let mut encoder = VideoEncoder::open_named(&name, prefix.codec, &wish, device)?;
    let extra = encoder.stream(None).extradata;
    if extra.len() > 65536 || parameter_sets(&extra, prefix.codec) != prefix.sets {
        return Ok(None);
    }

    let mut pool = encoder.pictures();
    let mut size = 0usize;
    let mut encoded = Vec::with_capacity(frames);
    let mut receive = |encoder: &mut VideoEncoder| -> Result<bool> {
        let mut valid = true;
        encoder.receive(|p| {
            let i = encoded.len();
            if !valid || i >= frames || p.pts != i as i64 || p.pts != p.dts || p.key != starts[i] || p.data.len() > MAX_PREFIX - size {
                valid = false;
                return;
            }
            let Some(sample) = sample(p.data, prefix.codec, &prefix.sets, starts[i]) else {
                valid = false;
                return;
            };
            if sample.len() > MAX_PREFIX - size {
                valid = false;
                return;
            }
            size += sample.len();
            encoded.push(sample);
        })?;
        Ok(valid)
    };
    let mut sent = 0;
    for (part, head) in r.parts.iter().zip(&heads) {
        if head.frames == 0 {
            continue;
        }
        let mut source = PictureSource::open_device(&part.path, part.from, device)?;
        for i in 0..head.frames {
            if sent % 4 == 0 && !progress(0.15 * sent as f64 / frames as f64) {
                return Err(stopped());
            }
            let time = part.from + i as f64 * head.step;
            let Some(decoded) = source.at(time + EPS)? else {
                return Ok(None);
            };
            let mut frame = pool.next()?;
            processor.draw(decoded, &mut frame, Shape::Bars, &effects::Scene::default())?;
            encoder.send(&frame, sent as i64, i == 0)?;
            if !receive(&mut encoder)? {
                return Ok(None);
            }
            sent += 1;
        }
    }
    encoder.finish()?;
    if !receive(&mut encoder)? || encoded.len() != frames {
        return Ok(None);
    }
    let mut samples = encoded.into_iter();
    for head in &mut heads {
        head.samples.extend(samples.by_ref().take(head.frames));
    }
    Ok(Some(heads))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_single_descriptions_and_requires_exact_in_band_parameters() {
        let avcc = [1, 100, 0, 42, 255, 225, 0, 2, 103, 1, 1, 0, 2, 104, 2];
        let sets = config(&avcc, Codec::H264).unwrap();
        assert_eq!(sets, [0, 0, 0, 1, 103, 1, 0, 0, 0, 1, 104, 2]);
        let mut bytes = sets.clone();
        bytes.extend_from_slice(&[0, 0, 1, 101, 128]);
        let data = sample(&bytes, Codec::H264, &sets, true).unwrap();
        assert_eq!(data, [0, 0, 0, 2, 101, 128]);
        assert!(idr(&data, Codec::H264, &sets));
        bytes[5] = 8;
        assert!(sample(&bytes, Codec::H264, &sets, true).is_none());
        let mut changed = avcc;
        changed[4] = 254;
        assert!(config(&changed, Codec::H264).is_none());
        for n in 0..avcc.len() {
            assert!(config(&avcc[..n], Codec::H264).is_none());
        }
    }

    #[test]
    fn hevc_cra_does_not_start_a_splice() {
        let mut hvcc = vec![0; 23];
        hvcc[0] = 1;
        hvcc[21] = 15;
        hvcc[22] = 3;
        for n in [32, 33, 34] {
            hvcc.extend_from_slice(&[n | 128, 0, 1, 0, 3, n * 2, 1, 4]);
        }
        for n in 0..hvcc.len() {
            assert!(config(&hvcc[..n], Codec::Hevc).is_none());
        }
        let sets = config(&hvcc, Codec::Hevc).unwrap();
        for ty in 0..=31 {
            let packet = [0, 0, 0, 3, ty * 2, 1, 32];
            assert_eq!(idr(&packet, Codec::Hevc, &sets), matches!(ty, 19 | 20));
        }
        let mut body = vec![0, 0, 0, 3, 38, 1, 32];
        body.extend_from_slice(&[0, 0, 0, 3, 2, 1, 32]);
        assert!(!idr(&body, Codec::Hevc, &sets));
        assert!(!idr(&[255, 255, 255, 255], Codec::Hevc, &sets));
    }

    #[test]
    fn truncated_and_empty_units_never_panic() {
        for codec in [Codec::H264, Codec::Hevc] {
            let data = [0, 0, 0, 1, 0, 0, 1, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 1, 255, 255, 255, 255, 0];
            for i in 0..data.len() {
                for j in i..=data.len() {
                    let _ = config(&data[i..j], codec);
                    let _ = sample(&data[i..j], codec, &[], true);
                    assert!(!idr(&data[i..j], codec, &[]));
                }
            }
        }
    }
}
