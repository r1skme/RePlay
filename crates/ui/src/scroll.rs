//! The user controls the scroll position. Capture is opt-in for each frame,
//! so this never injects wheel events or polls other applications.
use crate::{
    canvas::*,
    ui::*,
    window::{self, App, Look, Waker},
};
use replay_core::{ipc::Selection, tr};
use replay_engine::shot::{self, Shot, stitch::Strip};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::mpsc::{self, Receiver},
    time::Duration,
};
use windows::Win32::UI::WindowsAndMessaging::*;

struct Scroll {
    waker: Waker,
    region: Selection,
    strip: Option<Strip>,
    output: Rc<RefCell<Option<Strip>>>,
    pending: Option<Receiver<Result<Shot, String>>>,
    note: String,
    bad: bool,
    texture: Option<(u32, Image)>,
}

impl Scroll {
    fn snap(&mut self) {
        if self.pending.is_some() {
            return;
        }
        let (selection, waker) = (self.region, self.waker);
        let (tx, rx) = mpsc::channel();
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
    fn collect(&mut self) {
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
        let Some(strip) = &mut self.strip else {
            return;
        };
        match result.and_then(|s| strip.push(s).map_err(|e| e.message().to_owned())) {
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
}

impl App for Scroll {
    fn frame(&mut self, ui: &mut Ui) {
        self.collect();
        let Some(strip) = &mut self.strip else {
            return;
        };
        let mut r = ui.c.area().pad(18., 0.);
        ui.text(r.take_top(44.), tr("Снимок с прокруткой", "Scrolling capture"), Style::Heading, ui.t.text);
        let mut row = r.take_top(100.);
        let preview = row.take_left(122.);
        row.take_left(16.);
        ui.c.fill(preview, 6., ui.t.back);
        let s = strip.current();
        if self.texture.as_ref().is_none_or(|item| item.0 != ui.c.serial) {
            self.texture = ui.c.load(s.width, s.height, &s.pixels).ok().map(|im| (ui.c.serial, im));
        }
        if let Some((_, image)) = &self.texture {
            let k = (preview.w / s.width as f32).min(preview.h / s.height as f32);
            ui.c.image(image, preview.centred(k * s.width as f32, k * s.height as f32), 2., 1.);
        }
        let (w, h) = strip.size();
        ui.text(
            row.take_top(29.),
            &format!("{}  ·  {} × {} px", replay_core::i18n::count(strip.count() as u64, ["кадр", "кадра", "кадров"], ["frame", "frames"]), w, h),
            Style::Strong,
            ui.t.text,
        );
        ui.c.paragraph(
            row.x,
            row.y + 4.,
            row.w,
            tr("Прокрутите страницу вниз примерно на пол-экрана. Нажмите «Добавить».", "Scroll down by about half a page, then select Add."),
            Style::Body,
            ui.t.muted,
        );
        let text = if self.pending.is_some() { tr("Снимаем область…", "Capturing…") } else { &self.note };
        ui.text(r.take_top(43.), text, Style::SmallStrong, if self.bad { ui.t.red } else { ui.t.muted });
        let mut buttons = r.take_top(36.);
        let on = self.pending.is_none();
        if ui.button_on(id("scroll undo", 0), buttons.take_left(117.), tr("Назад", "Undo"), Some('\u{e7a7}'), Kind::Ghost, on && strip.count() > 1) {
            strip.undo();
            self.texture = None;
            self.note.clear();
            ui.s.again = true;
        }
        if ui.button_on(id("scroll done", 0), buttons.take_right(112.), tr("Готово", "Done"), Some('\u{e73e}'), Kind::Plain, on)
            || on && ui.i.key(windows::Win32::UI::Input::KeyboardAndMouse::VK_RETURN) && !ui.has_key_focus()
        {
            *self.output.borrow_mut() = self.strip.take();
            self.waker.close();
        }
        buttons.take_right(8.);
        if ui.button_on(id("scroll add", 0), buttons.take_right(132.), tr("Добавить", "Add"), Some('\u{e710}'), Kind::Primary, on) {
            self.snap();
        }
        if self.pending.is_some() {
            ui.s.later = Some(150);
        }
        if ui.i.key(windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE) {
            self.waker.close();
        }
    }
    fn theme(&self) -> Theme {
        DARK
    }
}

pub fn run(initial: Shot, selection: Selection, title: String) -> Result<(), String> {
    let ready = Rc::new(RefCell::new(None));
    let output = ready.clone();
    let look = Look { class: "RePlayScroll", title: "RePlay".into(), size: (506., 248.), smallest: (480., 240.), resizable: false, cover: None };
    window::run(look, move |waker| {
        unsafe {
            let _ = SetWindowPos(waker.handle(), Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE);
        }
        Box::new(Scroll {
            waker,
            region: selection,
            strip: Some(Strip::new(initial)),
            output,
            pending: None,
            bad: false,
            note: tr("Кадры склеятся автоматически", "Frames will be joined automatically").into(),
            texture: None,
        })
    })
    .map_err(|e| e.message())?;
    if let Some(strip) = ready.take() {
        crate::annotate::run(strip.flatten(), title)?;
    }
    Ok(())
}
