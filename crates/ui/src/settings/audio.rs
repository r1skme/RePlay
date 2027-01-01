use super::*;
use replay_core::ipc::{InputReading, InputState};

impl Settings {
    pub(super) fn sound(&mut self, f: &mut Form, s: &mut Shared, devices: Option<&Devices>) {
        let status = s.status.clone().unwrap_or_default();
        f.heading(tr("Источники звука", "Audio sources"));
        let label =
            if s.scanning_devices { tr("Обновление…", "Refreshing…") } else { tr("Обновить устройства", "Refresh devices") };
        let bw = f.ui.button_width(label, None);
        if f.ui.button_on(id("sound list", 0), rect(f.x + f.w - bw, f.y - 45., bw, 32.), label, None, Kind::Ghost, !s.scanning_devices) {
            s.devices(false);
        }
        self.preset(f, s);
        let separate = s.c.audio.separate;
        let system = s.c.audio.tracks.iter().any(|t| t.on && t.source == Source::System);
        let pick_window = matches!(s.c.video.target, Target::Window(_));
        let count = s.c.audio.tracks.iter().filter(|t| t.on).count();
        let several = count > 1;
        let mut readings = status.inputs.iter().copied().filter(|_| status.inputs.len() == count);
        let mut gone = None;
        for (n, track) in s.c.audio.tracks.iter_mut().enumerate() {
            let reading = if track.on { readings.next() } else { None };
            let (name, mut note) = match track.source {
                Source::System => (tr("Весь звук компьютера", "Everything the PC plays").to_string(), String::new()),
                Source::Mic => (tr("Микрофон", "Microphone").into(), String::new()),
                Source::Game => (tr("Только игра", "Only the game").into(), tr("Отдельно от музыки и чата.", "Apart from music and chats.").into()),
                Source::Chat => (tr("Голосовой чат", "Voice chat").into(), "Discord, TeamSpeak, Telegram".into()),
                Source::Window => (
                    tr("Приложение выбранного окна", "Selected window's app").into(),
                    tr("Включает дочерние процессы и другие вкладки приложения.", "Includes child processes and may include other tabs.").into(),
                ),
                Source::App => (track.app.clone(), String::new()),
            };
            if track.on {
                let detail = state_text(track, reading, system, separate, pick_window);
                if !detail.is_empty() {
                    if track.source != Source::Window {
                        note.clear();
                    }
                    if !note.is_empty() {
                        note.push(' ');
                    }
                    note.push_str(detail);
                }
            }
            f.mark(id("track on", n));
            let b = f.row(&name, &note, 320.0);
            let mut line = b;
            f.ui.toggle(id("track on", n), line.take_right(44.0), &mut track.on);
            if matches!(track.source, Source::App | Source::Window) {
                if f.ui.icon_button(id("track gone", n), line.take_right(34.0), '\u{E711}', tr("Убрать", "Remove")) {
                    gone = Some(n);
                }
            } else {
                line.take_right(34.0);
            }
            if track.on {
                let text = format!("{} %", track.volume);
                f.ui.c.text(line.take_right(48.0), &text, Style::Small, f.ui.t.muted, Align::Right);
                let mut v = track.volume as f32;
                let slider = (line.w - 40.).clamp(62., 150.);
                if f.ui.slider(id("volume", n), line.take_right(slider), &mut v, 0.0, 200.0) {
                    track.volume = (v / 5.0).round() as u32 * 5;
                }
                let level = reading.map(|r| r.peak).unwrap_or_else(|| match track.source {
                    Source::Mic => status.mic_level,
                    Source::System => status.sound_level,
                    _ => 0.,
                });
                let meter = rect(b.x, b.y + b.h * 0.5 - 2., 34., 4.);
                let state = reading.map(|r| r.state);
                let colour = match state {
                    Some(InputState::Unavailable) => f.ui.t.red,
                    Some(InputState::Listening) if level > 0.98 => f.ui.t.red,
                    _ => f.ui.t.green,
                };
                f.ui.c.fill(meter, 2., if state == Some(InputState::Unavailable) { colour.fade(0.4) } else { f.ui.t.hover });
                let p = f.ui.ease(id("level", n), level.clamp(0., 1.).sqrt());
                f.ui.c.fill(rect(meter.x, meter.y, meter.w * p, meter.h), 2., colour);
                let list = match track.source {
                    Source::Mic => devices.map(|d| &d.microphones),
                    Source::System => devices.map(|d| &d.outputs),
                    _ => None,
                };
                if let Some(list) = list
                    && (list.len() > 1 || !track.device.is_empty())
                {
                    let mut options = vec![(String::new(), tr("Как в Windows", "As in Windows").to_string())];
                    options.extend(list.iter().cloned());
                    if !options.iter().any(|o| o.0 == track.device) {
                        options.push((track.device.clone(), tr("Отключённое устройство", "Not connected").into()));
                    }
                    let first = f.first;
                    f.first = true;
                    f.pick(id("device", n), tr("    Устройство", "    Device"), "", &options, &mut track.device);
                    f.first = first;
                }
            }
        }
        if let Some(n) = gone {
            s.c.audio.tracks.remove(n);
            self.previous_sound = None;
        }
        let b = f.row(
            tr("Звук отдельной программы", "Sound of one program"),
            tr("Например, музыка из Spotify своей дорожкой.", "Music from Spotify on a track of its own, for example."),
            150.0,
        );
        if f.ui.button_on(id("add app", 0), b, tr("Добавить", "Add"), Some('\u{E710}'), Kind::Plain, s.c.audio.tracks.len() < 8) {
            self.programs = programs();
            f.ui.open_menu(id("apps", 0), b, self.programs.clone(), usize::MAX);
        }
        if let Some(n) = f.ui.chosen(id("apps", 0))
            && let Some(name) = self.programs.get(n)
            && !s.c.audio.tracks.iter().any(|t| t.app == *name)
        {
            self.previous_sound = None;
            s.c.audio.tracks.push(Track { source: Source::App, app: name.clone(), ..Default::default() });
        }

        f.heading(tr("Дорожки", "Tracks"));
        let a = &mut s.c.audio;
        f.toggle(
            id("separate", 0),
            tr("Раздельные дорожки", "Separate tracks"),
            tr(
                "Первой идёт общая дорожка, затем каждый источник отдельно. Громкость можно изменить при монтаже.",
                "The mix plays first. Each source also gets its own track for editing.",
            ),
            &mut a.separate,
        );
        f.toggle(
            id("gate", 0),
            tr("Убирать тихий шум микрофона", "Leave out quiet microphone noise"),
            tr("Уменьшает фоновый шум в паузах между фразами.", "Reduces background noise between phrases."),
            &mut a.mic_gate,
        );
        if !f.more(Section::Sound, tr("Кодек, битрейт и отдельные аудиофайлы", "Codec, bitrate and audio files"), &mut self.details)
        {
            return;
        }
        if a.separate && several {
            f.toggle(
                id("sound files", 0),
                tr("Сохранять аудиофайлы", "Save extra audio files"),
                tr("Дополнительная копия каждой дорожки рядом с видео.", "Write each track to a separate file next to the video."),
                &mut a.files,
            );
        }
        let codecs = named(&[
            (SoundCodec::Aac, "AAC"),
            (SoundCodec::Flac, tr("FLAC, без потерь", "FLAC, lossless")),
            (SoundCodec::Pcm, tr("WAV, без сжатия", "WAV, not compressed")),
        ]);
        f.pick(id("sound codec", 0), tr("Формат звука", "Sound format"), "", &codecs, &mut a.codec);
        if a.codec == SoundCodec::Aac {
            let rates: Vec<(u32, String)> = [96, 128, 160, 192, 256, 320].into_iter().map(|n| (n, format!("{n} {}", tr("кбит/с", "kbit/s")))).collect();
            f.pick(id("kbps", 0), tr("Качество звука", "Sound quality"), "", &rates, &mut a.kbps);
        }
    }
}

fn state_text(t: &Track, r: Option<InputReading>, system: bool, separate: bool, window: bool) -> &'static str {
    if t.source == Source::Window && !window {
        return tr("Сначала выберите окно как источник видео.", "Select a window as the video source first.");
    }
    if let Some(reading) = r {
        match reading.state {
            InputState::Opening => return tr("Подключаем…", "Connecting…"),
            InputState::Waiting => return tr("Ждём источник", "Waiting for source"),
            InputState::Muted => return tr("Звук выключен", "Muted"),
            InputState::Unavailable => return tr("Недоступно. Проверьте устройство или версию Windows.", "Unavailable. Check your device or Windows version."),
            InputState::Listening if !reading.in_mix && !system => return tr("Уже есть в общем звуке", "Already in the mix"),
            _ => {}
        }
    }
    if system && !matches!(t.source, Source::System | Source::Mic) {
        if separate {
            tr("Громкость отдельной дорожки", "Independent track level")
        } else {
            tr("Уже входит в звук ПК. Включите раздельные дорожки для регулировки.", "Included in PC audio. Enable separate tracks for level control.")
        }
    } else {
        ""
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    System,
    Game,
    GameChat,
    Window,
    Quiet,
    Custom,
}

impl Mode {
    fn wanted(self, kind: Source) -> bool {
        match self {
            Self::System => kind == Source::System,
            Self::Game => kind == Source::Game,
            Self::GameChat => matches!(kind, Source::Game | Source::Chat),
            Self::Window => kind == Source::Window,
            Self::Quiet | Self::Custom => false,
        }
    }
    fn current(a: &Audio) -> Self {
        let kinds = [Self::System, Self::Game, Self::GameChat, Self::Window, Self::Quiet];
        kinds
            .into_iter()
            .find(|m| Source::ALL.iter().copied().filter(|s| *s != Source::Mic).all(|s| a.tracks.iter().any(|t| t.on && t.source == s) == m.wanted(s)))
            .unwrap_or(Self::Custom)
    }
    fn apply(self, a: &mut Audio) -> bool {
        if self == Self::Custom {
            return false;
        }
        if self == Self::Window && !a.tracks.iter().any(|t| t.source == Source::Window) {
            if a.tracks.len() >= 8 {
                return false;
            }
            a.tracks.push(Track { source: Source::Window, ..Default::default() });
        }
        for t in &mut a.tracks {
            if t.source != Source::Mic {
                t.on = self.wanted(t.source);
            }
        }
        true
    }
}

impl Settings {
    fn preset(&mut self, f: &mut Form, s: &mut Shared) {
        let a = &mut s.c.audio;
        let mut mode = Mode::current(a);
        let mut options = named(&[
            (Mode::System, tr("Весь звук ПК", "PC audio")),
            (Mode::Game, tr("Только игра", "Game only")),
            (Mode::GameChat, tr("Игра и чат", "Game and chat")),
            (Mode::Quiet, tr("Не записывать звук ПК", "No PC audio")),
        ]);
        if matches!(s.c.video.target, Target::Window(_)) || mode == Mode::Window {
            options.insert(0, (Mode::Window, tr("Приложение окна", "Window application").into()));
        }
        if mode == Mode::Custom {
            options.push((Mode::Custom, tr("Свой набор", "Custom sources").into()));
        }
        if f.pick(
            id("sound mode", 0),
            tr("Что слышно в видео", "Sound in the video"),
            tr("Микрофон включается отдельно.", "The microphone has its own switch."),
            &options,
            &mut mode,
        ) && mode != Mode::current(a)
        {
            let before = a.tracks.clone();
            if mode.apply(a) {
                self.previous_sound = Some(before);
            } else {
                s.complain(tr("Уже выбрано 8 источников. Уберите одну из программ.", "All eight source slots are in use. Remove one app first."));
            }
        }
        if self.previous_sound.is_some() {
            let label = tr("Вернуть прежний набор", "Undo source preset");
            if f.ui.link(id("sound preset undo", 0), f.x, f.y + 2., label) {
                let tracks = &mut s.c.audio.tracks;
                let old = self.previous_sound.take().unwrap();
                // Preserve independent microphone edits, device choices and levels.
                tracks.retain_mut(|t| {
                    if t.source == Source::Mic {
                        return true;
                    }
                    if let Some(prior) = old.iter().find(|p| p.source == t.source && p.app == t.app) {
                        t.on = prior.on;
                        true
                    } else {
                        t.source != Source::Window
                    }
                });
            }
            f.y += 32.;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn window_audio_never_enables_the_mic_or_substitutes_all_desktop_audio() {
        let mut a = Audio::default();
        assert_eq!(Mode::current(&a), Mode::System);
        a.tracks[1].volume = 115;
        let mic = a.tracks[1].clone();
        for mode in [Mode::Game, Mode::Window, Mode::GameChat, Mode::Quiet, Mode::Window] {
            assert!(mode.apply(&mut a));
            assert_eq!(Mode::current(&a), mode);
            assert_eq!(a.tracks[1], mic);
        }
        assert_eq!(a.tracks.iter().filter(|t| t.on).count(), 1);
        assert_eq!(a.tracks.last().unwrap().source, Source::Window);
        assert!(!state_text(a.tracks.last().unwrap(), None, false, true, false).is_empty());
        a.tracks[1].on = true;
        assert!(Mode::System.apply(&mut a));
        assert!(a.tracks[1].on);
        assert_eq!(a.tracks[1].volume, 115);
    }

    #[test]
    fn full_source_list_is_not_overwritten_by_a_preset() {
        let mut a = Audio::default();
        for n in 0..4 {
            a.tracks.push(Track { source: Source::App, app: format!("demo{n}.exe"), ..Default::default() });
        }
        let original = a.clone();
        assert_eq!(Mode::current(&a), Mode::Custom);
        assert!(!Mode::Window.apply(&mut a));
        assert_eq!(a, original);
    }
}
