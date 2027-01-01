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
        if part.speed != 1.0 || part.from < 0.0 || part.from >= part.to {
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
        if part.from > 0.0005 {
            input.select(&[video]);
            input.seek(part.from)?;
            let Some(packet) = input.read()? else { return Ok(false) };
            if !packet.key || (packet.time - part.from).abs() > 0.001 {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

pub(super) fn audio_only(r: &Render) -> Result<bool> {
    if !r.effects.is_empty()
        || r.most_bytes != 0
        || r.shape != Shape::Bars
        || (r.gains.is_empty() && r.effects.mixes.is_empty() && r.fade == 0.0)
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
    if (i.width, i.height) != r.size || (fps - i.rate()).abs() > 0.01 || codec != i.codec || i.sound.is_empty() {
        return Ok(false);
    }
    can_copy(&r.parts, r.container)
}

pub(super) fn remix(r: &Render, progress: Progress) -> Result<u64> {
    let mut sound = SoundEncoder::open(SoundCodec::Aac, r.kbps, 0)?;
    let first = Reader::open(&r.parts[0].path)?;
    let mut mux = Muxer::begin(&r.to, extension(r.container).replace("mkv", "matroska").as_str(), 0)?;
    mux.copy_stream(&first, first.video.ok_or_else(|| Error::new("no video"))?)?;
    mux.add_mix(&sound.stream("Mix"))?;
    mux.about("title", &first.info().title);
    mux.about("comment", "RePlay");
    mux.start(if r.container == Container::Mkv { &[] } else { &[("movflags", "+faststart+use_metadata_tags")] })?;
    let total = r.seconds();
    let mut offset = 0.0;
    let mut samples = 0i64;
    let mut block = Vec::with_capacity(8192);
    let mut tick = 0;
    for part in &r.parts {
        let mut input = Reader::open(&part.path)?;
        let video = input.video.ok_or_else(|| Error::new("no video"))?;
        let frame = 1.0 / input.info().rate().max(1.0);
        input.select(&[video]);
        input.seek(part.from)?;
        let mut music = SoundSource::open(&part.path, r.volumes(&part.path))?;
        music.seek(part.from)?;
        let first_sample = samples;
        let end = ((offset + part.seconds()) * RATE as f64).round() as i64;
        let mut advance = |goal: i64, mux: &mut Muxer| -> Result<()> {
            while samples < goal.min(end) {
                let count = (goal.min(end) - samples).min(4096) as usize;
                block.clear();
                music.next(count, &mut block)?;
                for (n, pair) in block.chunks_exact_mut(2).enumerate() {
                    let at = samples + n as i64;
                    let edge = ((at - first_sample).min(end - at - 1) as f32 / 240.0).clamp(0.0, 1.0);
                    let t = at as f64 / RATE as f64;
                    let fade = if r.fade > 0.0 { (t.min(total - t) / r.fade).clamp(0.0, 1.0) as f32 } else { 1.0 };
                    for s in pair {
                        *s *= edge * fade;
                    }
                }
                let mut written = Ok(());
                sound.push(&block, |p| {
                    if written.is_ok() {
                        written = audio_packet(mux, p);
                    }
                })?;
                written?;
                samples += count as i64;
            }
            Ok(())
        };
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
            if !found && !p.key {
                return Err(Error::new("missing video keyframe"));
            }
            found = true;
            mux.copy(&p, 0, offset - part.from)?;
            let elapsed = offset + p.time - part.from;
            advance(((elapsed + frame) * RATE as f64).round() as i64, &mut mux)?;
            tick += 1;
            if tick % 8 == 1 && !progress((elapsed / total).clamp(0.0, 1.0)) {
                return Err(stopped());
            }
        }
        if !found {
            return Err(Error::new("empty video section"));
        }
        advance(end, &mut mux)?;
        for (t, label) in &input.info().chapters {
            if *t >= part.from && *t < part.to {
                mux.chapter(((offset + t - part.from) * 1e6) as i64, label);
            }
        }
        offset += part.seconds();
    }
    let mut written = Ok(());
    sound.finish(|p| {
        if written.is_ok() {
            written = audio_packet(&mut mux, p);
        }
    })?;
    written?;
    if !progress(1.0) {
        return Err(stopped());
    }
    mux.finish()?;
    Ok(std::fs::metadata(&r.to)?.len())
}

fn audio_packet(mux: &mut Muxer, p: Out<'_>) -> Result<()> {
    mux.write(&Packet { pointer: None, stream: 1, key: true, pts: p.pts, dts: p.dts, data: p.data })
}
