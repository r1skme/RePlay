//! Marks with their own content. No paths or desktop screenshots survive
//! an import. A clone always reads the current, redacted background.
use super::*;

#[derive(Debug, Clone)]
pub(super) struct Photo {
    pub width: u32,
    pub height: u32,
    pixels: Arc<Vec<u8>>,
}
impl PartialEq for Photo {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.pixels, &other.pixels)
    }
}
impl Photo {
    pub fn texture(&self, c: &Canvas) -> windows::core::Result<Image> {
        c.photo(self.width, self.height, &self.pixels)
    }
}
type Import = Receiver<Option<Result<Photo, String>>>;

pub(super) struct Extras {
    pub emoji: String,
    pub cursor: String,
    pub target: Option<Rect>,
    waiting: Option<Import>,
}
impl Default for Extras {
    fn default() -> Self {
        Self { emoji: "👍".into(), cursor: "arrow".into(), waiting: None, target: None }
    }
}

impl Editor {
    pub(super) fn pick_photo(&mut self, path: Option<PathBuf>) {
        if self.extra.waiting.is_some() {
            return;
        }
        let folder = self.config.output.folder.clone();
        let waker = self.waker;
        let (tx, rx) = mpsc::sync_channel(1);
        match std::thread::Builder::new().name("picture import".into()).spawn(move || {
            use windows::Win32::System::Com::*;
            let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            let request = path.or_else(|| {
                crate::settings::pick_path(waker.handle(), &folder, false, &[(tr("Изображение", "Image"), "*.png;*.jpg;*.jpeg;*.bmp;*.webp;*.tiff;*.gif")])
            });
            let value = request.map(|file| {
                let ((width, height, pixels), _) = picture::load_bounded(&file, (3072, 3072)).map_err(|e| e.message())?;
                Ok(Photo { width, height, pixels: Arc::new(pixels) })
            });
            if com.is_ok() {
                unsafe { CoUninitialize() };
            }
            if tx.send(value).is_ok() {
                waker.wake();
            }
        }) {
            Ok(_) => self.extra.waiting = Some(rx),
            Err(e) => self.say(e.to_string(), true),
        }
    }
    pub(super) fn poll_photo(&mut self) {
        let Some(rx) = &self.extra.waiting else { return };
        let value = match rx.try_recv() {
            Ok(v) => v,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(_) => Some(Err(tr("Не удалось загрузить файл", "Could not load file").into())),
        };
        self.extra.waiting = None;
        match value {
            Some(Ok(photo)) => {
                let mut unique = std::collections::HashSet::new();
                let bytes: usize = self
                    .before
                    .iter()
                    .chain([&self.sheet])
                    .flat_map(|s| &s.marks)
                    .filter_map(|m| m.photo.as_ref())
                    .filter(|p| unique.insert(p.pixels.as_ptr()))
                    .map(|p| p.pixels.len())
                    .sum();
                if bytes + photo.pixels.len() > 256 * 1024 * 1024 {
                    self.say(tr("Лимит картинок 256 МБ. Сохраните и откройте копию.", "Image limit reached (256 MB). Save and reopen a copy."), true);
                    return;
                }
                let bounds = self.extra.target.unwrap_or(self.sheet.crop);
                let (w, h) = (photo.width as f32, photo.height as f32);
                let f = (bounds.w * 0.55 / w).min(bounds.h * 0.55 / h).min(1.);
                let r = bounds.centred((w * f).round().max(1.), (h * f).round().max(1.));
                let a = (r.x.round(), r.y.round());
                let mut m = Mark::new(Tool::Photo, a, self.colour, self.weight);
                m.photo = Some(photo);
                m.b = (a.0 + r.w, a.1 + r.h);
                self.remember();
                self.choose(Tool::Select);
                self.sheet.marks.push(m);
                self.select(self.sheet.marks.len() - 1);
            }
            Some(Err(e)) => self.say(e, true),
            _ => {}
        }
    }
    pub(super) fn symbols(&mut self, ui: &mut Ui, tools: &mut Rect) {
        let emoji = self.current() == Tool::Emoji;
        let values: &[&str] = if emoji {
            &["👍", "👎", "😂", "😍", "🔔", "🎉", "👇", "👀", "👆", "🔥", "💡", "✅", "❌", "⚠️", "🚀", "⭐", "🤔", "😎", "😅", "❤️", "🤯", "💯", "🎯", "💬"]
        } else {
            &["arrow", "dark", "tap", "cross", "text"]
        };
        let use_now = if emoji { &mut self.extra.emoji } else { &mut self.extra.cursor };
        let menu = tools.take_left((tools.w - 222.).clamp(94., 144.));
        let index = values.iter().position(|s| s == use_now).unwrap_or(0);
        let labels = if emoji {
            [
                tr("Реакции", "Reactions"),
                tr("Акценты", "Highlights"),
                tr("Подсказки", "Hints"),
                tr("Знаки", "Symbols"),
                tr("Эмоции", "Faces"),
                tr("Разное", "More"),
            ]
            .map(str::to_owned)
            .to_vec()
        } else {
            vec![tr("Стрелка", "Arrow"), tr("Тёмный", "Black"), tr("Щелчок", "Click"), tr("Прицел", "Target"), tr("Текст", "Text")]
                .into_iter()
                .map(String::from)
                .collect()
        };
        let mut choice = None;
        if emoji {
            let group = index / 4;
            if let Some(g) = ui.dropdown(id("reaction set", 0), menu, &labels, group) {
                choice = Some(4 * g);
            }
            let unit = ((tools.w - 98.) / 4.).clamp(27., 36.);
            for (n, value) in values.iter().enumerate().skip(group * 4).take(4) {
                let b = tools.take_left(unit);
                if ui.button(id("image emoji", n), b, value, None, if index == n { Kind::Plain } else { Kind::Ghost }) {
                    choice = Some(n);
                }
            }
        } else {
            choice = ui.dropdown(id("cursor shape", 0), menu, &labels, index);
        }
        tools.take_left(8.);
        if let Some(n) = choice {
            *use_now = values[n].to_string();
            if let Some(k) = self.selected {
                self.remember();
                self.sheet.marks[k].label = values[n].to_string();
            }
        }
    }
}

impl Mark {
    pub(super) fn caption_box(&self, c: &Canvas) -> Rect {
        let k = self.scale();
        let (x, y) = self.a;
        let width = (c.measure(&self.label, Style::Heading) + 22.).max(if self.tool == Tool::Bubble { 90. } else { 34. }) * k;
        rect(x, y, width, 34. * k)
    }
    pub(super) fn tail(&self, c: &Canvas, b: Rect, ink: Colour) {
        if b.has(self.b) {
            return;
        }
        let (x, y) = b.middle();
        let dx = self.b.0 - x;
        let dy = self.b.1 - y;
        let k = 0.5 / (dx.abs() / b.w).max(dy.abs() / b.h);
        let f = 9. * self.scale();
        let u = (x + k * dx).clamp(b.x + f, b.right() - f);
        let v = (y + k * dy).clamp(b.y + f, b.bottom() - f);
        let (a, d) = if dy.abs() * b.w > dx.abs() * b.h { (f, 0.) } else { (0., f) };
        c.shape(&[(u - a, v - d), (u + a, v + d), self.b], ink);
    }
    pub(super) fn overlay(&self, c: &Canvas, background: &Image) {
        let r = self.area();
        match self.tool {
            Tool::Photo => {
                if let Some(photo) = &self.photo
                    && let Ok(pic) = photo.texture(c)
                {
                    c.image_part(&pic, rect(0., 0., photo.width as f32, photo.height as f32), r, 0., 1.);
                }
            }
            Tool::Stamp => {
                if let Some(from) = self.sample {
                    c.image_part(background, from, r, 0., 1.);
                }
            }
            Tool::Emoji => {
                c.placed(self.a.0, self.a.1, 2.2 * self.scale(), || {
                    c.text(rect(-15., -15., 30., 30.), &self.label, Style::Heading, hex(0x212121), Align::Centre)
                });
            }
            Tool::Cursor => c.placed(self.a.0, self.a.1, self.scale(), || cursor(c, &self.label)),
            _ => {}
        }
    }
}

fn cursor(c: &Canvas, shape: &str) {
    let black = hex(0x15161a);
    let white = hex(0xffffff);
    if matches!(shape, "text" | "cross") {
        for (w, ink) in [(4.8, white), (2.4, black)] {
            c.line((0., -6.), (0., 24.), w, ink);
            if shape == "cross" {
                c.line((-14., 9.), (14., 9.), w, ink);
            } else {
                for y in [-6., 24.] {
                    c.line((-5., y), (5., y), w, ink);
                }
            }
        }
        return;
    }
    if shape == "tap" {
        c.disc((0., 0.), 19., hex(0xffac00).fade(0.45));
        c.ring((0., 0.), 19., 2., hex(0xffac00));
    }
    let points = [(0., 0.), (0., 31.), (8., 23.), (14., 36.), (21., 33.), (15., 20.), (26., 20.), (0., 0.)];
    let (ink, line) = if shape == "dark" { (black, white) } else { (white, black) };
    c.shape(&points, ink);
    for s in points.windows(2) {
        c.line(s[0], s[1], 2., line);
    }
}
