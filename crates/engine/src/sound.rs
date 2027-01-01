//! Collects the sound of the PC, of single programs and of the microphone, mixed and apart.

use crate::capture::Signal;
use crate::game;
use crate::gpu::now;
use replay_av::SoundEncoder;
use replay_core::config::{Audio, Source, Track, WindowId};
use replay_core::ipc::{InputReading, InputState};
use replay_core::{SECOND, log, tr};
use std::mem::ManuallyDrop;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use windows::Win32::Foundation::{ERROR_TIMEOUT, PROPERTYKEY};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::WaitForMultipleObjects;
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{GUID, HRESULT, HSTRING, Interface, Ref, Result, implement};

pub const RATE: i64 = replay_av::RATE as i64;

/// Turned on and off with a hotkey while recording.
#[derive(Default)]
pub struct Live {
    pub mic_muted: AtomicBool,
    /// The loudest sample of the last moments in thousandths, for the meters.
    pub level: AtomicU32,
    pub mic_level: AtomicU32,
    meters: std::sync::Mutex<Vec<InputReading>>,
    /// Counts shouts and laughter.
    pub reactions: AtomicU32,
    /// The process whose sound is "the game", 0 for none.
    pub game: AtomicU32,
    /// The encoder's stream layout is fixed, but input levels are live.
    requested: std::sync::RwLock<Option<Audio>>,
    pub guide_off: AtomicBool,
}

impl Live {
    pub fn clear_meters(&self) {
        self.level.store(0, Ordering::Relaxed);
        self.mic_level.store(0, Ordering::Relaxed);
        self.meters.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    pub fn readings(&self) -> Vec<InputReading> {
        self.meters.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn adjust(&self, audio: &Audio) {
        *self.requested.write().unwrap_or_else(|e| e.into_inner()) = Some(audio.clone());
    }
}

/// Output track identity is independent of input gain, filtering, and
/// optional copies to separate files. Ignore changes to unused sources.
pub fn same_layout(a: &Audio, b: &Audio) -> bool {
    let key = |t: &Track| (t.source, t.device.clone(), t.app.clone());
    a.separate == b.separate
        && a.kbps == b.kbps
        && a.codec == b.codec
        && a.tracks.iter().filter(|t| t.on).map(key).eq(b.tracks.iter().filter(|t| t.on).map(key))
}

// A source removed or replaced during a take is silenced immediately.
// Its old stream remains in the container to avoid splitting the video.
fn input_level(t: &Track, selected: &Audio, muted: bool) -> Option<u32> {
    if t.source == Source::Mic && muted {
        return None;
    }
    selected.tracks.iter().find(|s| s.on && s.source == t.source && s.device == t.device && s.app == t.app).map(|s| s.volume.min(400))
}

/// Places pieces of sound on one clock without holes. Devices run a little too fast or too slow and send nothing at
/// all while the PC is silent.
pub struct Timeline {
    start: i64,
    /// Samples handed out so far.
    written: i64,
    /// How far the device is ahead of the clock, smoothed, in samples.
    drift: f64,
    /// Some devices stamp their sound up to 200 ms into the future.
    offset: i64,
}

/// A jump larger than this is a hole or an overlap, smaller ones are only jitter.
const JUMP: i64 = RATE / 25;

impl Timeline {
    pub fn new(start: i64) -> Self {
        Timeline { start, written: 0, drift: 0.0, offset: 0 }
    }

    fn at(&self, t: i64) -> i64 {
        ((t - self.start) as i128 * RATE as i128 / SECOND as i128) as i64
    }

    pub fn written(&self) -> i64 {
        self.written
    }

    fn silence(&mut self, samples: i64, out: &mut Vec<f32>) {
        if samples > 0 {
            // A sleep/resume discontinuity ends the video session. Never
            // try to allocate hours of samples while waiting for it to stop.
            if samples <= RATE * 5 {
                out.resize(out.len() + samples as usize * 2, 0.0);
            }
            self.written += samples;
        }
    }

    /// `t` is the time of the first sample, `data` is stereo.
    pub fn push(&mut self, t: i64, now: i64, data: &[f32], out: &mut Vec<f32>) {
        let count = data.len() as i64 / 2;
        // Nothing can end after it was read.
        self.offset = self.offset.max(t + count * SECOND / RATE - now);
        let place = self.at(t - self.offset);
        let gap = place - self.written;
        let mut data = data;
        if gap > JUMP {
            self.silence(gap, out);
            self.drift = 0.0;
        } else if gap < -JUMP {
            let skip = ((-gap).min(count) * 2) as usize;
            data = &data[skip..];
            self.drift = 0.0;
        } else {
            self.drift += (gap as f64 - self.drift) * 0.02;
        }
        let count = data.len() / 2;
        // One sample more or less in hundreds is inaudible, and keeps hours of sound in step with the picture.
        if self.drift.abs() > 240.0 && count >= 240 {
            let wanted = if self.drift > 0.0 { count + 1 } else { count - 1 };
            self.drift -= self.drift.signum();
            let step = (count - 1) as f32 / (wanted - 1) as f32;
            for n in 0..wanted {
                let p = n as f32 * step;
                let (i, f) = ((p as usize).min(count - 1), p.fract());
                let j = (i + 1).min(count - 1);
                out.push(data[i * 2] + (data[j * 2] - data[i * 2]) * f);
                out.push(data[i * 2 + 1] + (data[j * 2 + 1] - data[i * 2 + 1]) * f);
            }
            self.written += wanted as i64;
        } else {
            out.extend_from_slice(data);
            self.written += count as i64;
        }
    }

    /// No more samples can arrive for this interval. At shutdown one silent
    /// endpoint must not discard the last 100–200 ms of every other track.
    fn through(&mut self, now: i64, out: &mut Vec<f32>) {
        self.silence(self.at(now) - self.written, out);
    }

    /// Real sound is here within 200 ms. What is missing after that is silence.
    pub fn idle(&mut self, now: i64, out: &mut Vec<f32>) {
        let behind = self.at(now) - self.written;
        if behind > RATE / 5 {
            self.silence(behind - RATE / 10, out);
        }
    }
}

/// One thing to listen to.
struct Input {
    track: Track,
    timeline: Timeline,
    /// Samples that are not mixed yet.
    ready: Vec<f32>,
    device: Option<Device>,
    opening: Option<Activation>,
    process: u32,
    window: Option<WindowId>,
    next_look: i64,
    last_error: String,
    gate: Gate,
}

struct Device {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    id: String,
    /// Single programs only keep 30 ms, so they have to wake us.
    event: Option<Signal>,
}

/// Closes the microphone between sentences.
#[derive(Default)]
struct Gate {
    open_for: i64,
    gain: f32,
}

impl Gate {
    fn run(&mut self, sound: &mut [f32]) {
        for s in sound.chunks_exact_mut(2) {
            if s[0].abs().max(s[1].abs()) > 0.0126 {
                self.open_for = RATE / 3;
            }
            self.open_for -= 1;
            let goal = if self.open_for > 0 { 1.0 } else { 0.0 };
            self.gain += (goal - self.gain) * if goal > self.gain { 0.02 } else { 0.0005 };
            s[0] *= self.gain;
            s[1] *= self.gain;
        }
    }
}

/// Notices when somebody is suddenly much louder than usual.
#[derive(Default)]
struct Ear {
    /// The usual strength of this voice.
    usual: f32,
    loud: i64,
    rest: i64,
}

impl Ear {
    /// True once for every outburst.
    fn hears(&mut self, sound: &[f32]) -> bool {
        let count = sound.len() as i64 / 2;
        let strength = (sound.iter().map(|s| s * s).sum::<f32>() / sound.len().max(1) as f32).sqrt();
        self.rest -= count;
        // Silence says nothing about a voice.
        if strength < 0.012 {
            self.loud = 0;
            return false;
        }
        let outburst = self.usual > 0.0 && strength > (self.usual * 2.6).max(0.09);
        let pace = (count as f32 / RATE as f32 / if outburst { 30.0 } else { 6.0 }).min(1.0);
        self.usual = if self.usual == 0.0 { strength } else { self.usual + (strength - self.usual) * pace };
        self.loud = if outburst { self.loud + count } else { 0 };
        if self.loud > RATE / 4 && self.rest <= 0 {
            self.rest = RATE * 15;
            return true;
        }
        false
    }
}

/// Names of the tracks in the file.
pub fn title(t: &Track) -> String {
    match t.source {
        Source::System => tr("Система", "System").into(),
        Source::Game => tr("Игра", "Game").into(),
        Source::Chat => tr("Голосовой чат", "Voice chat").into(),
        Source::Mic => tr("Микрофон", "Microphone").into(),
        Source::App => t.app.trim_end_matches(".exe").to_string(),
        Source::Window => tr("Приложение окна", "Window app").into(),
    }
}

/// The tracks a file gets: the mix first, because that is what players take, then every source.
pub fn titles(audio: &Audio) -> Vec<String> {
    let on: Vec<&Track> = audio.tracks.iter().filter(|t| t.on).collect();
    let mut list = Vec::new();
    if !on.is_empty() {
        list.push(tr("Всё вместе", "Mix").to_string());
        if audio.separate && on.len() > 1 {
            list.extend(on.iter().map(|t| title(t)));
        }
    }
    list
}

/// Whether a source belongs into the mix. Everything the PC plays already contains the game and the chat.
fn in_mix(t: &Track, system: bool) -> bool {
    matches!(t.source, Source::Mic | Source::System) || !system
}

/// Presses peaks together above 0.8 instead of cutting them off.
pub fn soften(x: f32) -> f32 {
    let a = x.abs();
    if a <= 0.8 { x } else { x.signum() * (0.8 + 0.2 * ((a - 0.8) / 0.2).tanh()) }
}

/// Runs until `stop`. `out` gets the number of the track and its packets.
pub fn run(
    audio: &Audio,
    window: Option<WindowId>,
    mut encoders: Vec<SoundEncoder>,
    start: i64,
    stop: &Signal,
    live: &Arc<Live>,
    mut out: impl FnMut(usize, replay_av::Out),
) {
    let _com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let _class = crate::task_class("Capture");
    let tracks: Vec<Track> = audio.tracks.iter().filter(|t| t.on).cloned().collect();
    let mut levels = vec![None; tracks.len()];
    let mut mixed = vec![false; tracks.len()];
    let separate = encoders.len() > 1;
    let mut meters = vec![InputReading::default(); tracks.len()];
    let mut used = Vec::with_capacity(tracks.len());
    let mut last_publish = 0;
    let mut inputs: Vec<Input> = tracks
        .into_iter()
        .map(|track| Input {
            track,
            timeline: Timeline::new(start),
            ready: Vec::new(),
            device: None,
            opening: None,
            process: 0,
            window,
            next_look: 0,
            last_error: String::new(),
            gate: Gate::default(),
        })
        .collect();
    let mut mix: Vec<f32> = Vec::new();
    let mut failed = false;
    let mut ear = Ear::default();
    let mut wait = Vec::with_capacity(inputs.len() + 1);
    wait.push(stop.0);
    // Open sources on the first pass. Waiting for the first 100 ms timeout
    // loses the beginning of a short recording.
    let mut first = true;
    loop {
        wait.truncate(1);
        wait.extend(inputs.iter().filter_map(|i| i.opening.as_ref().map(|a| a.signal.0).or_else(|| i.device.as_ref()?.event.as_ref().map(|e| e.0))));
        // Ordinary devices keep a second of sound, so ten looks a second are plenty.
        let timeout = if std::mem::take(&mut first) { 0 } else { 100 };
        let stopped = unsafe { WaitForMultipleObjects(&wait, false, timeout) }.0 == 0;
        let t = now();
        let gate = {
            // Never hold a lock while talking to a device or a codec.
            let current = live.requested.read().unwrap_or_else(|e| e.into_inner());
            let selected = current.as_ref().unwrap_or(audio);
            for (n, i) in inputs.iter().enumerate() {
                levels[n] = input_level(&i.track, selected, live.mic_muted.load(Ordering::Relaxed));
            }
            let system = inputs.iter().enumerate().any(|(n, i)| i.track.source == Source::System && levels[n].is_some());
            for (n, i) in inputs.iter().enumerate() {
                mixed[n] = in_mix(&i.track, system);
            }
            selected.mic_gate
        };
        let processes = std::cell::OnceCell::new();
        used.clear();
        for (n, i) in inputs.iter_mut().enumerate() {
            let skip = skip_input(levels[n], mixed[n], separate);
            if let Some(state) = skip {
                // Do not open a silent, muted or redundant endpoint. Keep
                // time, but never reintroduce buffered samples on unmute.
                i.silence(t);
                meters[n] = InputReading { state, ..Default::default() };
            } else {
                i.listen(t, live, &processes, stopped);
                mixed[n] = include_once(mixed[n], i.process, &mut used);
                meters[n].state = i.state();
                meters[n].in_mix = mixed[n];
            }
        }
        let common = inputs.iter().map(|i| i.ready.len()).min().unwrap_or(0);
        if common >= RATE as usize / 100 * 2 || stopped {
            mix.clear();
            mix.resize(common, 0.0);
            let (mut loudest, mut loudest_mic) = (0f32, 0f32);
            for (n, i) in inputs.iter_mut().enumerate() {
                let mic = i.track.source == Source::Mic;
                let muted = levels[n].is_none() || (mic && live.mic_muted.load(Ordering::Relaxed));
                let volume = if muted { 0.0 } else { levels[n].unwrap_or(0) as f32 / 100.0 };
                let sound = &mut i.ready[..common];
                for s in sound.iter_mut() {
                    if !s.is_finite() {
                        *s = 0.;
                    } else {
                        *s = s.clamp(-4., 4.);
                    }
                }
                if mic && gate {
                    i.gate.run(sound);
                }
                for s in sound.iter_mut() {
                    *s *= volume;
                }
                if mic && !muted && ear.hears(sound) {
                    live.reactions.fetch_add(1, Ordering::Relaxed);
                }
                let peak = sound.iter().fold(0f32, |a, b| a.max(b.abs()));
                meters[n].peak = peak.max(meters[n].peak * 0.8);
                if mic {
                    loudest_mic = loudest_mic.max(peak)
                } else if mixed[n] {
                    loudest = loudest.max(peak)
                }
                if mixed[n] {
                    for (m, s) in mix.iter_mut().zip(sound.iter()) {
                        *m += s;
                    }
                }
                if separate {
                    for s in sound.iter_mut() {
                        *s = soften(*s);
                    }
                }
                if separate
                    && let Err(e) = encoders[n + 1].push(sound, |p| out(n + 1, p))
                    && !std::mem::replace(&mut failed, true)
                {
                    log!("Sound: {e}");
                }
                i.ready.drain(..common);
            }
            for s in &mut mix {
                *s = soften(*s);
            }
            if let Some(first) = encoders.first_mut()
                && let Err(e) = first.push(&mix, |p| out(0, p))
                && !std::mem::replace(&mut failed, true)
            {
                log!("Sound: {e}");
            }
            // Meters fall slowly.
            for (meter, peak) in [(&live.level, loudest), (&live.mic_level, loudest_mic)] {
                let old = meter.load(Ordering::Relaxed) as f32 * 0.8;
                meter.store((peak * 1000.0).max(old) as u32, Ordering::Relaxed);
            }
        }
        if t - last_publish >= SECOND / 20
            && let Ok(mut readings) = live.meters.try_lock()
        {
            readings.clone_from(&meters);
            last_publish = t;
        }
        if stopped {
            for (n, e) in encoders.iter_mut().enumerate() {
                let _ = e.finish(|p| out(n, p));
            }
            return;
        }
    }
}

fn skip_input(volume: Option<u32>, mix: bool, separate: bool) -> Option<InputState> {
    if volume.is_none_or(|v| v == 0) {
        Some(InputState::Muted)
    } else if !mix && !separate {
        Some(InputState::IncludedInSystem)
    } else {
        None
    }
}

/// A selected window, game capture and a manually added app can all
/// resolve to the same PID. Keep isolated tracks, mix the process once.
fn include_once(mix: bool, process: u32, used: &mut Vec<u32>) -> bool {
    if !mix || process == 0 {
        return mix;
    }
    if used.contains(&process) {
        return false;
    }
    used.push(process);
    true
}

type Processes = std::cell::OnceCell<Vec<(u32, u32, String)>>;
impl Input {
    fn state(&self) -> InputState {
        if self.device.is_some() {
            InputState::Listening
        } else if self.opening.is_some() {
            InputState::Opening
        } else if self.last_error.is_empty() {
            InputState::Waiting
        } else {
            InputState::Unavailable
        }
    }

    fn silence(&mut self, t: i64) {
        self.device = None;
        self.opening = None;
        self.process = 0;
        self.next_look = 0;
        self.gate = Gate::default();
        self.ready.fill(0.);
        self.timeline.through(t, &mut self.ready);
    }

    fn listen(&mut self, t: i64, live: &Live, processes: &Processes, stopped: bool) {
        if !stopped {
            let switched = self.track.source == Source::Game && live.game.load(Ordering::Relaxed) != self.process;
            if switched {
                self.silence(t);
            }
            if let Err(e) = self.refresh(t, live, processes) {
                self.device = None;
                self.opening = None;
                self.next_look = t + 2 * SECOND;
                let text = if e.message().is_empty() { format!("{:#010x}", e.code().0) } else { e.message() };
                if text != self.last_error {
                    log!("{}: {text}", title(&self.track));
                    self.last_error = text;
                }
            }
        }
        if let Some(d) = &self.device
            && let Err(e) = d.read(&mut self.timeline, &mut self.ready)
        {
            log!("{}: {} ({:#010x})", title(&self.track), e.message(), e.code().0);
            self.last_error = format!("{:#010x}", e.code().0);
            self.device = None;
            self.next_look = t + SECOND / 2;
        }
        if stopped || self.device.is_none() {
            self.timeline.through(t, &mut self.ready);
        } else {
            self.timeline.idle(t, &mut self.ready);
        }
    }

    fn refresh(&mut self, t: i64, live: &Live, processes: &Processes) -> Result<()> {
        if let Some(a) = &self.opening {
            if a.signal.is_set() {
                let pending = self.opening.take().unwrap();
                self.device = Some(pending.finish()?);
                self.last_error.clear();
            } else if t - a.start >= 2 * SECOND {
                return Err(ERROR_TIMEOUT.into());
            }
            return Ok(());
        }
        if t < self.next_look {
            return Ok(());
        }
        self.next_look = t + 2 * SECOND;
        if std::env::var_os("REPLAY_TEST_SILENT").is_some() {
            self.process = if self.track.source == Source::Game { live.game.load(Ordering::Relaxed) } else { 0 };
            return Ok(());
        }
        let process = match self.track.source {
            Source::Window => Some(self.window.filter(|w| crate::capture::window::resolve(*w).is_some()).map_or(0, |w| w.process)),
            Source::Game => Some(live.game.load(Ordering::Relaxed)),
            Source::Chat => Some(game::root_process(processes.get_or_init(game::programs), game::CHATS)),
            Source::App => Some(game::root_process(processes.get_or_init(game::programs), &[self.track.app.to_lowercase().as_str()])),
            _ => None,
        };
        if let Some(pid) = process {
            if pid == self.process && self.device.is_some() {
                return Ok(());
            }
            self.device = None;
            self.process = pid;
            if pid != 0 {
                self.opening = Some(Activation::begin(pid)?);
            }
            self.last_error.clear();
            return Ok(());
        }
        let kind = if self.track.source == Source::Mic { eCapture } else { eRender };
        let (device, id) = endpoint(kind, &self.track.device)?;
        if self.device.as_ref().is_none_or(|d| d.id != id) {
            self.device = None;
            self.device = Some(Device::start(unsafe { device.Activate(CLSCTX_ALL, None)? }, id, kind == eRender, false)?);
            self.last_error.clear();
        }
        Ok(())
    }
}

fn endpoint(kind: EDataFlow, wanted: &str) -> Result<(IMMDevice, String)> {
    unsafe {
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        if !wanted.is_empty()
            && let Ok(d) = all.GetDevice(&HSTRING::from(wanted))
            && d.GetState()? == DEVICE_STATE_ACTIVE
        {
            return Ok((d, wanted.into()));
        }
        let d = all.GetDefaultAudioEndpoint(kind, eConsole)?;
        let id = id_of(&d)?;
        Ok((d, id))
    }
}

fn id_of(d: &IMMDevice) -> Result<String> {
    unsafe {
        let id = d.GetId()?;
        let text = id.to_string().unwrap_or_default();
        CoTaskMemFree(Some(id.0 as _));
        Ok(text)
    }
}

/// Ids and names of everything that is plugged in.
pub fn devices(microphones: bool) -> Vec<(String, String)> {
    if std::env::var_os("REPLAY_TEST_SILENT").is_some() {
        return Vec::new();
    }
    // PKEY_Device_FriendlyName
    const NAME: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0), pid: 14 };
    let list = || -> Result<Vec<(String, String)>> {
        unsafe {
            let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let list = all.EnumAudioEndpoints(if microphones { eCapture } else { eRender }, DEVICE_STATE_ACTIVE)?;
            (0..list.GetCount()?)
                .map(|n| {
                    let d = list.Item(n)?;
                    Ok((id_of(&d)?, d.OpenPropertyStore(STGM_READ)?.GetValue(&NAME)?.to_string()))
                })
                .collect()
        }
    };
    list().unwrap_or_default()
}

/// Tells the waiting thread that Windows is done.
#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Activated(Arc<Signal>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Activated_Impl {
    fn ActivateCompleted(&self, _: Ref<IActivateAudioInterfaceAsyncOperation>) -> Result<()> {
        self.0.set();
        Ok(())
    }
}

/// Do not block the entire 48 kHz mixer while Windows activates a single
/// process. The completion event and stop event share the same wait set.
struct Activation {
    work: IActivateAudioInterfaceAsyncOperation,
    signal: Arc<Signal>,
    start: i64,
    process: u32,
}

impl Activation {
    fn begin(process: u32) -> Result<Self> {
        let mut wanted = AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                    TargetProcessId: process,
                    ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
                },
            },
        };
        // Never dropped, because that would try to free `wanted`.
        let mut blob = ManuallyDrop::new(PROPVARIANT::default());
        let signal = Arc::new(Signal::new(true)?);
        unsafe {
            let inner = &mut *blob.Anonymous.Anonymous;
            inner.vt = VT_BLOB;
            inner.Anonymous.blob = BLOB { cbSize: size_of_val(&wanted) as u32, pBlobData: &raw mut wanted as _ };
            let handler: IActivateAudioInterfaceCompletionHandler = Activated(signal.clone()).into();
            let work = ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, &IAudioClient::IID, Some(&*blob), &handler)?;
            Ok(Self { work, signal, process, start: now() })
        }
    }

    fn finish(self) -> Result<Device> {
        let (mut result, mut client) = (HRESULT(0), None);
        unsafe {
            self.work.GetActivateResult(&mut result, &mut client)?;
        }
        result.ok()?;
        Device::start(client.ok_or(ERROR_TIMEOUT)?.cast()?, format!("process {}", self.process), true, true)
    }
}

impl Device {
    fn start(client: IAudioClient, id: String, loopback: bool, wake: bool) -> Result<Self> {
        unsafe {
            let format = WAVEFORMATEX {
                wFormatTag: 3,
                nChannels: 2,
                nSamplesPerSec: RATE as u32,
                nAvgBytesPerSec: RATE as u32 * 8,
                nBlockAlign: 8,
                wBitsPerSample: 32,
                cbSize: 0,
            };
            let mut flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            if loopback {
                flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
            }
            if wake {
                flags |= AUDCLNT_STREAMFLAGS_EVENTCALLBACK;
            }
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, SECOND, 0, &format, None)?;
            let event = if wake {
                let e = Signal::new(false)?;
                client.SetEventHandle(e.0)?;
                Some(e)
            } else {
                None
            };
            let capture = client.GetService()?;
            client.Start()?;
            Ok(Device { client, capture, id, event })
        }
    }

    fn read(&self, timeline: &mut Timeline, out: &mut Vec<f32>) -> Result<()> {
        unsafe {
            // Bound draining if a driver reports a never-ending queue.
            for _ in 0..128 {
                if self.capture.GetNextPacketSize()? == 0 {
                    break;
                }
                let (mut data, mut count, mut flags, mut time) = (std::ptr::null_mut(), 0, 0, 0);
                self.capture.GetBuffer(&mut data, &mut count, &mut flags, None, Some(&mut time))?;
                let t = now();
                let begin = if flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 != 0 { t - count as i64 * SECOND / RATE } else { time as i64 };
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                    static EMPTY: [f32; 4096] = [0.; 4096];
                    let samples = count as usize * 2;
                    if samples <= EMPTY.len() {
                        timeline.push(begin, t, &EMPTY[..samples], out);
                    } else {
                        timeline.push(begin, t, &vec![0.; samples], out);
                    }
                } else {
                    timeline.push(begin, t, std::slice::from_raw_parts(data as *const f32, count as usize * 2), out);
                }
                self.capture.ReleaseBuffer(count)?;
            }
            Ok(())
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        let _ = unsafe { self.client.Stop() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_silent_input_cannot_truncate_the_end_of_another_track() {
        let mut silent = Timeline::new(0);
        let mut voice = Timeline::new(0);
        let (mut a, mut b) = (Vec::new(), Vec::new());
        for n in 0..97 {
            let t = (n + 1) * SECOND / 100;
            silent.idle(t, &mut a);
            voice.push(n * SECOND / 100, t, &[0.375; 960], &mut b);
        }
        assert!(b.len() > a.len());
        for _ in 0..2 {
            silent.through(97 * SECOND / 100, &mut a);
        }
        assert_eq!(a.len(), b.len());
        assert_eq!(b.last(), Some(&0.375));
        assert!(a.iter().all(|&s| s == 0.));
    }

    const MS: i64 = SECOND / 1000;

    #[test]
    fn removed_sources_cannot_leak_into_a_running_recording() {
        let mut original = Audio::default();
        original.tracks[1].on = true;
        let mic = &original.tracks[1];
        let mut new = original.clone();
        new.tracks[1].volume = 115;
        new.mic_gate = true;
        new.files = true;
        assert!(same_layout(&original, &new));
        assert_eq!(input_level(mic, &new, false), Some(115));
        assert_eq!(input_level(mic, &new, true), None);
        new.tracks[1].device = "usb".into();
        assert!(!same_layout(&original, &new));
        assert_eq!(input_level(mic, &new, false), None);
        new.tracks[1].device.clear();
        new.tracks[1].on = false;
        assert!(!same_layout(&original, &new));
        assert_eq!(input_level(mic, &new, false), None);
        assert_eq!(input_level(&original.tracks[0], &new, false), Some(100));
    }
    #[test]
    fn a_sleep_discontinuity_does_not_allocate_hours_of_silence() {
        let mut t = Timeline::new(0);
        let mut out = Vec::new();
        t.idle(SECOND * 86400, &mut out);
        assert!(out.is_empty());
        assert!(t.written() > RATE * 86399);
    }

    #[test]
    fn no_holes_and_no_overlaps() {
        let mut t = Timeline::new(0);
        let mut out = Vec::new();
        let chunk = [0.5f32; 960];
        t.push(0, 10 * MS, &chunk, &mut out);
        // Jitter is not a hole.
        t.push(13 * MS, 23 * MS, &chunk, &mut out);
        assert_eq!(t.written(), 960);
        // Half a second of nothing.
        t.push(520 * MS, 530 * MS, &chunk, &mut out);
        assert_eq!(t.written(), 530 * 48);
        t.idle(1000 * MS, &mut out);
        assert_eq!(t.written(), 900 * 48);
        // Already covered by the silence.
        t.push(850 * MS, 860 * MS, &chunk, &mut out);
        assert_eq!(t.written(), 900 * 48);
        assert_eq!(out.len() as i64, t.written() * 2);
    }

    #[test]
    fn a_fast_device_stays_in_step_for_hours() {
        // 100 ppm too fast, in packets of 10 ms, for two hours: uncorrected that is 0.7 seconds.
        let mut t = Timeline::new(0);
        let mut out = Vec::new();
        let chunk = [0.1f32; 960];
        let (mut worst, mut jumps) = (0, 0);
        for n in 0..720_000i64 {
            let time = (n as f64 * 10.0 * MS as f64 * 0.9999) as i64;
            let before = t.written();
            t.push(time, time + 10 * MS, &chunk, &mut out);
            if (t.written() - before - 480).abs() > 1 {
                jumps += 1;
            }
            worst = worst.max((t.written() - t.at(time + 10 * MS)).abs());
            out.clear();
        }
        assert_eq!(jumps, 0, "never an audible jump");
        assert!(worst < 15 * 48, "{} ms", worst / 48);
    }

    #[test]
    fn stamps_from_the_future_are_pulled_back() {
        let mut t = Timeline::new(0);
        let mut out = Vec::new();
        for n in 0..100 {
            t.push((n * 10 + 150) * MS, (n * 10 + 12) * MS, &[0.0; 960], &mut out);
        }
        assert!((t.written() - 1000 * 48).abs() <= 48 * 15, "{}", t.written() / 48);
    }

    #[test]
    fn the_mix_does_not_hold_the_game_twice() {
        let mut a = Audio::default();
        for t in &mut a.tracks {
            t.on = true;
        }
        let mixed: Vec<Source> = a.tracks.iter().filter(|t| in_mix(t, a.tracks.iter().any(|o| o.on && o.source == Source::System))).map(|t| t.source).collect();
        assert_eq!(mixed, [Source::System, Source::Mic]);
        a.tracks[0].on = false;
        assert!(a.tracks.iter().filter(|t| t.on).all(|t| in_mix(t, a.tracks.iter().any(|o| o.on && o.source == Source::System))));
        assert_eq!(titles(&a).len(), 4);
        for t in &mut a.tracks[1..] {
            t.on = false;
        }
        assert!(titles(&a).is_empty());
        assert!(soften(3.0) <= 1.0 && soften(0.5) == 0.5);
    }

    #[test]
    fn a_shout_is_noticed_and_talking_is_not() {
        let mut ear = Ear::default();
        // Syllables of a voice: 200 ms of sound, 100 ms of silence.
        let mut talk = |strength: f32, seconds: usize| {
            let mut heard = 0;
            for n in 0..seconds * 10 {
                let s = if n % 3 == 2 { 0.0 } else { strength * if n % 2 == 0 { 1.0 } else { 0.8 } };
                let sound: Vec<f32> = (0..9600).map(|i| (i as f32 * 0.05).sin() * s).collect();
                heard += ear.hears(&sound) as i32;
            }
            heard
        };
        assert_eq!(talk(0.07, 20), 0);
        assert_eq!(talk(0.09, 20), 0);
        drop(talk);
        let shout: Vec<f32> = (0..9600).map(|i| (i as f32 * 0.05).sin() * 0.6).collect();
        let heard: i32 = (0..8).map(|_| ear.hears(&shout) as i32).sum();
        assert_eq!(heard, 1);
    }

    #[test]
    fn redundant_endpoints_stay_idle_and_shared_processes_mix_once() {
        assert_eq!(skip_input(None, true, true), Some(InputState::Muted));
        assert_eq!(skip_input(Some(0), true, true), Some(InputState::Muted));
        assert_eq!(skip_input(Some(100), false, false), Some(InputState::IncludedInSystem));
        assert_eq!(skip_input(Some(100), false, true), None);
        assert_eq!(skip_input(Some(100), true, false), None);
        let mut used = Vec::new();
        assert!(!include_once(false, 21, &mut used));
        assert!(include_once(true, 21, &mut used));
        assert!(include_once(true, 0, &mut used));
        assert!(!include_once(true, 21, &mut used));
        assert!(include_once(true, 31, &mut used));
        assert!(include_once(true, 0, &mut used));
        assert_eq!(used, [21, 31]);
    }

    #[test]
    #[ignore = "Requires Windows process loopback. Targets only this silent test process. No microphone or endpoint capture."]
    fn loopback_of_our_own_silent_test_process_can_be_opened_and_abandoned() {
        crate::keep_com();
        let _com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let pid = std::process::id();
        for _ in 0..3 {
            drop(Activation::begin(pid).unwrap());
        }
        let opening = Activation::begin(pid).unwrap();
        let stop = Signal::new(true).unwrap();
        let wait = [stop.0, opening.signal.0];
        assert_eq!(unsafe { WaitForMultipleObjects(&wait, false, 3000) }.0, 1);
        assert!(opening.signal.is_set());
        let d = opening.finish().unwrap();
        assert!(d.event.is_some());
        drop(d);
        let opening = Activation::begin(pid).unwrap();
        stop.set();
        assert_eq!(unsafe { WaitForMultipleObjects(&[stop.0, opening.signal.0], false, 0) }.0, 0);
    }

    #[test]
    fn devices_are_listed() {
        crate::keep_com();
        println!("  > outputs {:?}, microphones {:?}", devices(false), devices(true));
    }
}
