//! Audio routing for both frame copy and rendered video. The first output
//! is the stereo mix. Additional channels follow source names, so the mic
//! stays on its own track when adjacent clips put it in different positions.
use super::*;
use crate::dub::{Cue, Mixer, Role};
use crate::effects::AudioMode;
use replay_core::ring::Stream;
use std::collections::HashMap;

#[path = "lanes.rs"]
mod lanes;
pub(super) use lanes::gently;

const MAX_STEMS: usize = 16;

struct Route {
    mix: Vec<f32>,
    decode: Vec<f32>,
    extra: Vec<Option<(usize, f32)>>,
}

#[derive(Default)]
pub(super) struct AudioPlan {
    input: HashMap<PathBuf, Route>,
    labels: Vec<String>,
    audible: bool,
    cues: Vec<Cue>,
    extra: Vec<Role>,
}

impl AudioPlan {
    pub fn new(r: &Render) -> Result<Self> {
        let mut plan = Self::default();
        if r.effects.audio == AudioMode::Silent {
            return Ok(plan);
        }
        for part in &r.parts {
            if plan.input.contains_key(&part.path) {
                continue;
            }
            let reader = Reader::open(&part.path)?;
            let tracks = &reader.info().sound;
            let adjust = r.volumes(&part.path);
            let stem_levels = r.effects.stems.get(&part.path);
            let mix: Vec<_> = (0..tracks.len()).map(|n| adjust.get(n).copied().unwrap_or(if adjust.is_empty() && n == 0 { 1. } else { 0. })).collect();
            if mix.iter().filter(|g| **g > 0.).count() > MAX_STEMS + 1 || mix.iter().any(|v| !v.is_finite() || *v < 0. || *v > 8.) {
                return Err(Error::new("invalid mix"));
            }
            let mut decode = mix.clone();
            let mut extra = vec![None; tracks.len()];
            let has_mix = tracks.len() > 1 && matches!(tracks[0].title.as_str(), "Mix" | "Всё вместе" | "Микс");
            if r.effects.audio == AudioMode::Separate {
                let mut seen = HashMap::new();
                for (i, track) in tracks.iter().enumerate() {
                    if i == 0 && has_mix {
                        continue;
                    }
                    let initial = if has_mix && adjust.is_empty() { 1. } else { mix[i] };
                    let gain = stem_levels.map_or(initial, |v| v.get(i).copied().unwrap_or(0.));
                    let title = match track.title.as_str() {
                        "" => format!("Track {}", i + 1),
                        "Микрофон" => "Microphone".into(),
                        "Система" => "System".into(),
                        "Игра" => "Game".into(),
                        "Чат" | "Голосовой чат" => "Voice chat".into(),
                        "Приложение окна" => "Window app".into(),
                        name => name.chars().take(128).collect(),
                    };
                    let n = seen.entry(title.clone()).or_insert(0);
                    *n += 1;
                    let title = if *n > 1 { format!("{title} ({n})") } else { title };
                    if gain <= 0. {
                        continue;
                    }
                    if !gain.is_finite() || gain > 8. {
                        return Err(Error::new("invalid track volume"));
                    }
                    let index = if let Some(k) = plan.labels.iter().position(|s| s == &title) {
                        k
                    } else {
                        if plan.labels.len() >= MAX_STEMS {
                            return Err(Error::new(replay_core::tr(
                                "В монтаже больше 16 отдельных дорожек. Выберите общий звук.",
                                "More than 16 tracks in this edit. Choose a stereo mix.",
                            )));
                        }
                        plan.labels.push(title);
                        plan.labels.len() - 1
                    };
                    extra[i] = Some((index, gain));
                    decode[i] = gain.max(mix[i]);
                }
            }
            plan.audible |= decode.iter().any(|g| *g > 0.);
            plan.input.insert(part.path.clone(), Route { mix, decode, extra });
        }
        if !crate::dub::valid(&r.effects.cues) {
            return Err(Error::new(replay_core::tr("Проверьте положение аудиофайлов", "Check audio clip placement")));
        }
        let total = r.parts.iter().map(Part::seconds).sum::<f64>();
        plan.cues = r.effects.cues.iter().filter(|c| c.volume > 0. && c.at < total).cloned().collect();
        if !plan.cues.is_empty() {
            plan.audible = true;
            if r.effects.audio == AudioMode::Separate {
                for role in crate::dub::lanes(&plan.cues, total) {
                    if plan.labels.len() >= MAX_STEMS {
                        return Err(Error::new(replay_core::tr("Больше 16 дорожек. Выберите общий звук.", "Over 16 audio tracks. Choose stereo mix.")));
                    }
                    let mut title = role.stem().to_owned();
                    let mut n = 1;
                    while plan.labels.contains(&title) {
                        n += 1;
                        title = format!("{} ({n})", role.stem());
                    }
                    plan.labels.push(title);
                    plan.extra.push(role);
                }
            }
        }
        Ok(plan)
    }

    pub fn count(&self) -> usize {
        usize::from(self.audible) + self.labels.len()
    }
}

pub(super) struct AudioBus {
    encoders: Vec<lanes::Encoder>,
    pub streams: Vec<Stream>,
    mixer: Mixer,
    cues: Vec<Cue>,
    extra: Vec<Role>,
}

impl AudioBus {
    pub fn open(plan: &AudioPlan, kbps: u32) -> Result<Self> {
        let mut encoders = Vec::with_capacity(plan.count());
        let mut streams = Vec::with_capacity(plan.count());
        let workers = lanes::budget();
        for n in 0..plan.count() {
            let encoder = SoundEncoder::open(SoundCodec::Aac, kbps, 0)?;
            let title = if n == 0 { "Mix" } else { plan.labels[n - 1].as_str() };
            streams.push(encoder.stream(title));
            encoders.push(lanes::Encoder::new(encoder, n < workers, kbps)?);
        }
        Ok(Self { encoders, streams, mixer: Default::default(), cues: plan.cues.clone(), extra: plan.extra.clone() })
    }

    pub fn finish(&mut self, mut write: impl FnMut(u8, Out<'_>) -> Result<()>) -> Result<()> {
        for (i, encoder) in self.encoders.iter_mut().enumerate() {
            encoder.finish(|packet| write((i + 1) as u8, packet))?;
        }
        Ok(())
    }
}

/// A single edit segment in output time. Give atempo only the selected
/// samples and flush it at the trim point. Supplying samples from the next
/// scene to fill the filter's latency could leak audio beyond the cut.
pub(super) struct Segment<'a> {
    reader: Option<SoundSource>,
    routes: &'a [Option<(usize, f32)>],
    raw: Vec<Vec<f32>>,
    lanes: Vec<Lane>,
    start: i64,
    end: i64,
    remaining: usize,
    speed: f64,
    fade: f64,
    joins: &'a effects::Joins,
    total: f64,
}

struct Lane {
    tempo: Option<Tempo>,
    scaled: Vec<f32>,
    cursor: i64,
}

impl<'a> Segment<'a> {
    pub fn open(plan: &'a AudioPlan, part: &Part, offset: f64, fade: f64, total: f64, joins: &'a effects::Joins) -> Result<Self> {
        let start = (offset * RATE as f64).round() as i64;
        let end = ((offset + part.seconds()) * RATE as f64).round() as i64;
        let mut lanes = Vec::new();
        let mut raw = Vec::new();
        for _ in 0..(plan.count() - plan.extra.len()) {
            let tempo = if part.speed == 1. { None } else { Some(Tempo::new(filters()?, part.speed)?) };
            lanes.push(Lane { tempo, scaled: Vec::new(), cursor: start });
            raw.push(Vec::with_capacity(8192));
        }
        let mut reader = None;
        let mut routes = &[][..];
        if plan.audible && part.hold.is_none() {
            let route = &plan.input[&part.path];
            if route.decode.iter().any(|gain| *gain > 0.) {
                let mut input = SoundSource::open(&part.path, &route.decode)?;
                input.set_gains(&route.mix);
                input.seek(part.from)?;
                reader = Some(input);
                routes = route.extra.as_slice();
            }
        }
        let remaining = ((part.to - part.from) * RATE as f64).round() as usize;
        Ok(Self { reader, routes, raw, lanes, start, end, remaining, speed: part.speed, fade, joins, total })
    }

    pub fn advance(&mut self, goal: i64, bus: &mut AudioBus, mut write: impl FnMut(u8, Out<'_>) -> Result<()>) -> Result<()> {
        let goal = goal.min(self.end);
        while let Some(at) = self.lanes.iter().map(|lane| lane.cursor).min().filter(|v| *v < goal) {
            let needed = (goal - at).clamp(1024, 4096);
            let count = if self.speed == 1. { needed as usize } else { ((needed as f64 * self.speed).ceil() as usize).clamp(1024, 8192) };
            let count = count.min(self.remaining);
            self.remaining -= count;
            let Some((mix, stems)) = self.raw.split_first_mut() else { break };
            if let Some(input) = &mut self.reader {
                mix.clear();
                input.split(count, mix, stems, self.routes)?;
            } else {
                for v in &mut self.raw {
                    v.clear();
                    v.resize(count * 2, 0.);
                }
            }
            let audible_lanes = self.lanes.len();
            let (dry, extra) = bus.encoders.split_at_mut(audible_lanes);
            for (i, ((lane, source), encoder)) in self.lanes.iter_mut().zip(&mut self.raw).zip(dry).enumerate() {
                if lane.cursor >= self.end {
                    continue;
                }
                let values = if let Some(tempo) = &mut lane.tempo {
                    lane.scaled.clear();
                    if count > 0 {
                        tempo.run(source, &mut lane.scaled)?;
                    }
                    if self.remaining == 0 {
                        tempo.finish(&mut lane.scaled)?;
                        lane.tempo = None;
                    }
                    &mut lane.scaled
                } else {
                    source
                };
                let available = (self.end - lane.cursor) as usize * 2;
                values.truncate(available);
                if self.remaining == 0 && values.len() < available {
                    // A final rounding difference or tempo-filter tail is silence.
                    // Keep allocations bounded if a decoder returns too few samples.
                    values.resize(available.min(values.len() + 8192), 0.);
                }
                if values.is_empty() {
                    continue;
                }
                let overlay = i == 0 && !bus.cues.is_empty();
                for (n, frame) in values.chunks_exact_mut(2).enumerate() {
                    let sample = lane.cursor + n as i64;
                    let edge = ((sample - self.start).min(self.end - 1 - sample) as f32 / 240.).clamp(0., 1.);
                    let t = sample as f64 / RATE as f64;
                    let fade = if self.fade > 0. { (t.min(self.total - t) / self.fade).clamp(0., 1.) as f32 } else { 1. };
                    let transition = if self.joins.empty() { 1. } else { self.joins.level(t) };
                    for s in frame {
                        *s *= if overlay { edge * transition } else { edge * fade * transition };
                    }
                }
                if overlay {
                    let total = (self.total * RATE as f64).round() as i64;
                    bus.mixer.mix(&bus.cues, lane.cursor, total, values)?;
                    let envelope = |audio: &mut [f32]| {
                        if self.fade <= 0. {
                            return;
                        }
                        let duration = self.fade * RATE as f64;
                        for (k, pair) in audio.chunks_exact_mut(2).enumerate() {
                            let sample = lane.cursor + k as i64;
                            let gain = (sample.min(total - 1 - sample) as f64 / duration).clamp(0., 1.) as f32;
                            pair[0] *= gain;
                            pair[1] *= gain;
                        }
                    };
                    envelope(values);
                    for (n, (&role, stem)) in bus.extra.iter().zip(extra.iter_mut()).enumerate() {
                        let buffer = bus.mixer.stem(role);
                        envelope(buffer);
                        stem.push(buffer, |p| write((audible_lanes + n + 1) as u8, p))?;
                    }
                }
                lane.cursor += values.len() as i64 / 2;
                encoder.push(values, |p| write((i + 1) as u8, p))?;
            }
        }
        Ok(())
    }
}

/// An untrimmed AAC soundtrack already in the requested layout is copied
/// as-is even when every video frame needs a new composition. This avoids
/// generational loss, packet padding and one encoder per isolated source.
pub(super) struct Passthrough {
    reader: Reader,
    channels: Vec<usize>,
    through: f64,
}

impl Passthrough {
    pub fn prepare(r: &Render) -> Result<Option<Self>> {
        let [p] = r.parts.as_slice() else { return Ok(None) };
        if p.hold.is_some()
            || r.effects.audio == AudioMode::Silent
            || !r.effects.cues.is_empty()
            || r.most_bytes > 0
            || !r.volumes(&p.path).is_empty()
            || p.from != 0.
            || p.speed != 1.
            || r.fade != 0.
        {
            return Ok(None);
        }
        let mut reader = Reader::open(&p.path)?;
        let info = reader.info();
        if (info.seconds - p.to).abs() > 0.0001 || info.sound.is_empty() {
            return Ok(None);
        }
        let mut channels = vec![reader.sound[0]];
        if r.effects.audio == AudioMode::Separate {
            if !matches!(info.sound[0].title.as_str(), "Mix" | "Микс" | "Всё вместе") {
                return Ok(None);
            }
            let levels = r.effects.stems.get(&p.path);
            for (i, &stream) in reader.sound.iter().enumerate().skip(1) {
                let gain = levels.map_or(1., |g| g.get(i).copied().unwrap_or(0.));
                if gain == 1. {
                    channels.push(stream);
                } else if gain != 0. {
                    return Ok(None);
                }
            }
        }
        if channels.iter().any(|s| unsafe { (*reader.stream(*s).codecpar).codec_id != AV_CODEC_ID_AAC }) {
            return Ok(None);
        }
        reader.select(&channels);
        Ok(Some(Self { reader, channels, through: f64::NEG_INFINITY }))
    }

    pub fn input(&self) -> (&Reader, &[usize]) {
        (&self.reader, &self.channels)
    }

    pub fn advance(&mut self, mux: &mut Muxer, goal: f64) -> Result<()> {
        while self.through < goal {
            let Some(p) = self.reader.read()? else {
                self.through = f64::INFINITY;
                break;
            };
            let Some(n) = self.channels.iter().position(|&i| i == p.stream) else { continue };
            mux.copy(&p, n + 1, 0.)?;
            self.through = p.time;
        }
        Ok(())
    }
}
