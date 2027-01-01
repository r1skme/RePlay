//! A single session is scoped to the chosen physical rectangle. The default
//! adds one frame on demand. Watching and scrolling both require Start.
use crate::{
    canvas::*,
    ui::*,
    window::{self, App, Look, Waker},
};
use replay_core::{ipc::Selection, tr};
use replay_engine::shot::{
    self, Shot,
    scroll::{Finish, Mode, Session},
    stitch::{Overlap, Strip},
};
use std::{
    cell::Cell,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    time::Duration,
};
use windows::Win32::{
    Foundation::RECT,
    System::RemoteDesktop::*,
    UI::{
        Input::KeyboardAndMouse::{VK_ESCAPE, VK_RETURN},
        WindowsAndMessaging::*,
    },
};

const SIZE: (f32, f32) = (514., 307.);

struct Scroll {
    waker: Waker,
    region: Selection,
    strip: Arc<Mutex<Strip>>,
    ready: Rc<Cell<bool>>,
    pending: Option<Receiver<Result<Shot, String>>>,
    live: Option<Session>,
    mode: usize,
    finish: bool,
    stale: Arc<AtomicBool>,
    protected: bool,
    note: String,
    bad: bool,
    texture: Option<(u32, Image)>,
    summary: (usize, (u32, u32)),
}

impl Scroll {
    fn new(waker: Waker, region: Selection, strip: Arc<Mutex<Strip>>, ready: Rc<Cell<bool>>) -> Self {
        let summary = (1, strip.lock().unwrap().size());
        Self {
            waker,
            region,
            strip,
            ready,
            pending: None,
            live: None,
            mode: 0,
            finish: false,
            stale: Arc::new(AtomicBool::new(false)),
            protected: true,
            note: tr("Общие части кадров склеятся автоматически.", "Overlapping areas will be joined automatically.").into(),
            bad: false,
            texture: None,
            summary,
        }
    }

    fn cancel(&self) {
        self.stale.store(true, Ordering::Release);
        if let Some(job) = &self.live {
            job.stop();
        }
    }

    fn watch(&mut self) {
        if self.live.is_some() || self.pending.is_some() || self.stale.load(Ordering::Acquire) {
            return;
        }
        let _pixels = replay_engine::gpu::physical_pixels();
        let waker = self.waker;
        let mut r = RECT::default();
        let (x, y, w, h) = self.region.area;
        let (left, top) = (x as i32 + self.region.origin.0, y as i32 + self.region.origin.1);
        if !self.protected
            && (unsafe { GetWindowRect(waker.handle(), &mut r) }.is_err()
                || r.left < left + w as i32 && r.top < top + h as i32 && r.right > left && r.bottom > top)
        {
            self.bad = true;
            self.note = tr("Перетащите панель за пределы выделения.", "Move this panel outside the selection.").into();
            return;
        }
        let mode = if self.mode == 1 { Mode::Watch } else { Mode::Wheel };
        match Session::start(self.region, mode, waker.handle(), self.strip.clone(), move || waker.wake()) {
            Ok(job) => {
                self.note = tr("Ждём следующий участок страницы…", "Waiting for the next part of the page…").into();
                self.bad = false;
                self.live = Some(job);
            }
            Err(why) => {
                self.bad = true;
                self.note = why;
            }
        }
    }

    fn snap(&mut self) {
        if self.pending.is_some() || self.live.is_some() || self.stale.load(Ordering::Acquire) {
            return;
        }
        let (selection, waker) = (self.region, self.waker);
        let (tx, rx) = mpsc::channel();
        let cancelled = self.stale.clone();
        let _ = unsafe { ShowWindowAsync(waker.handle(), SW_HIDE) };
        let spawn = std::thread::Builder::new().name("scroll step".into()).spawn(move || {
            let attempt = || -> Result<Shot, String> {
                replay_engine::keep_com();
                for _ in 0..50 {
                    if !unsafe { IsWindowVisible(waker.handle()) }.as_bool() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                if unsafe { IsWindowVisible(waker.handle()) }.as_bool() {
                    return Err(tr("Не удалось скрыть панель", "Could not hide controls").into());
                }
                let _ = unsafe { windows::Win32::Graphics::Dwm::DwmFlush() };
                std::thread::sleep(Duration::from_millis(110));
                if cancelled.load(Ordering::Acquire) {
                    return Err(String::new());
                }
                shot::again(&selection, false)
            };
            let _ = tx.send(attempt());
            waker.wake();
        });
        match spawn {
            Ok(_) => self.pending = Some(rx),
            Err(e) => {
                let _ = unsafe { ShowWindowAsync(self.waker.handle(), SW_SHOWNOACTIVATE) };
                self.bad = true;
                self.note = e.to_string();
            }
        }
    }

    fn report(&mut self, update: Result<Overlap, String>) {
        match update {
            Ok(overlap) => {
                self.bad = false;
                self.note = format!("+{} px  ·  {} {}%", overlap.advance, tr("совпадение", "match"), overlap.confidence);
                self.texture = None;
            }
            Err(e) => {
                self.bad = true;
                self.note = e;
            }
        }
    }
    fn collect(&mut self) {
        if let Some(event) = self.live.as_ref().and_then(Session::update) {
            self.report(Ok(event));
        }
        if let Some(outcome) = self.live.as_mut().and_then(Session::poll) {
            self.live = None;
            self.texture = None;
            if !self.stale.load(Ordering::Acquire) {
                self.bad = outcome.is_err();
                self.note = match outcome {
                    Ok(Finish::Stopped) => tr("Остановлено. Можно отменить последний шаг или продолжить.", "Stopped. Undo the last step or resume.").into(),
                    Ok(Finish::Bottom) => tr("Страница больше не прокручивается. Проверьте снимок.", "No further movement. Review the result.").into(),
                    Ok(Finish::Idle) => tr("Пауза. Нажмите «Начать», чтобы продолжить.", "Paused. Select Start to resume.").into(),
                    Ok(Finish::Limit) => shot::stitch::Problem::Full.message().into(),
                    Err(e) => e,
                };
                if self.finish {
                    self.done();
                }
            }
        }
        let Some(job) = &self.pending else {
            return;
        };
        let result = match job.try_recv() {
            Ok(frame) => frame,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err(tr("Снимок прерван", "Capture interrupted").into()),
        };
        self.pending = None;
        if !self.waker.handle().is_invalid() {
            let _ = unsafe { ShowWindowAsync(self.waker.handle(), SW_SHOWNOACTIVATE) };
        }
        if !self.stale.load(Ordering::Acquire) {
            let update = result.and_then(|s| self.strip.lock().unwrap().push(s).map_err(|e| e.message().to_owned()));
            self.report(update);
        }
    }

    fn done(&mut self) {
        if let Some(job) = &self.live {
            job.stop();
            self.finish = true;
        } else {
            self.ready.set(true);
            self.waker.close();
        }
    }
}

impl Drop for Scroll {
    fn drop(&mut self) {
        self.cancel();
        if !self.waker.handle().is_invalid() {
            let _ = unsafe { WTSUnRegisterSessionNotification(self.waker.handle()) };
        }
    }
}

impl App for Scroll {
    fn theme(&self) -> Theme {
        DARK
    }
    fn desktop_lost(&mut self) {
        self.cancel();
        self.bad = true;
        self.finish = false;
        self.note = tr("Захват прерван. Готовые фрагменты можно открыть в редакторе.", "Capture interrupted. You can still edit the existing frames.").into();
    }
    fn closing(&mut self) -> bool {
        self.cancel();
        true
    }
    fn frame(&mut self, ui: &mut Ui) {
        self.collect();
        let stale = self.stale.load(Ordering::Acquire);
        let live = self.live.is_some();
        let available = !live && self.pending.is_none();
        let mut r = ui.c.area().pad(18., 0.);
        let mut top = r.take_top(45.);
        ui.c.icon(top.take_left(22.), '\u{E8AB}', Style::Icon, ui.t.accent);
        top.take_left(8.);
        ui.text(top, tr("Снимок с прокруткой", "Scrolling capture"), Style::Heading, ui.t.text);
        let modes = [tr("По кнопке", "One at a time"), tr("При прокрутке", "As I scroll"), tr("Автопрокрутка", "Auto scroll")];
        let tabs = r.take_top(34.);
        if live {
            ui.c.fill(tabs, 6., ui.t.accent.fade(0.10));
            ui.c.disc((tabs.x + 16., tabs.y + 17.), 4., ui.t.accent);
            ui.text(tabs.pad(31., 0.), modes[self.mode], Style::Strong, ui.t.text);
            ui.c.text(tabs.pad(12., 0.), tr("Идёт захват", "Capturing"), Style::SmallStrong, ui.t.accent_text, Align::Right);
        } else if let Some(n) = ui.segments(id("scroll mode", 0), tabs, &modes, self.mode)
            && available
            && !stale
        {
            self.mode = n;
            self.note.clear();
            self.bad = false;
        }
        r.take_top(14.);
        let mut row = r.take_top(111.);
        let preview = row.take_left(123.);
        row.take_left(16.);
        ui.c.fill(preview, 6., ui.t.panel);
        if let Ok(strip) = self.strip.try_lock() {
            if self.summary != (strip.count(), strip.size()) {
                self.texture = None;
            }
            self.summary = (strip.count(), strip.size());
            if self.texture.as_ref().is_none_or(|item| item.0 != ui.c.serial) {
                let s = strip.current();
                self.texture = ui.c.load(s.width, s.height, &s.pixels).ok().map(|im| (ui.c.serial, im));
            }
        }
        if let Some((_, image)) = &self.texture {
            let k = ((preview.w - 6.) / image.width as f32).min((preview.h - 6.) / image.height as f32);
            ui.c.image(image, preview.centred(k * image.width as f32, k * image.height as f32), 3., 1.);
        }
        let (count, (w, h)) = self.summary;
        let summary = format!("{}  ·  {} × {} px", replay_core::i18n::count(count as u64, ["кадр", "кадра", "кадров"], ["frame", "frames"]), w, h);
        ui.text(row.take_top(29.), &summary, Style::Strong, ui.t.text);
        let help = match self.mode {
            1 => tr(
                "Прокручивайте страницу вниз небольшими шагами. Когда движение остановится, RePlay добавит видимую часть.",
                "Scroll down a little at a time. RePlay adds each new section when scrolling stops.",
            ),
            2 => tr(
                "RePlay прокрутит окно в центре выделения. Не переключайте окна. Если страница не реагирует, выберите «При прокрутке».",
                "RePlay scrolls the window at the centre of your selection. Keep that window in view. If it does not respond, choose As I scroll.",
            ),
            _ => tr("Прокрутите страницу вниз примерно на пол-экрана. Нажмите «Добавить».", "Scroll down by about half a page, then select Add."),
        };
        ui.c.paragraph(row.x, row.y + 4., row.w, help, Style::Body, ui.t.muted);
        let text = if self.pending.is_some() { tr("Снимаем область…", "Capturing…") } else { &self.note };
        let note = r.take_top(45.);
        ui.c.paragraph(note.x, note.y + 3., note.w, text, Style::SmallStrong, if self.bad { ui.t.red } else { ui.t.muted });
        let mut buttons = r.take_top(37.);
        if ui.button_on(id("scroll undo", 0), buttons.take_left(108.), tr("Назад", "Undo"), Some('\u{E7A7}'), Kind::Ghost, available && count > 1) {
            self.strip.lock().unwrap().undo();
            self.texture = None;
            if !stale {
                self.note.clear();
            }
            ui.s.again = true;
        }
        if ui.button_on(
            id("scroll done", 0),
            buttons.take_right(111.),
            tr("Готово", "Done"),
            Some('\u{E73E}'),
            Kind::Plain,
            self.pending.is_none() && !self.finish,
        ) || self.pending.is_none() && !self.finish && ui.i.key(VK_RETURN) && !ui.has_key_focus()
        {
            self.done();
        }
        buttons.take_right(8.);
        let main = buttons.take_right(154.);
        if live {
            if ui.button_on(id("scroll end", 0), main, tr("Остановить", "Stop"), Some('\u{E71A}'), Kind::Primary, !self.finish) || ui.i.key(VK_ESCAPE)
            {
                self.live.as_ref().unwrap().stop();
            }
        } else {
            let (label, icon) = if self.mode == 0 { (tr("Добавить", "Add"), '\u{E710}') } else { (tr("Начать", "Start"), '\u{E768}') };
            if ui.button_on(id("scroll start", 0), main, label, Some(icon), Kind::Primary, available && !stale) {
                if self.mode == 0 {
                    self.snap();
                } else {
                    self.watch();
                }
            }
            if ui.i.key(VK_ESCAPE) {
                self.waker.close();
            }
        }
        if self.live.is_some() || self.pending.is_some() {
            ui.s.later = Some(120);
        }
    }
}

pub fn run(initial: Shot, selection: Selection, title: String) -> Result<(), String> {
    let strip = Arc::new(Mutex::new(Strip::new(initial)));
    let background = strip.clone();
    let ready = Rc::new(Cell::new(false));
    let done = ready.clone();
    let look = Look { class: "RePlayScroll", title: "RePlay".into(), size: SIZE, smallest: SIZE, resizable: false, cover: None };
    window::run(look, move |waker| {
        let mut panel = Scroll::new(waker, selection, background, done);
        panel.protected = crate::movie::place(waker.handle(), selection);
        let _ = unsafe { WTSRegisterSessionNotification(waker.handle(), NOTIFY_FOR_THIS_SESSION) };
        Box::new(panel)
    })
    .map_err(|e| e.message())?;
    if ready.get() {
        let failed = || tr("Не удалось собрать снимок", "Could not join the frames").to_owned();
        let strip = Arc::try_unwrap(strip).map_err(|_| failed())?.into_inner().map_err(|_| failed())?;
        crate::annotate::run(strip.flatten(), title)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scroll_modes_undo_and_display_loss_use_only_existing_pixels() {
        if std::env::var_os("REPLAY_RENDER_RU").is_some() {
            replay_core::i18n::set(replay_core::config::Lang::Ru);
        }
        let initial = |offset: u32| {
            let mut pixels = Vec::new();
            for y in 0..200u32 {
                for x in 0..245u32 {
                    let row = y + offset;
                    let line = row / 27;
                    let end = (89 + ((line + 4) * 397) % 126).min(223);
                    let v = if y < 22 {
                        [202, 137, 76, 255]
                    } else if (12..44).contains(&x) && row % 27 < 22 {
                        [164, 174, 176, 255]
                    } else if x > 56 && x < end && (3..7).contains(&(row % 27)) {
                        [66, 60, 53, 255]
                    } else if x > 56 && x < end - 23 && (12..15).contains(&(row % 27)) {
                        [161, 151, 136, 255]
                    } else {
                        [251, 249, 249, 255]
                    };
                    pixels.extend(v);
                }
            }
            Shot { width: 245, height: 200, pixels }
        };
        let s = Selection { origin: (0, 0), size: (1920, 1080), area: (90, 95, 245, 200) };
        let mut strip = Strip::new(initial(0));
        strip.push(initial(71)).unwrap();
        let done = Rc::new(Cell::new(false));
        let mut panel = Scroll::new(Waker::NONE, s, Arc::new(Mutex::new(strip)), done.clone());
        let mut stage = window::Stage::new(SIZE, 1.5).unwrap();
        stage.frame(&mut panel);
        stage.click(&mut panel, 247., 61.);
        assert_eq!(panel.mode, 1);
        stage.click(&mut panel, 424., 64.);
        assert_eq!(panel.mode, 2);
        stage.frame(&mut panel);
        if let Some(dir) = std::env::var_os("REPLAY_LOOKS") {
            let (w, h, mut pixels) = stage.read().unwrap();
            replay_engine::picture::save(&std::path::Path::new(&dir).join("scroll.png"), w, h, &mut pixels).unwrap();
        }
        stage.click(&mut panel, 60., 266.);
        stage.frame(&mut panel);
        assert_eq!(panel.summary, (1, (245, 200)));
        panel.desktop_lost();
        stage.frame(&mut panel);
        stage.click(&mut panel, 309., 272.);
        assert!(panel.live.is_none() && panel.pending.is_none());
        stage.click(&mut panel, 444., 270.);
        assert!(done.get());
    }
}
