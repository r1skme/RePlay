//! Change an audio mix without decoding or re-encoding an unchanged picture.
use super::*;

/// Automatic export never keeps hidden pictures from before a trim. Even
/// an MP4 edit list hides them only from normal playback, not extraction.
pub fn can_copy(parts: &[Part], _container: Container) -> Result<bool> {
    let Some(first) = parts.first() else { return Ok(false) };
    let reference = Reader::open(&first.path)?;
    if reference.video.is_none() {
        return Ok(false);
    }
    for part in parts {
        if part.hold.is_some() || part.speed != 1.0 || part.from < 0.0 || part.from >= part.to {
            return Ok(false);
        }
        let mut input = Reader::open(&part.path)?;
        if part.path != first.path && !same_streams(&reference, &input) {
            return Ok(false);
        }
        let Some(video) = input.video else { return Ok(false) };
        // An arbitrary end can drop a reference needed by a B-frame just before it.
        if unsafe { (*input.stream(video).codecpar).video_delay } > 0 && part.to < input.info().seconds - 0.001 {
            return Ok(false);
        }
        // Legacy edit lists may contain hidden images even at time zero.
        input.select(&[video]);
        input.seek(part.from)?;
        let Some(packet) = input.read()? else { return Ok(false) };
        let flags = unsafe { (*packet.packet.0).flags };
        if !packet.key || (packet.time - part.from).abs() > 0.0005 || flags & (AV_PKT_FLAG_DISCARD | AV_PKT_FLAG_CORRUPT) as i32 != 0 {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) fn audio_only(r: &Render) -> Result<bool> {
    if !r.effects.is_empty()
        || r.quality != Quality::High
        || r.most_bytes != 0
        || r.shape != Shape::Bars
        || (r.codec != CodecWish::Auto
            && r.gains.is_empty()
            && r.effects.mixes.is_empty()
            && r.effects.cues.is_empty()
            && r.fade == 0.0
            && r.effects.audio == effects::AudioMode::Mix)
        || r.fps.1 == 0
    {
        return Ok(false);
    }
    let Some(part) = r.parts.first() else { return Ok(false) };
    let reader = Reader::open(&part.path)?;
    let i = reader.info();
    let fps = r.fps.0 as f64 / r.fps.1 as f64;
    let codec = match r.codec {
        CodecWish::H264 => "H.264",
        CodecWish::Hevc => "HEVC",
        CodecWish::Av1 => "AV1",
        CodecWish::Auto => &i.codec,
    };
    if (i.width, i.height) != r.size || (fps - i.rate()).abs() > 0.01 || codec != i.codec {
        return Ok(false);
    }
    can_copy(&r.parts, r.container)
}

pub(super) fn remix(r: &Render, plan: &AudioPlan, progress: Progress) -> Result<u64> {
    with_prefix(r, plan, progress, None)
}

pub(super) fn with_prefix(r: &Render, plan: &AudioPlan, progress: Progress, prefixes: Option<&[splice::Prefix]>) -> Result<u64> {
    let mut sound = AudioBus::open(plan, r.kbps)?;
    let first = Reader::open(&r.parts[0].path)?;
    let mut mux = Muxer::begin(&r.to, extension(r.container).replace("mkv", "matroska").as_str(), 0)?;
    mux.copy_stream(&first, first.video.ok_or_else(|| Error::new("no video"))?)?;
    for stream in &sound.streams {
        mux.add_mix(stream)?;
    }
    mux.about("title", &first.info().title);
    mux.about("comment", "RePlay");
    mux.start(if r.container == Container::Mkv { &[] } else { &[("movflags", "+faststart+use_metadata_tags")] })?;
    let total = r.seconds();
    let mut offset = 0.0;
    let mut tick = 0;
    for (index, part) in r.parts.iter().enumerate() {
        let prefix = prefixes.map(|list| &list[index]);
        let mut input = Reader::open(&part.path)?;
        let video = input.video.ok_or_else(|| Error::new("no video"))?;
        let frame = 1.0 / input.info().rate().max(1.0);
        input.select(&[video]);
        input.seek(part.from)?;
        let mut audio = Segment::open(plan, part, offset, r.fade, total, &r.effects.joins)?;
        if let Some(head) = prefix {
            for (i, sample) in head.samples.iter().enumerate() {
                let at = offset + i as f64 * head.step;
                mux.prefix(at, head.step, i == 0, sample)?;
                audio.advance(((at + head.step) * RATE as f64).round() as i64, &mut sound, |track, p| audio_packet(&mut mux, track, p))?;
            }
        }
        let mut found = false;
        while let Some(p) = input.read()? {
            if p.stream != video {
                continue;
            }
            if p.time >= part.to - 0.0005 {
                if p.time >= part.to + 0.5 {
                    break;
                }
                continue;
            }
            if !found && let Some(head) = prefix {
                if p.time < head.join - 0.0001 {
                    continue;
                }
                if !head.accepts(&p) {
                    return Err(Error::new("source changed during export"));
                }
            }
            if !found && !p.key {
                return Err(Error::new("missing video keyframe"));
            }
            found = true;
            mux.copy(&p, 0, offset - part.from)?;
            let elapsed = offset + p.time - part.from;
            audio.advance(((elapsed + frame) * RATE as f64).round() as i64, &mut sound, |track, packet| audio_packet(&mut mux, track, packet))?;
            tick += 1;
            if tick % 8 == 1 && !progress((elapsed / total).clamp(0.0, 1.0)) {
                return Err(stopped());
            }
        }
        if !found {
            return Err(Error::new("empty video section"));
        }
        audio.advance(i64::MAX, &mut sound, |track, packet| audio_packet(&mut mux, track, packet))?;
        for (t, label) in &input.info().chapters {
            if *t >= part.from && *t < part.to {
                mux.chapter(((offset + t - part.from) * 1e6) as i64, label);
            }
        }
        offset += part.seconds();
    }
    sound.finish(|track, packet| audio_packet(&mut mux, track, packet))?;
    if !progress(1.0) {
        return Err(stopped());
    }
    mux.finish()?;
    Ok(std::fs::metadata(&r.to)?.len())
}

fn audio_packet(mux: &mut Muxer, stream: u8, p: Out<'_>) -> Result<()> {
    mux.write(&Packet { pointer: None, stream, key: true, pts: p.pts, dts: p.dts, data: p.data })
}
