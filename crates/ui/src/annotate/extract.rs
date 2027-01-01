//! Called only from the screenshot editor. Neither the recognizer nor a
//! language model is loaded by the always-on buffer or the recorder.
use super::*;
use read::Reading;
use replay_core::files;

#[derive(PartialEq, Clone, Copy)]
pub(super) enum Mode {
    Text,
    Scan,
    Create,
}

pub(super) struct Panel {
    mode: Mode,
    busy: Option<Receiver<Result<Reading, String>>>,
    reading: Option<Reading>,
    error: String,
    input: String,
    image: Option<(u32, Shot, Image)>,
    join: bool,
}
impl Panel {
    fn new(mode: Mode) -> Self {
        Self { mode, busy: None, reading: None, error: String::new(), input: String::new(), image: None, join: false }
    }

    fn begin(&mut self, editor: &Editor, mode: Mode, lang: String) {
        self.mode = mode;
        self.error.clear();
        self.reading = None;
        self.busy = None;
        if mode == Mode::Create {
            return;
        }
        let (waker, doc, source) = (editor.waker, editor.sheet.clone(), editor.source.clone());
        let (tx, rx) = mpsc::channel();
        let work = move || {
            crate::gently();
            let run = |s: &Shot| if mode == Mode::Text { read::ocr(s, &lang) } else { read::qr(s) };
            // Use only what is visible in the flattened shot including masks.
            let result = if doc.marks.is_empty() && doc.crop == Sheet::new(&source).crop {
                run(&source)
            } else {
                doc.render(&source, 100).map_err(|e| e.message()).and_then(|s| run(&s))
            };
            let _ = tx.send(result);
            waker.wake();
        };
        match std::thread::Builder::new().name("read image".into()).spawn(work) {
            Ok(_) => self.busy = Some(rx),
            Err(e) => self.error = e.to_string(),
        }
    }

    fn draw(&mut self, editor: &mut Editor, ui: &mut Ui, r: Rect) -> bool {
        let b = r.centred(624f32.min(r.w - 48.), 528f32.min(r.h - 48.));
        ui.c.fill(r, 0., hex(0x000000).fade(0.52));
        ui.c.shadow(b, 14., 0.5);
        ui.c.fill(b, 14., ui.t.panel);
        ui.c.stroke(b, 14., 1., ui.t.line);
        let mut inner = b.inset(24.);
        let mut header = inner.take_top(34.);
        if ui.icon_button(id("recognize close", 0), header.take_right(34.), '\u{e8bb}', tr("Закрыть", "Close")) || ui.enabled && ui.i.key(VK_ESCAPE) {
            return false;
        }
        ui.text(header, tr("Текст и QR-коды", "Text and QR codes"), Style::Title, ui.t.text);
        inner.take_top(16.);
        let tabs = [tr("Распознать текст", "Read text"), tr("Прочитать QR", "Scan QR"), tr("Создать QR", "Create QR")];
        if let Some(n) = ui.segments(id("recognize mode", 0), inner.take_top(36.), &tabs, self.mode as usize) {
            self.begin(editor, [Mode::Text, Mode::Scan, Mode::Create][n], String::new());
            if self.mode == Mode::Create {
                ui.focus_text(id("QR data", 0), &self.input);
            }
            ui.s.again = true;
        }
        inner.take_top(16.);
        let mut footer = inner.take_bottom(36.);
        inner.take_bottom(16.);
        if self.mode == Mode::Create {
            if ui.field(id("QR data", 0), inner.take_top(36.), &mut self.input, tr("Адрес или текст", "URL or text")) {
                self.image = None;
                self.input = self.input.chars().take(4096).collect();
                self.error.clear();
            }
            inner.take_top(14.);
            if self.image.as_ref().is_none_or(|(serial, _, _)| *serial != ui.c.serial) && !self.input.trim().is_empty() {
                let rendered =
                    read::generate(&self.input).and_then(|s| ui.c.load(s.width, s.height, &s.pixels).map(|i| (ui.c.serial, s, i)).map_err(|e| e.message()));
                match rendered {
                    Ok(a) => self.image = Some(a),
                    Err(e) => self.error = e,
                }
            }
            let available = self.image.is_some();
            if let Some((_, s, im)) = &self.image {
                let size = inner.h.min(inner.w);
                ui.c.nearest(im, rect(0., 0., s.width as f32, s.height as f32), inner.centred(size, size));
            } else {
                ui.c.text(
                    inner,
                    if self.error.is_empty() { tr("Здесь появится QR-код", "QR code preview") } else { &self.error },
                    Style::Body,
                    ui.t.muted,
                    Align::Centre,
                );
            }
            if ui.button_on(id("save QR", 0), footer.take_right(154.), tr("Сохранить PNG", "Save PNG"), Some('\u{e74e}'), Kind::Primary, available)
                && let Some((_, s, _)) = &mut self.image
            {
                let mut cfg = editor.config.clone();
                cfg.shots.clipboard = false;
                cfg.shots.save = true;
                cfg.shots.format = ShotFormat::Png;
                cfg.output.by_game = false;
                Self::store(editor, shot::keep(s, &cfg, "QR").and_then(|o| o.ok_or(std::io::ErrorKind::NotFound.into())));
            }
            ui.text(footer, tr("Код создаётся на этом компьютере", "Generated on this computer"), Style::Small, ui.t.muted);
            return true;
        }
        if let Some(job) = self.busy.take() {
            match job.try_recv() {
                Ok(Ok(r)) => self.reading = Some(r),
                Ok(Err(e)) => self.error = e,
                Err(mpsc::TryRecvError::Disconnected) => self.error = tr("Обработка прервалась", "Processing was interrupted").into(),
                Err(mpsc::TryRecvError::Empty) => {
                    self.busy = Some(job);
                    ui.s.later = Some(200);
                }
            }
        }
        let mut top = inner.take_top(34.);
        let mut retry = None;
        if let Some(read) = &self.reading
            && self.mode == Mode::Text
        {
            let items = read.languages.iter().map(|(_, n)| n.clone()).collect::<Vec<_>>();
            let current = read.languages.iter().position(|(t, _)| *t == read.tag).unwrap_or(0);
            if let Some(n) = ui.dropdown(id("read lang", 0), top.take_left(214.), &items, current) {
                retry = Some(read.languages[n].0.clone());
            }
            ui.toggle(id("join text", 0), top.take_right(40.), &mut self.join);
            ui.c.text(top.pad(12., 0.), tr("В одну строку", "Single line"), Style::Body, ui.t.text, Align::Right);
        } else if self.mode == Mode::Scan {
            ui.text(
                top,
                tr("Ссылки остаются текстом. Проверьте адрес перед переходом.", "Links stay as text. Check the address before opening."),
                Style::Body,
                ui.t.muted,
            );
        }
        if let Some(lang) = retry {
            self.begin(editor, self.mode, lang);
        }
        inner.take_top(10.);
        ui.c.fill(inner, 7., ui.t.back);
        let area = inner.inset(14.);
        let raw = self.reading.as_ref().map_or("", |r| r.text.as_str());
        let output = if self.join && self.mode == Mode::Text { raw.split_whitespace().collect::<Vec<_>>().join(" ") } else { raw.to_owned() };
        let msg = if !self.error.is_empty() {
            &self.error
        } else if self.busy.is_some() {
            tr("Распознавание…", "Reading…")
        } else if !output.is_empty() {
            &output
        } else if self.mode == Mode::Scan {
            tr("QR-код не найден. Обрежьте снимок ближе к коду.", "No QR code found. Crop closer to the code.")
        } else {
            tr("Не удалось найти текст. Попробуйте другой язык или обрежьте снимок.", "No text detected. Try another language or crop closer.")
        };
        let h = ui.c.height(msg, Style::Body, area.w - 14.);
        let dy = ui.begin_scroll(id("recognition result", self.mode as usize), area, h + 8.);
        ui.c.paragraph(area.x, area.y - dy, area.w - 14., msg, Style::Body, if self.error.is_empty() { ui.t.text } else { ui.t.red });
        ui.end_scroll();
        let active = !output.is_empty();
        if ui.button_on(id("save OCR", 0), footer.take_right(158.), tr("Сохранить TXT", "Save TXT"), Some('\u{e74e}'), Kind::Primary, active) {
            let result = (|| -> std::io::Result<PathBuf> {
                let path = files::new_path(&editor.config.output.folder, &editor.title, "txt")?;
                let p = files::Pending::new(&path)?;
                std::fs::write(p.path(), &output)?;
                p.publish()?;
                Ok(path)
            })();
            Self::store(editor, result);
        }
        footer.take_right(8.);
        if ui.button_on(id("copy OCR", 0), footer.take_right(158.), tr("Копировать", "Copy text"), Some('\u{e8c8}'), Kind::Plain, active) {
            match picture::copy_text(&output) {
                Ok(()) => editor.say(tr("Текст скопирован", "Text copied"), false),
                Err(e) => editor.say(e.message(), true),
            }
        }
        ui.text(footer, tr("Обработка на устройстве", "Processed on device"), Style::Small, ui.t.muted);
        true
    }
    fn store(editor: &mut Editor, result: std::io::Result<PathBuf>) {
        match result {
            Ok(p) => {
                editor.last = Some(p);
                editor.say(tr("Файл сохранён", "File saved"), false);
            }
            Err(e) => editor.say(e.to_string(), true),
        }
    }
}

impl Editor {
    pub(super) fn extract(&mut self, mode: Mode) {
        let mut panel = Panel::new(mode);
        panel.begin(self, mode, String::new());
        self.panel = Some(panel);
        self.waker.wake();
    }
    pub(super) fn panel(&mut self, ui: &mut Ui, r: Rect) {
        if let Some(mut panel) = self.panel.take() {
            if panel.draw(self, ui, r) {
                self.panel = Some(panel);
            } else {
                ui.s.again = true;
            }
        }
    }
}
