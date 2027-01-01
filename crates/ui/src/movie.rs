//! A lightweight, movable control window kept out of its own recording.
use crate::{
    canvas::*,
    ui::*,
    window::{self, App, Look, Waker},
};
use replay_core::{config::Config, files, i18n, ipc::Selection, tr};
use replay_engine::shot::movie::{Capture, Saved, Settings};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::*,
    System::RemoteDesktop::*,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

const SIZE: (f32, f32) = (466., 231.);
const LIMITS: [u32; 5] = [5, 10, 15, 30, 60];
const RATES: [u32; 5] = [8, 12, 15, 20, 24];
const EDGES: [u32; 5] = [480, 640, 800, 960, 1280];

struct Panel {
    waker: Waker,
    selection: Selection,
    folder: PathBuf,
    title: String,
    seconds: usize,
    rate: usize,
    edge: usize,
    cursor: bool,
    starts: Option<Instant>,
    live: Option<Capture>,
    finished: Option<Saved>,
    error: String,
    interrupted: bool,
    protected: bool,
    close_after: bool,
}

impl Panel {
    fn new(waker: Waker, selection: Selection, folder: PathBuf, title: String, cursor: bool) -> Self {
        Self {
            waker,
            selection,
            folder,
            title,
            seconds: 1,
            rate: 2,
            edge: 2,
            cursor,
            starts: None,
            live: None,
            finished: None,
            error: String::new(),
            interrupted: false,
            protected: true,
            close_after: false,
        }
    }

    fn settings(&self) -> Settings {
        Settings { selection: self.selection, longest: EDGES[self.edge], fps: RATES[self.rate], seconds: LIMITS[self.seconds], cursor: self.cursor }
    }

    fn collect(&mut self) {
        if self.starts.is_some_and(|t| Instant::now() >= t) && !self.interrupted {
            self.starts = None;
            let waker = self.waker;
            let job = files::new_path(&self.folder, &self.title, "gif")
                .map_err(|e| e.to_string())
                .and_then(|to| Capture::start(self.settings(), to, move || waker.wake()));
            match job {
                Ok(job) => self.live = Some(job),
                Err(why) => self.error = why,
            }
        }
        if let Some(answer) = self.live.as_mut().and_then(|movie| movie.poll()) {
            self.live = None;
            match answer {
                Ok(done) => {
                    self.finished = done;
                    if self.close_after {
                        self.waker.close();
                    }
                }
                Err(why) => {
                    self.error = why;
                    self.close_after = false;
                }
            }
        }
    }

    fn setup(&mut self, ui: &mut Ui, mut r: Rect, mut buttons: Rect) {
        let mut row = r.take_top(32.);
        let setting = self.settings();
        let size = setting.size();
        let dims = match size.as_ref() {
            Ok((w, h)) => format!("{w} × {h} px  ·  {}", tr("без звука", "silent")),
            Err(reason) => reason.to_owned(),
        };
        ui.toggle(id("gif cursor", 0), row.take_right(45.), &mut self.cursor);
        ui.c.text(row.take_right(100.).pad(6., 0.), tr("Курсор", "Cursor"), Style::Body, ui.t.text, Align::Right);
        ui.text(row, &dims, Style::Strong, if size.is_ok() { ui.t.text } else { ui.t.red });
        r.take_top(8.);
        let w = (r.w - 20.) / 3.;
        for (n, (title, values, slot)) in [
            (tr("Длительность", "Stop after"), LIMITS.map(|x| i18n::duration(u64::from(x))), &mut self.seconds),
            (tr("Кадры в секунду", "Frame rate"), RATES.map(|x| format!("{x} FPS")), &mut self.rate),
            (tr("Длинная сторона", "Longest edge"), EDGES.map(|x| format!("{x} px")), &mut self.edge),
        ]
        .into_iter()
        .enumerate()
        {
            let mut cell = r.take_left(w);
            r.take_left(10.);
            ui.text(cell.take_top(21.), title, Style::Small, ui.t.muted);
            if let Some(index) = ui.dropdown(id("gif option", n), cell.take_top(32.), &values, *slot) {
                *slot = index;
            }
        }
        let enter = ui.i.key(VK_RETURN) && !ui.has_key_focus() && !ui.s.has_popup();
        if ui.button_on(id("gif start", 0), buttons.take_right(169.), tr("Начать запись", "Start recording"), Some('\u{e7c8}'), Kind::Primary, size.is_ok())
            || enter && size.is_ok()
        {
            self.starts = Some(Instant::now() + Duration::from_secs(2));
            self.error.clear();
            ui.s.again = true;
        }
        buttons.take_right(10.);
        let tip = if self.protected {
            tr("Отсчёт 2 с  ·  Enter — начать", "2 s countdown  ·  Enter to start")
        } else {
            tr("Вынесите панель за область", "Move controls outside the area")
        };
        ui.text(buttons, tip, Style::Small, if self.protected { ui.t.muted } else { ui.t.accent_text });
    }

    fn recording(&mut self, ui: &mut Ui, mut r: Rect, mut buttons: Rect) {
        let settings = self.settings();
        let movie = self.live.as_ref().unwrap();
        let (paused, busy) = (movie.paused(), movie.finishing());
        let slots = movie.slots();
        let total = settings.seconds * settings.fps;
        let secs = slots as f32 / settings.fps as f32;
        let mut line = r.take_top(46.);
        let text = if busy {
            tr("Завершаем…", "Finishing…")
        } else if paused {
            tr("Пауза", "Paused")
        } else if slots == 0 {
            tr("Подготовка…", "Preparing…")
        } else {
            tr("Идёт запись", "Recording")
        };
        let dot = line.take_left(20.);
        ui.c.disc((dot.x + 6., dot.y + dot.h / 2.), 4.5, if paused || busy { ui.t.accent } else { ui.t.red });
        ui.c.text(line.take_right(188.), &format!("{secs:04.1}  /  {} {}", settings.seconds, tr("с", "s")), Style::Title, ui.t.text, Align::Right);
        ui.text(line, text, Style::Heading, ui.t.text);
        ui.progress(r.take_top(5.), slots as f32 / total as f32);
        r.take_top(7.);
        ui.text(
            r.take_top(30.),
            tr("Пробел — пауза   ·   Enter — сохранить   ·   Esc — отменить", "Space to pause   ·   Enter to save   ·   Esc to discard"),
            Style::Small,
            ui.t.muted,
        );
        let keys = !busy && !ui.has_key_focus();
        if ui.button_on(id("gif stop", 0), buttons.take_right(145.), tr("Сохранить", "Save"), Some('\u{e71a}'), Kind::Primary, !busy && slots > 0)
            || keys && slots > 0 && ui.i.key(VK_RETURN)
        {
            movie.stop(true);
        }
        buttons.take_right(8.);
        let (name, icon) = if paused { (tr("Продолжить", "Resume"), '\u{e768}') } else { (tr("Пауза", "Pause"), '\u{e769}') };
        if ui.button_on(id("gif pause", 0), buttons.take_right(144.), name, Some(icon), Kind::Plain, !busy) || keys && ui.i.key(VK_SPACE) {
            movie.toggle_pause();
        }
        if ui.button_on(id("gif discard", 0), buttons.take_left(112.), tr("Отменить", "Discard"), None, Kind::Ghost, !busy) {
            movie.stop(false);
        }
        ui.s.later = Some(if paused { 220 } else { 60 });
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        let handle = self.waker.handle();
        if !handle.is_invalid() {
            let _ = unsafe { WTSUnRegisterSessionNotification(handle) };
        }
    }
}

impl App for Panel {
    fn theme(&self) -> Theme {
        DARK
    }
    fn closing(&mut self) -> bool {
        self.starts = None;
        if let Some(live) = self.live.as_ref() {
            self.close_after = true;
            live.stop(live.slots() > 0);
            self.waker.wake();
            return false;
        }
        true
    }
    fn desktop_lost(&mut self) {
        self.interrupted = true;
        self.starts = None;
        if let Some(live) = &self.live {
            live.stop(false);
        }
    }
    fn frame(&mut self, ui: &mut Ui) {
        if ui.i.key(VK_ESCAPE) && !ui.s.has_popup() {
            if let Some(live) = &self.live {
                live.stop(false);
            } else if self.starts.take().is_none() {
                self.waker.close();
            }
        }
        self.collect();
        let mut r = ui.c.area().pad(20., 0.);
        let mut top = r.take_top(45.);
        ui.c.icon(top.take_left(23.), '\u{e714}', Style::Icon, ui.t.accent);
        top.take_left(9.);
        ui.text(top, tr("GIF с экрана", "Record GIF"), Style::Heading, ui.t.text);
        ui.c.hair(r.x, r.y, r.w, 0., ui.t.line);
        r.take_top(9.);
        r.take_bottom(17.);
        let mut buttons = r.take_bottom(36.);
        if let Some(done) = self.finished.as_ref() {
            let summary = format!(
                "{}   ·   {:.1} {}   ·   {}",
                tr("Сохранено", "Saved"),
                done.slots as f64 / RATES[self.rate] as f64,
                tr("с", "s"),
                i18n::bytes(done.bytes)
            );
            ui.text(r.take_top(42.), &summary, Style::Heading, ui.t.green);
            ui.text(r.take_top(30.), &done.path.file_name().unwrap_or_default().to_string_lossy(), Style::Body, ui.t.text);
            if ui.button(id("gif reveal", 0), buttons.take_right(196.), tr("Показать в папке", "Show in folder"), Some('\u{e8b7}'), Kind::Primary)
            {
                let path = done.path.clone();
                std::thread::spawn(move || {
                    replay_engine::keep_com();
                    crate::clips::show_in_folder(&path);
                });
            }
            if ui.button(id("gif again", 0), buttons.take_left(164.), tr("Записать ещё", "Record again"), None, Kind::Plain) {
                self.finished = None;
                ui.s.again = true;
            }
        } else if self.interrupted || !self.error.is_empty() {
            let text = if self.interrupted {
                tr("Экран недоступен или изменился. Выделите область заново.", "The screen is unavailable or changed. Select the region again.")
            } else {
                &self.error
            };
            ui.c.paragraph(r.x, r.y + 10., r.w, text, Style::Body, ui.t.red);
            if !self.interrupted && ui.button(id("gif retry", 0), buttons.take_left(140.), tr("Назад", "Back"), None, Kind::Plain) {
                self.error.clear();
                ui.s.again = true;
            }
            if ui.button(id("gif close", 0), buttons.take_right(132.), tr("Закрыть", "Close"), None, Kind::Plain) {
                self.waker.close();
            }
            if self.live.is_some() {
                ui.s.later = Some(80);
            }
        } else if let Some(at) = self.starts {
            let millis = at.saturating_duration_since(Instant::now()).as_millis();
            ui.text(r.take_top(56.), &format!("{} {}…", tr("Начинаем через", "Starting in"), millis.div_ceil(1000)), Style::Title, ui.t.text);
            ui.progress(r.take_top(5.), 1. - millis as f32 / 2000.);
            if ui.button(id("gif back", 0), buttons.take_right(142.), tr("Отменить", "Cancel"), None, Kind::Plain) {
                self.starts = None;
            }
            ui.s.later = Some(50);
        } else if self.live.is_some() {
            self.recording(ui, r, buttons);
        } else {
            self.setup(ui, r, buttons);
        }
    }
}

pub(crate) fn place(window: HWND, s: Selection) -> bool {
    unsafe {
        let excluded = SetWindowDisplayAffinity(window, WDA_EXCLUDEFROMCAPTURE).is_ok();
        let mut rect = RECT::default();
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let monitor = MonitorFromPoint(POINT { x: s.origin.0, y: s.origin.1 }, MONITOR_DEFAULTTONULL);
        if GetWindowRect(window, &mut rect).is_ok() && GetMonitorInfoW(monitor, &mut info).as_bool() {
            let area = info.rcWork;
            let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
            let (x, y, sw, sh) = s.area;
            let (l, t) = (s.origin.0 + x as i32, s.origin.1 + y as i32);
            let (r, b) = (l + sw as i32, t + sh as i32);
            let cx = (l + (r - l - w) / 2).clamp(area.left, (area.right - w).max(area.left));
            let cy = (t + (b - t - h) / 2).clamp(area.top, (area.bottom - h).max(area.top));
            let (x, y) = [(cx, b + 16), (cx, t - 16 - h), (r + 16, cy), (l - 16 - w, cy)]
                .into_iter()
                .find(|&(x, y)| x >= area.left && y >= area.top && x + w <= area.right && y + h <= area.bottom)
                .unwrap_or((area.right - w - 16, area.bottom - h - 16));
            let _ = SetWindowPos(window, Some(HWND_TOPMOST), x, y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
        }
        excluded
    }
}

pub(super) fn run(selection: Selection, title: String) -> Result<(), String> {
    let cfg = Config::load();
    let folder = replay_engine::shot::folder(&cfg, &title);
    let look = Look { class: "RePlayGif", title: "RePlay · GIF".into(), size: SIZE, smallest: SIZE, resizable: false, cover: None };
    window::run(look, move |waker| {
        let mut panel = Panel::new(waker, selection, folder, title, cfg.video.cursor);
        panel.protected = place(waker.handle(), selection);
        let _ = unsafe { WTSRegisterSessionNotification(waker.handle(), NOTIFY_FOR_THIS_SESSION) };
        Box::new(panel)
    })
    .map_err(|e| e.message())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window::Stage;
    #[test]
    fn configure_gif_and_cancel_without_opening_the_desktop() {
        if std::env::var_os("REPLAY_RENDER_RU").is_some() {
            i18n::set(replay_core::config::Lang::Ru);
        }
        let s = Selection { origin: (0, 0), size: (1920, 1080), area: (110, 110, 1280, 720) };
        let mut panel = Panel::new(Waker::NONE, s, PathBuf::new(), String::new(), true);
        let mut stage = Stage::new(SIZE, 1.5).unwrap();
        stage.frame(&mut panel);
        assert_eq!(panel.settings().size().unwrap(), (800, 450));
        if let Some(folder) = std::env::var_os("REPLAY_LOOKS") {
            let (w, h, mut data) = stage.read().unwrap();
            replay_engine::picture::save(&std::path::Path::new(&folder).join("gif-panel.png"), w, h, &mut data).unwrap();
        }
        stage.click(&mut panel, 418., 69.);
        assert!(!panel.cursor);
        stage.key(&mut panel, VK_RETURN, false);
        assert!(panel.starts.is_some());
        stage.key(&mut panel, VK_ESCAPE, false);
        assert!(panel.starts.is_none() && panel.live.is_none());
        stage.key(&mut panel, VK_RETURN, false);
        panel.desktop_lost();
        stage.frame(&mut panel);
        assert!(panel.interrupted && panel.starts.is_none() && panel.live.is_none());
    }
}
