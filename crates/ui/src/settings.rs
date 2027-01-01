//! Every setting, with what it means in gigabytes and megabits right next to it.

mod navigation;
mod profiles;

use crate::app::{Dialog, Go, Shared};
use crate::canvas::*;
use crate::clips;
use crate::home::codec_name;
use crate::link::Outcome;
use crate::ui::*;
use replay_core::config::*;
use replay_core::ipc::{Command, Devices, Status};
use replay_core::{i18n, paths, tr};
use std::path::PathBuf;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Section {
    #[default]
    Video,
    Replay,
    Sound,
    Shots,
    Files,
    Keys,
    Games,
    General,
    Help,
}

#[derive(Default)]
pub struct Settings {
    pub section: Section,
    heights: [f32; 9],
    details: [bool; 9],
    query: String,
    seek: Option<Id>,
    previous_profile: Option<Video>,
    free: Option<(PathBuf, std::time::Instant, Option<u64>)>,
    waiting: Option<Action>,
    /// Programs that could get a sound track.
    programs: Vec<String>,
    estimate: Option<(Video, (u32, u32), (u32, u32), i64)>,
}

/// Lines of settings below each other: what it is on the left, what it is set to on the right.
pub struct Form<'u, 'c> {
    ui: &'u mut Ui<'c>,
    x: f32,
    y: f32,
    w: f32,
    first: bool,
    seek: Option<Id>,
    at: Option<f32>,
    title: bool,
}

const WIDE: f32 = 250.0;

impl<'u, 'c> Form<'u, 'c> {
    pub fn new(ui: &'u mut Ui<'c>, x: f32, y: f32, w: f32) -> Self {
        Form { ui, x, y, w, first: true, seek: None, at: None, title: true }
    }

    pub fn heading(&mut self, text: &str) {
        if !self.first {
            self.y += 22.0;
        }
        let title = std::mem::take(&mut self.title);
        let height = if title { 36. } else { 30. };
        self.ui.text(rect(self.x, self.y, self.w, height), text, if title { Style::Title } else { Style::Heading }, self.ui.t.text);
        self.y += height + 8.;
        self.first = true;
    }

    fn mark(&mut self, key: Id) {
        if self.seek == Some(key) {
            self.at = Some(self.y);
            self.ui.c.fill(rect(self.x - 8., self.y, self.w + 16., 48.), 6., self.ui.t.accent.fade(0.09));
        }
    }

    fn more(&mut self, section: Section, summary: &str, details: &mut [bool; 9]) -> bool {
        let open = &mut details[section as usize];
        self.y += 16.;
        let line = rect(self.x - 6., self.y, self.w + 12., 58.);
        let touch = self.ui.control(id("show details", section as usize), line);
        let t = self.ui.t;
        self.ui.c.fill(line, 8., if touch.hot { t.raised } else { t.panel });
        if touch.focused {
            self.ui.c.stroke(line, 8., 1., t.accent);
        }
        self.ui.c.icon(rect(line.x + 12., line.y, 20., line.h), if *open { '\u{e70e}' } else { '\u{e70d}' }, Style::IconSmall, t.muted);
        self.ui.text(rect(line.x + 44., line.y + 8., line.w - 52., 22.), tr("Дополнительно", "Advanced"), Style::Strong, t.text);
        self.ui.text(rect(line.x + 44., line.y + 30., line.w - 52., 19.), summary, Style::Small, t.muted);
        if touch.clicked {
            *open = !*open;
            self.ui.s.again = true;
        }
        self.y += 66.;
        self.first = true;
        *open
    }

    /// Writes the left side and returns the box for the right one.
    fn row(&mut self, label: &str, note: &str, wide: f32) -> Rect {
        let t = self.ui.t;
        if !self.first {
            self.ui.c.hair(self.x, self.y, self.w, 0.0, t.line);
        }
        self.first = false;
        let wide = wide.min(self.w * 0.60);
        let text = (self.w - wide - 22.0).max(92.);
        let label_height = self.ui.c.height(label, Style::Body, text);
        let note_height = if note.is_empty() { 0.0 } else { self.ui.c.height(note, Style::Small, text) + 2. };
        let h = (label_height + note_height + 19.).max(50.);
        let top = self.y + (h - label_height - note_height) / 2.;
        self.ui.c.paragraph(self.x, top, text, label, Style::Body, t.text);
        if !note.is_empty() {
            self.ui.c.paragraph(self.x, top + label_height + 2., text, note, Style::Small, t.muted);
        }
        let b = rect(self.x + self.w - wide, self.y + (h - 34.0) / 2.0, wide, 34.0);
        self.y += h;
        b
    }

    pub fn toggle(&mut self, id: Id, label: &str, note: &str, on: &mut bool) -> bool {
        self.mark(id);
        let b = self.row(label, note, 60.0);
        self.ui.toggle(id, b, on)
    }

    pub fn pick<T: PartialEq + Clone>(&mut self, id: Id, label: &str, note: &str, options: &[(T, String)], value: &mut T) -> bool {
        self.mark(id);
        let b = self.row(label, note, WIDE);
        let names: Vec<String> = options.iter().map(|o| o.1.clone()).collect();
        let current = options.iter().position(|o| o.0 == *value).unwrap_or(usize::MAX);
        match self.ui.dropdown(id, b, &names, current) {
            Some(n) => {
                *value = options[n].0.clone();
                true
            }
            None => false,
        }
    }

    fn slide(&mut self, id: Id, label: &str, note: &str, value: &mut u32, low: u32, high: u32, step: u32, name: impl Fn(u32) -> String) {
        self.mark(id);
        let b = self.row(label, note, WIDE);
        let text = name(*value);
        let mut v = *value as f32;
        if self.ui.slider(id, rect(b.x, b.y, b.w - 64.0, b.h), &mut v, low as f32, high as f32) {
            *value = ((v / step as f32).round() as u32 * step).clamp(low, high);
        }
        self.ui.c.text(rect(b.right() - 60.0, b.y, 60.0, b.h), &text, Style::Strong, self.ui.t.text, Align::Right);
    }

    /// A plain remark over the whole width.
    fn remark(&mut self, text: &str, c: Colour) {
        self.y += 4.0;
        self.y += self.ui.c.paragraph(self.x, self.y, self.w, text, Style::Small, c) + 12.0;
    }

    pub fn button(&mut self, id: Id, label: &str, note: &str, button: &str) -> bool {
        self.mark(id);
        let w = self.ui.button_width(button, None).max(120.0);
        let b = self.row(label, note, w);
        self.ui.button(id, b, button, None, Kind::Plain)
    }
}

pub fn lengths() -> Vec<(u32, String)> {
    [15, 30, 60, 120, 180, 300, 600, 900, 1200, 1800, 3600, 2 * 3600, 4 * 3600, 8 * 3600, 12 * 3600, 24 * 3600]
        .into_iter()
        .map(|s| (s, i18n::duration(s as u64)))
        .collect()
}

fn named<T: Copy>(list: &[(T, &str)]) -> Vec<(T, String)> {
    list.iter().map(|(v, n)| (*v, n.to_string())).collect()
}

pub fn action_name(a: Action) -> &'static str {
    match a {
        Action::Save => tr("Сохранить повтор", "Save the replay"),
        Action::SaveShort => tr("Сохранить короткий повтор", "Save a short replay"),
        Action::Record => tr("Начать или остановить запись", "Start or stop recording"),
        Action::Pause => tr("Пауза записи", "Pause the recording"),
        Action::Replay => tr("Включить или выключить повтор", "Turn replay on or off"),
        Action::Marker => tr("Поставить метку", "Set a marker"),
        Action::Shot => tr("Скриншот", "Screenshot"),
        Action::ShotRegion => tr("Выделить область", "Capture region"),
        Action::ShotWindow => tr("Снимок активного окна", "Active window"),
        Action::ShotAll => tr("Снимок всех мониторов", "All monitors"),
        Action::ShotRepeat => tr("Повторить последнюю область", "Repeat last region"),
        Action::ShotMarkup => tr("Область с разметкой", "Capture and annotate"),
        Action::ShotPin => tr("Закрепить область поверх окон", "Pin region on top"),
        Action::ShotText => tr("Текст с экрана", "Read text on screen"),
        Action::ShotScroll => tr("Снимок с прокруткой", "Scrolling capture"),
        Action::ShotTimer => tr("Снимок экрана через 3 секунды", "Screen capture after 3 seconds"),
        Action::Mic => tr("Выключить микрофон", "Mute the microphone"),
        Action::Share => tr("Последний клип для Discord", "Last clip for Discord"),
        Action::Open => tr("Открыть окно RePlay", "Open the window of RePlay"),
    }
}

impl Settings {
    pub fn is_waiting_for_key(&self) -> bool {
        self.waiting.is_some()
    }

    pub fn page(&mut self, ui: &mut Ui, s: &mut Shared, r: Rect) {
        let t = ui.t;
        let mut area = r;
        let side = area.take_left(212.0);
        ui.c.hair(side.right(), side.y, 0.0, side.h, t.line);
        self.sidebar(ui, s, side);
        if !self.query.trim().is_empty() {
            self.results(ui, area);
            return;
        }
        let n = self.section as usize;
        let margin = if area.w < 680. { 22. } else { 36. };
        let w = (area.w - margin * 2.).min(806.0);
        let moved = ui.begin_scroll(id("settings", n), area, self.heights[n]);
        let mut f = Form::new(ui, area.x + margin, area.y + 22.0 - moved, w);
        f.seek = self.seek.take();
        let begin = f.y;
        if s.status.as_ref().is_some_and(|x| x.recording) && matches!(self.section, Section::Video | Section::Sound) {
            let msg = if s.status.as_ref().is_some_and(|x| x.pending_settings) {
                tr(
                    "Изменения ждут окончания записи. Громкость и отключение источников работают сразу.",
                    "Pending changes apply after recording. Volume and muting take effect immediately.",
                )
            } else {
                tr(
                    "Идёт запись. Новый формат видео и дополнительные дорожки применятся после остановки.",
                    "Recording in progress. Changes to video format or track layout apply after you stop.",
                )
            };
            f.remark(msg, t.accent_text);
        }
        let devices = s.link.seen.lock().unwrap().devices.clone();
        match self.section {
            Section::Video => self.video(&mut f, s, devices.as_ref()),
            Section::Replay => self.replay(&mut f, s),
            Section::Sound => self.sound(&mut f, s, devices.as_ref()),
            Section::Keys => self.keys(&mut f, s),
            Section::Files => self.files(&mut f, s),
            Section::Shots => self.shots(&mut f, s),
            Section::Games => games(&mut f, s),
            Section::General => general(&mut f, s),
            Section::Help => help(&mut f, s, devices.as_ref()),
        }
        let height = f.y - begin + 36.0;
        if f.seek.is_some() {
            let offset = f.at.unwrap_or(begin) - begin;
            ui.scroll_to(id("settings", n), if offset + 100. < area.h { 0. } else { (offset - 100.).max(0.) });
            ui.s.again = true;
        }
        if (height - self.heights[n]).abs() > 0.5 {
            self.heights[n] = height;
            ui.s.again = true;
        }
        ui.end_scroll();
    }

    pub(crate) fn stop_waiting(&mut self, s: &Shared) {
        if self.waiting.take().is_some() {
            s.link.tell(Command::Keys { on: true });
        }
    }

    /// The size of the video and its bits per second with these settings.
    fn estimate(&mut self, c: &Config, screen: (u32, u32)) -> ((u32, u32), i64) {
        if self.estimate.as_ref().is_none_or(|e| e.0 != c.video || e.1 != screen) {
            let (size, bits) = replay_engine::session::preview(c, screen);
            self.estimate = Some((c.video.clone(), screen, size, bits));
        }
        let e = self.estimate.as_ref().unwrap();
        (e.2, e.3)
    }

    fn available_space(&mut self, folder: &std::path::Path) -> Option<u64> {
        if self.free.as_ref().is_none_or(|(p, t, _)| p != folder || t.elapsed().as_secs() > 8) {
            self.free = Some((folder.to_path_buf(), std::time::Instant::now(), replay_engine::free_space(folder)));
        }
        self.free.as_ref().and_then(|e| e.2)
    }

    fn source_dimensions(s:&Shared, fallback:(u32,u32))->(u32,u32){
        match &s.c.video.target{
            Target::Region{crop,..} if crop.valid_for(crop.display)=>(crop.area.2,crop.area.3),
            Target::Window(_)|Target::Game=>s.status.as_ref().map(|st|st.source_size).filter(|p|p.0>0 && p.1>0).unwrap_or(fallback),
            _=>fallback
        }
    }

    fn video(&mut self, f: &mut Form, s: &mut Shared, devices: Option<&Devices>) {
        let screens = devices.map(|d| d.screens.clone()).unwrap_or_default();
        let main = screens
            .iter()
            .find(|x| s.c.video.target.screen()==Some(x.id.as_str()))
            .or_else(|| screens.iter().find(|x| x.main))
            .cloned()
            .unwrap_or_default();
        let screen=Self::source_dimensions(s,if main.width > 0 { (main.width, main.height) } else { (1920, 1080) });
        f.heading(tr("Запись видео", "Video recording"));
        self.profiles(f, &mut s.c.video, screen);
        let (size, bits) = self.estimate(&s.c, screen);
        let mut target=s.c.video.target.clone();
        let mut targets = vec![
            (Target::Auto, tr("Весь экран · авто", "Full screen · auto").to_string()),
            (Target::Game, tr("Только окно игры", "Only the window of the game").to_string()),
        ];
        for x in &screens {
            targets.push((Target::Screen(x.id.clone()), format!("{} {}×{}", x.name, x.width, x.height)));
        }
        if let Target::Screen(id) = &target
            && !screens.iter().any(|x| x.id == *id)
        {
            targets.push((target.clone(), tr("Отключённый экран", "A screen that is not connected").into()));
        }
        if matches!(target,Target::Window(_)|Target::Region{..}){targets.push((target.clone(),s.source_name(&target)));}
        let note = match target {
            Target::Window(_)=>tr("После закрытия окна выберите новое. Звук настраивается отдельно.","Choose another window if this one closes. Set audio separately."),
            Target::Region{..}=>tr("Попадёт всё видимое в рамке. Звук настраивается отдельно.","Includes everything visible in the rectangle. Set audio separately."),
            Target::Game => tr("Запись начнётся, когда RePlay обнаружит игру.", "Capture starts when RePlay detects a game."),
            Target::Auto => tr("Основной монитор или экран с активной игрой.", "The main display or the one running your game."),
            _ => "",
        };
        if f.pick(id("target", 0), tr("Источник", "Source"), note, &targets, &mut target) {
            s.switch_source(target);
        }
        let tip=if s.status.as_ref().is_some_and(|st|st.recording){
            tr("Источник можно сменить после остановки записи.","Finish this recording to change the source.")
        }else{tr("Обведите фрагмент экрана или нажмите на нужное окно.","Drag a rectangle on the screen or click a window.")};
        if f.button(id("select source",0),tr("Область или окно","Area or window"),tip,tr("Выбрать…","Choose…")){s.pick_source();}
        let v=&mut s.c.video;
        let custom = matches!(v.size, Size::Exact(..));
        let mut sizes = vec![(Size::Native, tr("Как на экране", "As on the screen").to_string())];
        for (h, name) in [(8640, "16K"), (4320, "8K"), (2160, "4K"), (1440, "1440p"), (1080, "1080p"), (720, "720p"), (480, "480p")] {
            if h <= screen.0.min(screen.1).max(2160) || v.size == Size::Height(h) {
                sizes.push((Size::Height(h), name.into()));
            }
        }
        let exact = if let Size::Exact(w, h) = v.size { Size::Exact(w, h) } else { Size::Exact(screen.0, screen.1) };
        sizes.push((exact, tr("Свой размер", "Another size").into()));
        let note = if size.0 > 8192 || size.1 > 8192 {
            tr("Если кодировщик не поддерживает размер, RePlay уменьшит разрешение.", "RePlay scales down if the encoder cannot handle this size.").to_string()
        } else {
            format!("{} × {} px", size.0, size.1)
        };
        f.pick(id("size", 0), tr("Разрешение", "Resolution"), &note, &sizes, &mut v.size);
        if custom && let Size::Exact(w, h) = &mut v.size {
            let b = f.row(tr("Ширина и высота", "Width and height"), "", WIDE);
            number(f.ui, id("exact", 0), rect(b.x, b.y, b.w / 2.0 - 12.0, b.h), w);
            f.ui.c.text(rect(b.x + b.w / 2.0 - 12.0, b.y, 24.0, b.h), "×", Style::Body, f.ui.t.muted, Align::Centre);
            number(f.ui, id("exact", 1), rect(b.x + b.w / 2.0 + 12.0, b.y, b.w / 2.0 - 12.0, b.h), h);
        }
        let mut rates: Vec<(u32, String)> =
            [15, 24, 25, 30, 50, 60, 75, 90, 100, 120, 144, 165, 180, 200, 240, 300, 320, 360, 480, 500].into_iter().map(|n| (n, n.to_string())).collect();
        if !rates.iter().any(|r| r.0 == v.fps) {
            rates.push((v.fps, v.fps.to_string()));
            rates.sort();
        }
        let note = if main.hz > 0 && v.fps > main.hz {
            format!("{} {} {}. {}", tr("Монитор", "Display"), main.hz, tr("Гц", "Hz"), tr("Часть кадров повторится.", "Some frames will repeat."))
        } else if main.hz > 0 {
            format!("{} {} {}", main.name, main.hz, tr("Гц", "Hz"))
        } else {
            String::new()
        };
        f.pick(id("fps", 0), tr("Кадров в секунду", "Frame rate"), &note, &rates, &mut v.fps);
        let gigabytes = bits as f64 / 8.0 * 3600.0;
        let qualities = named(&[
            (Quality::Light, tr("Лёгкое", "Light")),
            (Quality::Balanced, tr("Среднее", "Balanced")),
            (Quality::High, tr("Высокое", "High")),
            (Quality::Max, tr("Максимальное", "Best")),
            (Quality::Lossless, tr("Без потерь", "Lossless")),
            (Quality::Custom, tr("Свой битрейт", "My own bit rate")),
        ]);
        let note = format!(
            "{} {:.0} {}, {} {}",
            tr("Около", "About"),
            bits as f64 / 1e6,
            tr("Мбит/с", "Mbit/s"),
            i18n::bytes(gigabytes as u64),
            tr("за час", "an hour")
        );
        f.pick(id("quality", 0), tr("Качество", "Quality"), &note, &qualities, &mut v.quality);
        if v.quality == Quality::Custom {
            f.slide(id("mbps", 0), tr("Битрейт", "Bit rate"), "", &mut v.mbps, 5, 300, 5, |n| format!("{n} {}", tr("Мбит/с", "Mbit/s")));
        }
        let mut pointer = if v.guide { 2 } else { u8::from(v.cursor) };
        let choices = named(&[(0, tr("Скрыть", "Hide")), (1, tr("Показывать", "Show")), (2, tr("Отдельно для монтажа", "Editable pointer"))]);
        let help = if v.guide {
            tr(
                "Движения и клики сохраняются рядом с видео в .replay-cursor. В монтаже можно добавить плавное приближение.",
                "Positions and clicks stay in a local .replay-cursor file. Add smooth zooms in the editor.",
            )
        } else {
            tr("Выберите «Отдельно для монтажа» для автозума по кликам.", "Choose Editable pointer for automatic zooms on clicks.")
        };
        if f.pick(id("cursor", 0), tr("Курсор мыши", "Mouse pointer"), help, &choices, &mut pointer) {
            v.guide = pointer == 2;
            v.cursor = pointer != 0;
        }
        if !f.more(Section::Video, tr("Кодек, HDR, захват и нагрузка на видеокарту", "Codec, HDR, capture and GPU priority"), &mut self.details)
        {
            return;
        }
        let works: Vec<&str> = devices
            .map(|d| {
                d.encoders.iter().filter(|e| e.hardware).map(|e| codec_name(&e.name)).fold(Vec::new(), |mut l, n| {
                    if !l.contains(&n) {
                        l.push(n)
                    };
                    l
                })
            })
            .unwrap_or_default();
        let note = match devices {
            None => String::new(),
            Some(d) if !d.tested => format!("{}  ·  {}", d.card, tr("Проверка кодеков в разделе «Диагностика».","Check codecs in Diagnostics.")),
            Some(_) if works.is_empty() => {
                tr("Аппаратные кодировщики сейчас недоступны. Повторите проверку в диагностике.", "Hardware encoders unavailable. Retry the check in Diagnostics.").into()
            }
            Some(d) => format!("{}  ·  {}", d.card, works.join(", ")),
        };
        let codecs = named(&[
            (CodecWish::Auto, tr("Автоматически", "Automatic")),
            (CodecWish::H264, "H.264"),
            (CodecWish::Hevc, "HEVC (H.265)"),
            (CodecWish::Av1, "AV1"),
        ]);
        f.pick(id("codec", 0), tr("Кодек", "Codec"), &note, &codecs, &mut v.codec);
        f.toggle(
            id("ten", 0),
            tr("10 бит", "10 bit"),
            tr("Плавные переходы в небе и дыму. Нужен HEVC или AV1.", "Smooth gradients in skies and smoke. Needs HEVC or AV1."),
            &mut v.ten_bit,
        );
        if screens.iter().any(|x| x.hdr) || v.hdr == Hdr::Hdr10 {
            let kinds = named(&[(Hdr::ToSdr, tr("Преобразовать в SDR", "Convert to SDR")), (Hdr::Hdr10, tr("Сохранить HDR10", "Keep HDR10"))]);
            f.pick(id("hdr", 0), "HDR", tr("Для просмотра на обычных мониторах выберите SDR.", "Choose SDR for standard displays."), &kinds, &mut v.hdr);
        }

        let mut stretch = v.fit == Fit::Stretch;
        if f.toggle(
            id("stretch", 0),
            tr("Растянуть 4:3 на весь кадр", "Stretch 4:3 to the whole picture"),
            tr(
                "Для игр на растянутом разрешении. Иначе по бокам останутся полосы.",
                "For games at a stretched resolution. Otherwise there are bars at the sides.",
            ),
            &mut stretch,
        ) {
            v.fit = if stretch { Fit::Stretch } else { Fit::Keep };
        }
        if !v.guide {
            f.toggle(
                id("constant", 0),
                tr("Постоянная частота кадров", "Constant frame rate"),
                tr(
                    "Удобнее для видеоредакторов. Если выключить, в меню и загрузках файл станет меньше.",
                    "Editors like it better. Without it, menus and loading screens take less room.",
                ),
                &mut v.constant,
            );
        }
        let methods =
            named(&[(Method::Auto, tr("Автоматически", "Automatic")), (Method::Wgc, "Windows Capture · WGC"), (Method::Duplication, "Desktop Duplication · DXGI")]);
        f.pick(
            id("method", 0),
            tr("Способ захвата", "Capture method"),
            tr("Если курсор дёргается при записи экрана, выберите DXGI. Для окон используется WGC.", "If the desktop pointer stutters, try DXGI. Window capture uses WGC."),
            &methods,
            &mut v.method,
        );
        f.toggle(
            id("priority", 0),
            tr("Приоритет записи перед игрой", "Recording goes before the game"),
            tr(
                "Помогает, если видеокарта занята на 100% и клипы дёргаются. Игра может потерять несколько кадров.",
                "Helps when the graphics card is at 100% and clips stutter. The game may lose a few frames.",
            ),
            &mut v.priority,
        );
    }

    fn replay(&mut self, f: &mut Form, s: &mut Shared) {
        let devices = s.link.seen.lock().unwrap().devices.clone();
        let screen = devices
            .and_then(|d| {
                d.screens
                    .iter()
                    .find(|x| s.c.video.target.screen()==Some(x.id.as_str()))
                    .or_else(|| d.screens.iter().find(|x| x.main))
                    .map(|x| (x.width, x.height))
            })
            .unwrap_or((1920, 1080));
        let (_, bits) = self.estimate(&s.c, Self::source_dimensions(s,screen));
        let tracks = replay_engine::sound::titles(&s.c.audio).len() as i64;
        let bits = bits + tracks * s.c.audio.kbps as i64 * 1000;
        let plan = replay_engine::store::plan(&s.c, bits);
        let history=s.c.buffer_seconds();
        let need = (bits as f64 / 8.0 * history as f64) as u64;
        let key = s.key_of(Action::Save);
        let short_key = s.key_of(Action::SaveShort);
        let p = &mut s.c.replay;

        f.heading(tr("Мгновенный повтор", "Instant replay"));
        let explainer = if key.is_empty(){
            tr("Сохраните последние минуты кнопкой на главной странице или назначьте горячую клавишу.","Save recent moments from Home or assign a hotkey.").into()
        }else if i18n::is_russian() {
            format!("RePlay держит последние минуты во временном буфере. {key} сохранит их как видео в библиотеке.")
        } else {
            format!("RePlay keeps the latest moments in a rolling buffer. Press {key} to save a video to your library.")
        };
        f.remark(&explainer, f.ui.t.muted);
        let runs = named(&[
            (Run::Always, tr("Всегда", "Always")),
            (Run::InGame, tr("Только в играх", "Only in games")),
            (Run::Manual, tr("Включаю сам", "I turn it on")),
        ]);
        f.pick(id("run", 0), tr("Когда включать", "Start replay"), "", &runs, &mut p.run);
        let disk = matches!(plan.place, replay_core::ring::Place::Disk(_));
        let held = if disk { tr("на диске", "on the disk") } else { tr("в памяти", "in memory") };
        f.pick(
            id("length", 0),
            tr("Длина клипа", "Clip duration"),
            &format!("{} {} {held}", tr("Займёт около", "Takes about"), i18n::bytes(need)),
            &lengths(),
            &mut p.seconds,
        );
        if history > p.seconds {
            let duration=i18n::duration(history as u64);
            let note=if i18n::is_russian(){format!("Для хайлайтов или предзаписи требуется {duration} буфера. Объём рассчитан с этим запасом.")}else{format!("Highlights or pre-roll require {duration} of history. The estimate includes this extra time.")};
            f.remark(&note,f.ui.t.muted);
        }
        let free = if let replay_core::ring::Place::Disk(folder) = &plan.place { self.available_space(folder) } else { None };
        if let Some(free) = free
            && need + (2 << 30) > free
        {
            let text = format!(
                "{} {}. {}",
                tr("На диске свободно только", "The disk only has"),
                i18n::bytes(free),
                tr("Повтор будет короче: RePlay оставляет системе немного места.", "The replay will be shorter, because RePlay leaves some room for Windows.")
            );
            f.remark(&text, f.ui.t.red);
        }
        if plan.max_bytes > 0 && need > plan.max_bytes {
            let seconds = plan.max_bytes.saturating_mul(8) / (bits as u64).max(1);
            let note = format!("{} {}.", tr("С текущим лимитом поместится примерно", "The current limit holds roughly"), i18n::duration(seconds));
            f.remark(&note, f.ui.t.red);
        }
        if !f.more(Section::Replay, tr("Короткий повтор, предзапись, лимит временных файлов", "Short clips, pre-roll and temporary storage"), &mut self.details)
        {
            return;
        }
        let short = [5, 10, 15, 20, 30, 45, 60, 90, 120].map(|n| (n, i18n::duration(n as u64)));
        f.pick(id("short", 0), tr("Короткий повтор", "Short replay"), &short_key, &short, &mut p.short_seconds);
        let leads: Vec<(u32, String)> =
            [0, 5, 10, 30, 60, 120, 300].into_iter().map(|n| (n, if n == 0 { tr("Нет", "None").into() } else { i18n::duration(n as u64) })).collect();
        f.pick(
            id("lead", 0),
            tr("Предзапись", "Pre-roll"),
            tr("Обычная запись захватит и то, что было до нажатия клавиши.", "A recording also gets what was there before you pressed the key."),
            &leads,
            &mut p.lead_in,
        );

        f.heading(tr("Временный буфер", "Temporary buffer"));
        let keeps =
            named(&[(Keep::Auto, tr("Автоматически", "Automatic")), (Keep::Memory, tr("В памяти", "In memory")), (Keep::Disk, tr("На диске", "On a disk"))]);
        f.pick(
            id("keep", 0),
            tr("Хранить буфер", "Buffer location"),
            tr(
                "В режиме «Автоматически» длинные повторы переходят на диск. Папку готовых клипов можно выбрать в разделе «Сохранение».",
                "Automatic mode uses disk for longer replays. Set the destination for saved clips in Files.",
            ),
            &keeps,
            &mut p.keep,
        );
        if disk {
            let folder = p.folder.clone().unwrap_or_else(paths::buffer);
            let note = folder.to_string_lossy().into_owned();
            if f.button(id("buffer", 0), tr("Временные файлы", "Temporary files"), &note, tr("Изменить", "Change")) {
                choose_folder(s, folder, |s, f| s.c.replay.folder = Some(f));
            }
            let p = &mut s.c.replay;
            let limits: Vec<(u32, String)> = [0, 10, 25, 50, 100, 200, 500, 1000, 2000]
                .into_iter()
                .map(|n| (n, if n == 0 { tr("Без ограничения", "No limit").into() } else { i18n::bytes((n as u64) << 30) }))
                .collect();
            f.pick(id("limit", 0), tr("Лимит на диске", "Disk limit"), "", &limits, &mut p.limit_gb);
        }
    }

    fn sound(&mut self, f: &mut Form, s: &mut Shared, devices: Option<&Devices>) {
        let status = s.status.clone().unwrap_or_default();
        f.heading(tr("Источники звука", "Audio sources"));
        let label=if s.scanning_devices {tr("Обновление…","Refreshing…")}else{tr("Обновить устройства","Refresh devices")};
        let bw=f.ui.button_width(label,None);
        if f.ui.button_on(id("sound list",0),rect(f.x+f.w-bw,f.y-45.,bw,32.),label,None,Kind::Ghost,!s.scanning_devices){
            s.devices(false);
        }
        let several = s.c.audio.tracks.iter().filter(|t| t.on).count() > 1;
        let mut gone = None;
        for (n, track) in s.c.audio.tracks.iter_mut().enumerate() {
            let (name, note) = match track.source {
                Source::System => (tr("Весь звук компьютера", "Everything the PC plays").to_string(), String::new()),
                Source::Mic => (tr("Микрофон", "Microphone").into(), String::new()),
                Source::Game => (tr("Только игра", "Only the game").into(), tr("Отдельно от музыки и чата.", "Apart from music and chats.").into()),
                Source::Chat => (tr("Голосовой чат", "Voice chat").into(), "Discord, TeamSpeak, Telegram".into()),
                Source::App => (track.app.clone(), String::new()),
            };
            f.mark(id("track on", n));
            let b = f.row(&name, &note, 320.0);
            let mut line = b;
            f.ui.toggle(id("track on", n), line.take_right(44.0), &mut track.on);
            if track.source == Source::App {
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
                let level = match track.source {
                    Source::System => status.sound_level,
                    Source::Mic => status.mic_level,
                    _ => 0.0,
                };
                if matches!(track.source, Source::System | Source::Mic) {
                    let m = rect(b.x, b.y + b.h / 2.0 - 2.0, 34.0, 4.0);
                    f.ui.c.fill(m, 2.0, f.ui.t.hover);
                    let p = f.ui.ease(id("level", n), level.min(1.0).sqrt());
                    f.ui.c.fill(rect(m.x, m.y, m.w * p, m.h), 2.0, if level > 0.98 { f.ui.t.red } else { f.ui.t.green });
                }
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
            tr("Клавиатура и вентилятор не слышны, пока вы молчите.", "Keyboard and fan are not heard while you are silent."),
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

    fn keys(&mut self, f: &mut Form, s: &mut Shared) {
        f.heading(tr("Клавиши", "Hotkeys"));
        let busy = s.status.as_ref().map(|x| x.busy_keys.clone()).unwrap_or_default();
        if let Some(a) = self.waiting {
            self.press(f.ui, s, a);
        }
        for (n, a) in Action::ALL.iter().enumerate() {
            let key = s.c.keys.get(a).copied().flatten();
            let taken = key.is_some() && busy.contains(a) && self.waiting.is_none();
            let note = if taken {
                tr("Эту клавишу держит другая программа. Выберите другую.", "Another program holds this key. Choose another one.")
            } else {
                ""
            };
            f.mark(id("key", n));
            let b = f.row(action_name(*a), note, WIDE);
            let t = f.ui.t;
            let waits = self.waiting == Some(*a);
            let mut line = b;
            let clear = line.take_right(34.0);
            let touch = f.ui.touch(id("key", n), line);
            let h = f.ui.ease(id("key", n), if touch.hot { 1.0 } else { 0.0 });
            f.ui.c.fill(line, 6.0, t.raised.mix(t.hover, h));
            if waits || taken {
                f.ui.c.stroke(line, 6.0, 1.5, if waits { t.accent } else { t.red });
            }
            let text = if waits {
                tr("Нажмите клавиши", "Press the keys").to_string()
            } else {
                key.map_or(tr("Не назначена", "None").into(), key_name)
            };
            f.ui.c.text(
                line,
                &text,
                if key.is_some() && !waits { Style::Strong } else { Style::Body },
                if key.is_some() && !waits { t.text } else { t.muted },
                Align::Centre,
            );
            if touch.hot {
                f.ui.s.pointer = Pointer::Hand;
            }
            if touch.clicked {
                if waits {
                    self.stop_waiting(s);
                } else {
                    // Otherwise the recorder would act instead.
                    s.link.tell(Command::Keys { on: false });
                    self.waiting = Some(*a);
                }
            }
            if key.is_some()
                && f.ui.icon_button(id("key clear", n), rect(clear.x + 4.0, clear.y + 2.0, 30.0, 30.0), '\u{E711}', tr("Убрать клавишу", "Remove the key"))
            {
                s.c.keys.insert(*a, None);
            }
        }
        f.y += 14.0;
        let same = Action::ALL.iter().all(|a| s.c.keys.get(a).copied().flatten() == a.default_key());
        if !same {
            let label = tr("Вернуть начальные", "Back to the first ones");
            let w = f.ui.button_width(label, None);
            if f.ui.button(id("keys reset", 0), rect(f.x, f.y, w, 34.0), label, None, Kind::Plain) {
                s.c.keys = Action::ALL.iter().map(|a| (*a, a.default_key())).collect();
            }
            f.y += 44.0;
        }
        f.remark(tr("Клавиши работают в любой игре. Esc отменяет выбор.", "The keys work in every game. Esc cancels."), f.ui.t.muted);
    }

    fn press(&mut self, ui: &mut Ui, s: &mut Shared, a: Action) {
        let down = |k: VIRTUAL_KEY| unsafe { GetAsyncKeyState(k.0 as i32) } < 0;
        for (code, _, _) in ui.i.keys.clone() {
            let k = VIRTUAL_KEY(code);
            if matches!(
                k,
                VK_SHIFT | VK_CONTROL | VK_MENU | VK_LWIN | VK_RWIN | VK_LSHIFT | VK_RSHIFT | VK_LCONTROL | VK_RCONTROL | VK_LMENU | VK_RMENU | VK_CAPITAL
            ) {
                continue;
            }
            let mut mods = 0;
            for (on, bit) in [(down(VK_MENU), ALT), (down(VK_CONTROL), CTRL), (down(VK_SHIFT), SHIFT), (down(VK_LWIN) || down(VK_RWIN), WIN)] {
                mods |= if on { bit } else { 0 };
            }
            if k == VK_ESCAPE && mods == 0 {
                self.stop_waiting(s);
                return;
            }
            // A letter alone would be lost for writing.
            let typed = matches!(code, 0x30..=0x39 | 0x41..=0x5A | 0xBA..=0xDF)
                || matches!(k, VK_SPACE | VK_RETURN | VK_BACK | VK_TAB | VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN);
            if typed && mods & !SHIFT == 0 {
                s.complain(tr("Добавьте Ctrl или Alt, иначе клавиша перестанет печатать", "Add Ctrl or Alt, or else the key can't be typed any more"));
                return;
            }
            let key = Key { mods, code: code as u32 };
            for (other, k) in s.c.keys.iter_mut() {
                if *other != a && *k == Some(key) {
                    *k = None;
                }
            }
            s.c.keys.insert(a, Some(key));
            self.stop_waiting(s);
            return;
        }
    }
}

fn number(ui: &mut Ui, n: Id, r: Rect, value: &mut u32) {
    let mut text = value.to_string();
    if ui.field(n, r, &mut text, "") {
        let digits: String = text.chars().filter(char::is_ascii_digit).take(5).collect();
        *value = digits.parse().unwrap_or(0);
    }
}

/// Programs of the user that run now, without the parts of Windows.
fn programs() -> Vec<String> {
    let windows = std::env::var("SystemRoot").unwrap_or_default().to_lowercase();
    let mut list: Vec<String> = replay_engine::game::programs()
        .into_iter()
        .filter(|p| replay_engine::game::path_of(p.0).is_some_and(|f| !f.to_string_lossy().to_lowercase().starts_with(&windows)))
        .map(|p| p.2)
        .filter(|n| n != "replay.exe")
        .collect();
    list.sort();
    list.dedup();
    list
}

/// Asks for a folder in the dialog of Windows.
pub fn choose_folder(s: &Shared, now: PathBuf, then: impl FnOnce(&mut Shared, PathBuf) + Send + 'static) {
    let owner = s.waker;
    s.aside(
        move || pick_path(owner.handle(), &now, true, &[]),
        move |s, p| {
            if let Some(p) = p {
                then(s, p);
            }
        },
    );
}

/// The same on a thread of its own, for windows without Shared.
pub fn choose(owner: crate::window::Waker, now: &std::path::Path) -> Option<PathBuf> {
    let _com = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED) };
    // The dialog can't begin in a folder that does not exist yet.
    let there = now.ancestors().find(|p| p.exists()).unwrap_or(now);
    pick_path(owner.handle(), there, true, &[])
}

pub fn pick_path(owner: windows::Win32::Foundation::HWND, now: &std::path::Path, folder: bool, kinds: &[(&str, &str)]) -> Option<PathBuf> {
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::*;
    use windows::core::{HSTRING, PCWSTR};
    unsafe {
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let extra = if folder { FOS_PICKFOLDERS } else { FOS_FILEMUSTEXIST };
        d.SetOptions(d.GetOptions().ok()? | extra | FOS_FORCEFILESYSTEM).ok()?;
        let names: Vec<(HSTRING, HSTRING)> = kinds.iter().map(|k| (k.0.into(), k.1.into())).collect();
        let filters: Vec<COMDLG_FILTERSPEC> =
            names.iter().map(|n| COMDLG_FILTERSPEC { pszName: PCWSTR(n.0.as_ptr()), pszSpec: PCWSTR(n.1.as_ptr()) }).collect();
        if !filters.is_empty() {
            d.SetFileTypes(&filters).ok()?;
        }
        if let Ok(i) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(now), None) {
            let _ = d.SetFolder(&i);
        }
        d.Show(Some(owner)).ok()?;
        let name = d.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = name.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(name.0 as _));
        path
    }
}

impl Settings {
    fn files(&mut self, f: &mut Form, s: &mut Shared) {
        f.heading(tr("Сохранение", "Files"));
        let folder = s.c.output.folder.clone();
        let free = self.available_space(&folder).map(|b| format!(" · {} {}", tr("свободно", "free"), i18n::bytes(b))).unwrap_or_default();
        if f.button(id("folder", 0), tr("Папка библиотеки", "Library folder"), &format!("{}{free}", folder.display()), tr("Изменить", "Change"))
        {
            choose_folder(s, folder.clone(), |s, path| s.c.output.folder = path);
        }
        if f.button(
            id("open library folder", 0),
            tr("Записи, клипы и скриншоты", "Recordings, clips and screenshots"),
            tr("Изменение папки не переносит старые файлы.", "Changing this folder leaves existing files in place."),
            tr("Открыть папку", "Open folder"),
        ) {
            if let Err(e) = std::fs::create_dir_all(&folder) { s.complain(e.to_string()) } else { clips::launch(&folder) }
        }
        let o = &mut s.c.output;
        f.toggle(
            id("by game", 0),
            tr("По папке для каждой игры", "Group by game"),
            tr("Остальные записи попадут в папку рабочего стола.", "Other captures go in a Desktop subfolder."),
            &mut o.by_game,
        );
        let kinds = named(&[(Container::Mp4, "MP4"), (Container::Mkv, "MKV"), (Container::Mov, "MOV")]);
        f.pick(
            id("container", 0),
            tr("Формат видео", "Video format"),
            tr("MP4 подходит для большинства плееров и мессенджеров.", "MP4 works in most players and messaging apps."),
            &kinds,
            &mut o.container,
        );
        f.toggle(
            id("chapters", 0),
            tr("Сохранять метки как главы", "Save markers as chapters"),
            tr("В совместимых плеерах можно перейти к нужному моменту.", "Jump to a marker in compatible players."),
            &mut o.chapters,
        );
        if !f.more(Section::Files, tr("Копии для отправки", "Sharing copies"), &mut self.details) {
            return;
        }
        let c = &mut s.c.share;
        let mut limits: Vec<_> = [8, 10, 20, 25, 50, 100, 200, 500, 1000, 2000].into_iter().chain([c.limit_mb]).collect();
        limits.sort_unstable();
        limits.dedup();
        let limits: Vec<_> = limits.into_iter().map(|n| (n, format!("{n} {}", tr("МБ", "MB")))).collect();
        f.pick(
            id("share limit", 0),
            tr("Лимит размера копии", "Sharing size limit"),
            tr(
                "При отправке большой клип сжимается. Исходный файл остаётся без изменений.",
                "Larger clips are compressed for sharing. The original stays intact.",
            ),
            &limits,
            &mut c.limit_mb,
        );
    }

    fn shots(&mut self, f: &mut Form, s: &mut Shared) {
        f.heading(tr("Скриншоты", "Screenshots"));
        let p = &mut s.c.shots;
        let mut action = match (p.annotate, p.save, p.clipboard) {
            (true, _, _) => 1,
            (false, true, true) => 2,
            (false, false, true) => 3,
            _ => 0,
        };
        let choices = named(&[
            (0, tr("Сохранить в библиотеку", "Save to library")),
            (1, tr("Открыть в редакторе", "Review in editor")),
            (2, tr("Сохранить и скопировать", "Save and copy")),
            (3, tr("Только скопировать", "Copy only")),
        ]);
        if f.pick(
            id("shot action", 0),
            tr("После снимка", "After capture"),
            tr("Для снимка экрана, окна и области.", "For screens, windows and regions."),
            &choices,
            &mut action,
        ) {
            p.annotate = action == 1;
            p.clipboard = action >= 2;
            p.save = action != 3;
        }
        let formats = named(&[(ShotFormat::Png, tr("PNG · без потерь", "PNG · lossless")), (ShotFormat::Jpg, tr("JPG · компактный", "JPG · smaller files"))]);
        f.pick(
            id("shot format", 0),
            tr("Формат файла", "Image format"),
            tr("PNG сохраняет мелкий текст и детали интерфейса.", "Use PNG to keep small text and UI details sharp."),
            &formats,
            &mut p.format,
        );
        f.toggle(id("shot cursor", 0), tr("Показывать курсор", "Include mouse pointer"), "", &mut p.cursor);
        if action != 3 {
            f.toggle(
                id("shot directory", 0),
                tr("Отдельная папка Screenshots", "Use a Screenshots subfolder"),
                tr("Внутри папки библиотеки, без сортировки по играм.", "Inside the library, regardless of game."),
                &mut p.subfolder,
            );
            let location = if p.subfolder { s.c.output.folder.join("Screenshots") } else { s.c.output.folder.clone() };
            if f.button(id("open shots settings", 0), tr("Папка библиотеки", "Library folder"), &location.to_string_lossy(), tr("Изменить", "Change"))
            {
                s.go = Some(Go::Settings(Section::Files));
            }
        }
        f.heading(tr("Быстрые действия", "Quick actions"));
        f.remark(
            tr(
                "При выделении области нажмите E для разметки, P для закрепления, T для распознавания текста или W для снимка с прокруткой.",
                "While selecting a region, press E to annotate, P to pin, T for text recognition or W for a scrolling capture.",
            ),
            f.ui.t.muted,
        );
        if f.button(
            id("shot hotkeys", 0),
            tr("Комбинации клавиш", "Keyboard shortcuts"),
            tr("Назначьте клавиши для снимка окна, всех экранов или последней области.", "Set shortcuts for a window, all monitors or the last region."),
            tr("Настроить", "Configure"),
        ) {
            s.go = Some(Go::Settings(Section::Keys));
        }
    }
}

fn games(f: &mut Form, s: &mut Shared) {
    f.heading(tr("Игры", "Games"));
    f.remark(
        tr(
            "RePlay узнаёт о событиях через официальные интерфейсы самих игр и не трогает их память. Выключенная интеграция не запускается совсем.",
            "RePlay hears about events through the official interfaces of the games and never touches their memory. What is off does not run at all.",
        ),
        f.ui.t.muted,
    );
    f.first = true;
    let states = s.status.as_ref().map(|x| x.integrations.clone()).unwrap_or_default();
    let i = &mut s.c.integrations;
    let wants_token = i.api.token.is_empty();
    let list = [("cs2", "Counter-Strike 2", &mut i.cs2), ("dota2", "Dota 2", &mut i.dota2), ("lol", "League of Legends", &mut i.lol)];
    for (n, (key, name, h)) in list.into_iter().enumerate() {
        let state = states.iter().find(|x| x.0 == key).map(|x| x.1.as_str());
        let what = match key {
            "cs2" => tr("Серии убийств, эйсы, нож, «Зевс».", "Kill streaks, aces, knife and Zeus."),
            "dota2" => tr("Серии от Double Kill до Rampage, победы.", "Streaks from Double Kill to Rampage, victories."),
            _ => tr("Серии до Penta Kill, первая кровь, украденные бароны и драконы.", "Streaks up to Penta Kill, first blood, stolen barons and dragons."),
        };
        let note = if h.on { state.unwrap_or(what) } else { what };
        f.toggle(id("game on", n), name, note, &mut h.on);
        if !h.on {
            continue;
        }
        let kills: Vec<(u32, String)> =
            (1..=5).map(|k| (k, if k == 1 { tr("Каждое убийство", "Every kill").into() } else { format!("{} {k}", tr("Серия от", "Streaks from")) })).collect();
        f.first = true;
        f.pick(id("kills", n), tr("    Что сохранять", "    What to save"), "", &kills, &mut h.kills);
        f.first = true;
        let b = f.row(tr("    Секунд до и после", "    Seconds before and after"), "", WIDE);
        let half = b.w / 2.0 - 4.0;
        for (k, (value, low, high, r)) in
            [(&mut h.before, 2, 30, rect(b.x, b.y, half, b.h)), (&mut h.after, 1, 20, rect(b.x + half + 8.0, b.y, half, b.h))].into_iter().enumerate()
        {
            let mut v = *value as f32;
            if f.ui.slider(id("around", n * 2 + k), rect(r.x, r.y, r.w - 28.0, r.h), &mut v, low as f32, high as f32) {
                *value = v.round() as u32;
            }
            f.ui.c.text(rect(r.right() - 26.0, r.y, 26.0, r.h), &value.to_string(), Style::Strong, f.ui.t.text, Align::Right);
        }
        f.first = true;
        f.toggle(id("special", n), tr("    Особые моменты", "    Special moments"), "", &mut h.special);
        f.first = true;
        f.toggle(
            id("as clips", n),
            tr("    Сразу делать клип", "    Make a clip at once"),
            tr("    Иначе в повторе остаются только метки.", "    Otherwise only markers stay in the replay."),
            &mut h.save,
        );
        f.first = false;
    }
    f.toggle(
        id("reactions", 0),
        tr("Метка, когда вы кричите или смеётесь", "A marker when you shout or laugh"),
        tr(
            "Работает в любой игре, слушает только громкость микрофона. Нужен включённый микрофон.",
            "Works in every game and only listens to how loud the microphone is. The microphone has to be on.",
        ),
        &mut i.reactions,
    );

    f.heading(tr("Другие программы", "Other programs"));
    let h = &mut s.c.share;
    let right = replay_integrations::discord::webhook(&h.discord).is_some();
    let note = if right || h.discord.trim().is_empty() {
        tr(
            "Адрес вебхука канала: «Настройки канала», «Интеграции». Клип уходит, только когда вы сами его отправите.",
            "The webhook of a channel: «Edit channel», «Integrations». A clip is only sent when you send it.",
        )
    } else {
        tr("Это не адрес вебхука Discord.", "This is not the address of a Discord webhook.")
    };
    f.mark(id("webhook", 0));
    let b = f.row(tr("Канал Discord", "Discord channel"), note, 300.0);
    f.ui.field(id("webhook", 0), b, &mut h.discord, "https://discord.com/api/webhooks/…");
    let i = &mut s.c.integrations;
    let address = format!("http://127.0.0.1:{}/v1", i.api.port);
    f.toggle(
        id("api", 0),
        tr("Управление из других программ", "Control from other programs"),
        tr(
            "Для Stream Deck, скриптов и ботов. Слушает только этот ПК и пускает по ключу.",
            "For Stream Deck, scripts and bots. Only listens to this PC, and wants a key.",
        ),
        &mut i.api.on,
    );
    if i.api.on {
        f.first = true;
        let b = f.row(tr("    Порт", "    Port"), &format!("    {address}/save?seconds=30"), 110.0);
        let mut port = i.api.port as u32;
        number(f.ui, id("port", 0), b, &mut port);
        i.api.port = port.min(65535) as u16;
        f.first = true;
        let token = i.api.token.clone();
        let w = 230.0;
        let mut b = f.row(tr("    Ключ", "    Key"), &format!("    {}…", token.get(..6).unwrap_or("")), w);
        let fresh = tr("Новый", "New");
        let renew = f.ui.button(id("token new", 0), b.take_right(100.0), fresh, None, Kind::Ghost);
        b.take_right(8.0);
        if f.ui.button(id("token copy", 0), b, tr("Скопировать", "Copy"), Some('\u{E8C8}'), Kind::Plain) {
            let _ = replay_engine::picture::copy_text(&token);
            s.say(tr("Ключ скопирован", "The key was copied"));
        }
        if renew {
            s.c.integrations.api.token = replay_integrations::new_token();
        }
    }
    let i = &mut s.c.integrations;
    if wants_token && (i.cs2.on || i.dota2.on || i.api.on) {
        i.api.token = replay_integrations::new_token();
    }
}

fn general(f: &mut Form, s: &mut Shared) {
    f.heading("RePlay");
    let langs = named(&[(Lang::Auto, tr("Как в Windows", "As in Windows")), (Lang::Ru, "Русский"), (Lang::En, "English")]);
    if f.pick(id("lang", 0), tr("Язык", "Language"), "", &langs, &mut s.c.lang) {
        i18n::set(s.c.lang);
        f.ui.s.again = true;
    }
    let themes = named(&[
        (replay_core::config::Theme::System, tr("Как в Windows", "As in Windows")),
        (replay_core::config::Theme::Dark, tr("Тёмная", "Dark")),
        (replay_core::config::Theme::Light, tr("Светлая", "Light")),
    ]);
    f.pick(id("theme", 0), tr("Тема", "Theme"), "", &themes, &mut s.c.theme);
    f.toggle(
        id("autostart", 0),
        tr("Запускать вместе с Windows", "Start with Windows"),
        tr("В трее, без окна. Ждёт и почти ничего не тратит.", "In the tray, without a window. It waits and needs next to nothing."),
        &mut s.c.autostart,
    );
    f.toggle(id("drafts",0),tr("Черновики монтажа","Editor recovery"),tr("Сохранять правки и пути к файлам на этом ПК. Открыть черновики можно в разделе «Монтаж».","Store edits and file paths on this PC. Find drafts in the editor."),&mut s.c.remember_edits);
    if crate::updates::is_possible() {
        f.toggle(
            id("updates", 0),
            tr("Проверять обновления", "Look for updates"),
            tr("Раз в день, когда открыто это окно. О вас ничего не отправляется.", "Once a day, when this window is open. Nothing about you is sent."),
            &mut s.c.updates,
        );
    }

    f.heading(tr("Уведомления", "Messages"));
    let n = &mut s.c.notices;
    f.toggle(
        id("notices", 0),
        tr("Показывать поверх игры", "Show above the game"),
        tr("В запись они не попадают.", "They don't get into the video."),
        &mut n.show,
    );
    if n.show {
        let corners = named(&[
            (Corner::TopRight, tr("Справа сверху", "Top right")),
            (Corner::TopLeft, tr("Слева сверху", "Top left")),
            (Corner::BottomRight, tr("Справа снизу", "Bottom right")),
            (Corner::BottomLeft, tr("Слева снизу", "Bottom left")),
        ]);
        f.pick(id("corner", 0), tr("Угол", "Corner"), "", &corners, &mut n.corner);
    }
    f.slide(id("notice sound", 0), tr("Громкость сигналов", "Volume of the signals"), "", &mut n.sound, 0, 100, 5, |n| {
        if n == 0 { tr("Нет", "Off").into() } else { format!("{n} %") }
    });
}

fn help(f: &mut Form, s: &mut Shared, devices: Option<&Devices>) {
    let none = Status::default();
    let status = s.status.clone();
    let st = status.as_ref().unwrap_or(&none);
    f.heading(tr("Сейчас", "Now"));
    let fact = |f: &mut Form, name: &str, value: &str| {
        let b = f.row(name, "", 380.0);
        f.ui.c.text(b, value, Style::Body, f.ui.t.muted, Align::Right);
    };
    if status.is_none() {
        fact(f, tr("Рекордер", "Recorder"), tr("не запущен", "not running"));
    } else if st.width == 0 {
        fact(f, tr("Рекордер", "Recorder"), tr("работает и ждёт", "runs and waits"));
    } else {
        fact(
            f,
            tr("Кодировщик", "Encoder"),
            &format!("{} · {}", st.encoder, if st.hardware { tr("видеокарта", "graphics card") } else { tr("процессор", "CPU") }),
        );
        fact(f, tr("Захват", "Filming"), &format!("{} · {}×{}", st.source, st.width, st.height));
        fact(f, tr("Новых кадров в секунду", "New pictures per second"), &format!("{:.0} {} {}", st.fresh, tr("из", "of"), st.fps));
        if st.requested_fps>st.fps{
            fact(f,tr("Защита от перегрузки","Overload protection"),&format!("{} → {} FPS",st.requested_fps,st.fps));
        }
        fact(f,tr("Повторённых кадров","Repeated frames"),&st.repeated.to_string());
        fact(f, tr("Потеряно кадров", "Frames lost"), &format!("{} {} {}", st.lost, tr("из", "of"), st.total));
    }
    if let Some(d) = devices {
        fact(f, tr("Видеокарта", "Graphics card"), &d.card);
        let verify=if s.scanning_devices {tr("Проверяем…","Checking…")}else{tr("Проверить","Check")};
        if f.button(id("verify codecs",0),tr("Доступные кодировщики","Available encoders"),
            tr("Короткая проверка в 720p без записи экрана. Полный тест доступен ниже.","Short 720p check with no capture. A full test is available below."),verify)
           && !s.scanning_devices {
            s.devices(true);
        }
        for e in &d.encoders {
            let mut about = format!("{} · 1280 × 720", if e.hardware {tr("Видеокарта","GPU")}else{"CPU"});
            if e.ten_bit {
                about += tr(", 10 бит", ", 10 bit");
            }
            fact(f, &format!("    {}", e.name), &about);
        }
    }

    f.heading(tr("Другие программы записи", "Other capture apps"));
    let names = if s.rivals.is_empty() {
        tr("Другие программы не обнаружены", "No other recorder detected").to_string()
    } else {
        s.rivals.join(", ")
    };
    if f.button(
        id("rivals", 0),
        &names,
        tr("Если FPS снизился, проверьте, не включена ли запись в двух местах.", "If your frame rate drops, check for simultaneous recordings."),
        tr("Проверить", "Check again"),
    ) {
        s.aside(
            || (replay_engine::game::recorders(), replay_engine::game::has_nvidia_overlay()),
            |s, (r, n)| {
                s.rivals = r;
                s.nvidia = n;
            },
        );
    }
    if s.rivals.iter().any(|v| *v != "Xbox Game Bar")
        && f.button(
            id("close other", 0),
            tr("Закрыть другие рекордеры", "Close other recorders"),
            tr("Настройки Windows и Xbox останутся прежними.", "Windows and Xbox settings will stay unchanged."),
            tr("Выбрать…", "Review…"),
        )
    {
        let names = s.rivals.iter().copied().filter(|v| *v != "Xbox Game Bar").collect::<Vec<_>>();
        let apps = names.join(", ");
        s.dialog = Some(crate::app::Dialog::Ask {
            title: tr("Закрыть другие программы?", "Close other applications?").into(),
            text: if i18n::is_russian() {
                format!("Программы {apps} получат запрос на закрытие. Сначала сохраните открытые записи.")
            } else {
                format!("RePlay will ask {apps} to close. Save any open recordings first.")
            },
            danger: true,
            button: tr("Закрыть", "Close apps").into(),
            act: Some(Box::new(move |s| s.aside(move || replay_engine::game::close_recorders(&names), |s, _| s.rivals.clear()))),
        });
    }
    if s.nvidia {
        f.remark(
            tr(
                "Оверлей NVIDIA активен. Статус мгновенного повтора можно проверить через Alt+Z.",
                "The NVIDIA overlay is running. Press Alt+Z to check Instant Replay.",
            ),
            f.ui.t.muted,
        );
    }

    f.heading(tr("Если что-то не так", "If something is wrong"));
    if f.button(
        id("report", 0),
        tr("Отчёт для разработчика", "Report for the developer"),
        tr("Тест основного экрана и кодировщиков. На диске останется только текстовый отчёт.", "Tests primary display capture and encoders. Only a text report is saved locally."),
        tr("Составить", "Make"),
    ) {
        let c = s.c.clone();
        s.jobs.add(tr("Отчёт", "Report"), move |progress| {
            let mut step = 0.0;
            let text = replay_engine::diag::checked_report(&c, |phase| {
                step += 1.0;
                progress(if phase=="complete"{1.}else{step/14.0})
            }).ok_or_else(String::new)?;
            let path = paths::cache().join("report.txt");
            replay_core::files::replace_document(&path,text.as_bytes()).map_err(|e| e.to_string())?;
            Ok(Outcome { text: tr("Отчёт сохранён", "Report saved").into(), path: Some(path) })
        });
    }
    if f.button(id("log", 0), tr("Журнал", "Log"), "", tr("Открыть", "Open")) {
        clips::launch(&paths::log_file());
    }
    if f.button(
        id("defaults", 0),
        tr("Начать с чистого листа", "Start from scratch"),
        tr("Вернёт начальные настройки. Клипы останутся.", "Brings back the first settings. Clips stay."),
        tr("Сбросить", "Reset"),
    ) {
        s.dialog = Some(Dialog::Ask {
            title: tr("Сбросить все настройки?", "Reset all settings?").into(),
            text: tr("Текущий источник видео, папка и сохранённые клипы останутся прежними.", "Your current capture source, folder and saved clips will stay the same.").into(),
            button: tr("Сбросить", "Reset").into(),
            danger: true,
            act: Some(Box::new(|s| {
                let folder = s.c.output.folder.clone();
                let source=s.c.video.target.clone();
                s.c = Config { first_run_done: true, ..Default::default() };
                s.c.output.folder = folder;
                s.c.video.target=source;
            })),
        });
    }

    f.heading(tr("О программе", "About"));
    fact(f, "RePlay", env!("CARGO_PKG_VERSION"));
    f.remark(
        tr(
            "Видео кодирует и режет FFmpeg (LGPL). Его библиотеки лежат рядом с программой, их можно заменить своими.",
            "FFmpeg (LGPL) encodes and cuts the video. Its libraries lie next to the program and can be replaced with your own.",
        ),
        f.ui.t.muted,
    );
    if f.ui.link(id("licences", 0), f.x, f.y, tr("Лицензии", "Licences")) {
        clips::launch(&paths::program_folder().join("licenses"));
    }
    f.y += 30.0;
}
