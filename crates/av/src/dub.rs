//! Local audio cues in output time. Each lane reads just the part heard now,
//! no matter how long the source files are. The same mixer is used in the
//! editor and during export, including exports that copy the video stream.
use crate::{Error, RATE, Reader, Result, SoundSource};
use replay_core::tr;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const MAX_CUES: usize = 96;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Role {
    Voice,
    Background,
}
impl Role {
    pub const ALL: [Role; 2] = [Role::Voice, Role::Background];
    pub fn name(self) -> &'static str {
        match self {
            Self::Voice => tr("Озвучка", "Voice-over"),
            Self::Background => tr("Фон", "Background"),
        }
    }
    pub fn stem(self) -> &'static str {
        match self {
            Self::Voice => "Voice-over",
            Self::Background => "Background",
        }
    }
}

/// A cue is never stretched by a speed change in the picture track.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Cue {
    pub path: PathBuf,
    pub role: Role,
    /// Output time of the first sample and source trim in seconds.
    pub at: f64,
    pub from: f64,
    pub to: f64,
    pub duration: f64,
    pub volume: f32,
    pub fade: f64,
    /// Maximum attenuation of the original mix while this voice is audible.
    pub duck: f32,
}

pub fn supported(path: &Path) -> bool {
    matches!(
        path.extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase().as_str(),
        "wav" | "flac" | "mp3" | "aac" | "m4a" | "opus" | "ogg" | "oga"
    )
}

pub fn media(path: &Path) -> bool {
    supported(path) || (crate::inset::supported(path) && !crate::inset::animated(path))
}

pub fn inspect(path: &Path) -> Result<f64> {
    inspect_while(path, || true)
}

pub(crate) fn unindexed(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("aac"))
}

pub fn inspect_while(path: &Path, mut active: impl FnMut() -> bool) -> Result<f64> {
    let bad = || {
        Error::new(format!("{} · {}", tr("Не удалось открыть аудиофайл", "Could not read audio file"), path.file_name().unwrap_or_default().to_string_lossy()))
    };
    if !media(path) || !path.is_file() {
        return Err(bad());
    }
    let mut reader = Reader::open(path).map_err(|_| bad())?;
    let Some(&stream) = reader.sound.first() else { return Err(bad()) };
    let mut seconds = reader.info().seconds;
    // Raw ADTS has no index. A bitrate estimate from silence at the
    // beginning can extend or truncate a clip by many minutes. Read packet
    // timestamps only, once on import. Decoding is still demand driven.
    if unindexed(path) {
        reader.select(&[stream]);
        let tick = reader.stream(stream).time_base;
        let unit = tick.num as f64 / tick.den.max(1) as f64;
        seconds = 0.;
        let mut count = 0u64;
        while let Some(packet) = reader.read()? {
            let span = unsafe { (*packet.packet.0).duration.max(0) } as f64 * unit;
            seconds = seconds.max(packet.time + span);
            if seconds > 7. * 86400. || count > 60_000_000 || (count.is_multiple_of(128) && !active()) {
                return Err(bad());
            }
            count += 1;
        }
    }
    if !(0.01..=7. * 86400.).contains(&seconds) {
        return Err(bad());
    }
    drop(reader);
    let mut input = SoundSource::open(path, &[1.]).map_err(|_| bad())?;
    input.next(1024, &mut vec![]).map_err(|_| bad())?;
    Ok(seconds)
}
impl Cue {
    pub fn new(path: PathBuf, role: Role, at: f64, duration: f64) -> Self {
        let voice = role == Role::Voice;
        Self {
            path,
            role,
            at,
            from: 0.,
            to: duration,
            duration,
            volume: if voice { 1. } else { 0.3 },
            fade: if voice { 0.02 } else { 0.3 },
            duck: if voice { 0.65 } else { 0. },
        }
    }
    pub fn seconds(&self) -> f64 {
        self.to - self.from
    }
    pub fn end(&self) -> f64 {
        self.at + self.seconds()
    }
    pub fn valid(&self) -> bool {
        media(&self.path)
            && (0.01..=7. * 86400.).contains(&self.duration)
            && (0.0..=365. * 86400.).contains(&self.at)
            && (0.0..self.to).contains(&self.from)
            && (0.00001..=self.duration + 1e-6).contains(&self.to)
            && self.seconds() >= 1. / RATE as f64
            && (0.0..=2.).contains(&self.volume)
            && (0.0..=30.).contains(&self.fade)
            && (0.0..=1.).contains(&self.duck)
    }
    fn audible(&self, role: Role, total: f64) -> bool {
        self.role == role && self.volume > 0. && self.at < total && self.end() > 0.
    }
}
pub fn lanes(cues: &[Cue], total: f64) -> impl Iterator<Item = Role> {
    Role::ALL.into_iter().filter(move |&role| cues.iter().any(|c| c.audible(role, total)))
}

pub fn valid(cues: &[Cue]) -> bool {
    cues.len() <= MAX_CUES
        && cues
            .iter()
            .enumerate()
            .all(|(i, cue)| cue.valid() && cues[..i].iter().all(|other| other.role != cue.role || cue.end() <= other.at + 1e-7 || other.end() <= cue.at + 1e-7))
}
fn samples(t: f64) -> i64 {
    (t * RATE as f64).round() as i64
}

#[derive(Default)]
struct Input {
    source: Option<(PathBuf, i64, SoundSource)>,
    scratch: Vec<f32>,
    block: Vec<f32>,
}
impl Input {
    fn read(&mut self, cues: &[Cue], role: Role, start: i64, frames: usize, total: i64, duck: &mut [f32]) -> Result<()> {
        self.block.clear();
        self.block.resize(frames * 2, 0.);
        let until = (start + frames as i64).min(total);
        for c in cues.iter().filter(|c| c.role == role && c.volume > 0.) {
            let a = samples(c.at);
            let b = samples(c.end()).min(total);
            let (first, last) = (start.max(a), until.min(b));
            if last <= first {
                continue;
            }
            let offset = samples(c.from) + (first - a);
            if self.source.as_ref().is_none_or(|(p, t, _)| *t != offset || p != &c.path) {
                let mut decoder = SoundSource::open(&c.path, &[1.])?;
                if offset > 0 {
                    decoder.seek(offset as f64 / RATE as f64)?;
                }
                self.source = Some((c.path.clone(), offset, decoder));
            }
            let (_, cursor, source) = self.source.as_mut().unwrap();
            self.scratch.clear();
            source.next((last - first) as usize, &mut self.scratch)?;
            *cursor += last - first;
            let ramp = samples(c.fade).max(240).min(((b - a) / 2).max(1)) as f32;
            for (n, s) in self.scratch.chunks_exact(2).enumerate() {
                let sample = first + n as i64;
                let out = (sample - start) as usize;
                let amp = ((sample - a).min(b - sample - 1) as f32 / ramp).clamp(0., 1.) * c.volume;
                for (k, &value) in s.iter().enumerate() {
                    self.block[2 * out + k] = if value.is_finite() { value.clamp(-1., 1.) * amp } else { 0. };
                }
                if role == Role::Voice {
                    duck[out] = c.duck;
                }
            }
            if last >= b {
                self.source = None;
            }
        }
        Ok(())
    }
}

/// Short peaks should open the detector quickly. Keep attenuating through
/// normal word gaps, then restore the mix smoothly between phrases.
#[derive(Default)]
struct Duck {
    hold: usize,
    target: f32,
    reduction: f32,
}
impl Duck {
    fn follow(&mut self, peak: f32, amount: f32) -> f32 {
        if peak > 0.022 && amount > 0. {
            self.hold = RATE as usize * 18 / 100;
            self.target = amount;
        } else if self.hold > 0 {
            self.hold -= 1;
        } else {
            self.target = 0.;
        }
        let coefficient = if self.target > self.reduction { 0.004 } else { 0.00018 };
        self.reduction += (self.target - self.reduction) * coefficient;
        1. - self.reduction
    }
}

#[derive(Default)]
pub struct Mixer {
    voice: Input,
    background: Input,
    duck: Vec<f32>,
    follower: Duck,
    cursor: Option<i64>,
}
impl Mixer {
    pub(crate) fn stem(&mut self, role: Role) -> &mut Vec<f32> {
        match role {
            Role::Voice => &mut self.voice.block,
            Role::Background => &mut self.background.block,
        }
    }
    /// Add the imported sounds after source tempo/transition filters. A
    /// cross-cut voice stays continuous, and doesn't change the dry stems.
    pub fn mix(&mut self, cues: &[Cue], start: i64, total: i64, sound: &mut [f32]) -> Result<()> {
        if sound.is_empty() {
            return Ok(());
        }
        if cues.is_empty() {
            *self = Self::default();
            return Ok(());
        }
        if self.cursor != Some(start) {
            self.follower = Duck::default();
        }
        let frames = sound.len() / 2;
        self.duck.clear();
        self.duck.resize(frames, 0.);
        self.voice.read(cues, Role::Voice, start, frames, total, &mut self.duck)?;
        self.background.read(cues, Role::Background, start, frames, total, &mut self.duck)?;
        for (n, frame) in sound.chunks_exact_mut(2).enumerate() {
            let v = &self.voice.block[n * 2..n * 2 + 2];
            let level = self.follower.follow(v[0].abs().max(v[1].abs()), self.duck[n]);
            for (k, channel) in frame.iter_mut().enumerate() {
                let dry = if channel.is_finite() { *channel } else { 0. };
                *channel = ((dry + self.background.block[2 * n + k]) * level + v[k]).clamp(-1., 1.);
            }
        }
        self.cursor = Some(start + frames as i64);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restores_the_dry_mix_only_in_longer_gaps() {
        let mut d = Duck::default();
        assert_eq!(d.follow(0.001, 0.7), 1.);
        for _ in 0..2400 {
            d.follow(0.25, 0.7);
        }
        assert!((d.follow(0., 0.) - 0.3).abs() < 0.001);
        for _ in 0..4800 {
            d.follow(0., 0.);
        }
        assert!((d.follow(0., 0.) - 0.3).abs() < 0.001);
        for _ in 0..48000 {
            d.follow(0., 0.);
        }
        assert!(d.follow(0., 0.) > 0.999);
    }
    #[test]
    fn separate_lanes_can_overlap_but_invalid_clips_cannot() {
        let voice = Cue::new("voice.wav".into(), Role::Voice, 0., 3.);
        let mut next = Cue::new("bed.flac".into(), Role::Background, 1., 3.);
        assert!(valid(&[voice.clone(), next.clone()]));
        next.role = Role::Voice;
        assert!(!valid(&[voice.clone(), next.clone()]));
        next.at = voice.end();
        assert!(valid(&[voice, next.clone()]));
        next.to = f64::NAN;
        assert!(!valid(&[next]));
    }
}
