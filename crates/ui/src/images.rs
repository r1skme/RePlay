//! Local screenshot tools for saved files. Only the active dialog owns
//! decoded previews. Closing it drops the textures and stops the loader.
mod layout;
mod render;
use crate::{
    app::{Dialog, Shared},
    canvas::*,
    ui::*,
};
use layout::*;
use render::Source;
use replay_core::{i18n, tr};
use replay_engine::shot::Shot;
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
};
use windows::Win32::UI::Input::KeyboardAndMouse::*;

type Prepared = Result<Vec<Source>, String>;
const MAX_IMAGES: usize = 256;
const LIMITS: [u32; 6] = [16384, 3840, 2560, 1920, 1280, 640];

#[derive(Default)]
struct Texture {
    serial: u32,
    quarter: usize,
    image: Option<Image>,
}
impl Texture {
    fn get(&mut self, c: &Canvas, src: &Shot, quarter: usize) -> Result<&Image, String> {
        if self.serial != c.serial || self.quarter != quarter || self.image.is_none() {
            let tmp;
            let shot = if quarter == 0 {
                src
            } else {
                tmp = render::rotate(duplicate(src), quarter);
                &tmp
            };
            self.image = Some(c.load(shot.width, shot.height, &shot.pixels).map_err(|e| e.message())?);
            self.serial = c.serial;
            self.quarter = quarter;
        }
        Ok(self.image.as_ref().unwrap())
    }
}
fn duplicate(src: &Shot) -> Shot {
    Shot { width: src.width, height: src.height, pixels: src.pixels.clone() }
}

pub struct Pictures {
    ready: Receiver<Prepared>,
    stop: Arc<AtomicBool>,
    count: usize,
    sources: Vec<Source>,
    names: Vec<String>,
    cache: Vec<Texture>,
    diff: Option<(Shot, Texture)>,
    opt: Options,
    selected: usize,
    limit: usize,
    custom: String,
    multiple_frames: bool,
}
impl Drop for Pictures {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

pub fn show(s: &mut Shared, paths: Vec<PathBuf>) {
    let count = paths.len();
    if count == 0 {
        return;
    }
    if count > MAX_IMAGES {
        s.complain(tr("Выберите до 256 изображений за раз", "Choose up to 256 images at a time"));
        return;
    }
    let multiple_frames = paths.iter().any(|p| p.extension().is_some_and(|e| ["gif", "tif", "tiff", "webp"].iter().any(|w| e.eq_ignore_ascii_case(w))));
    let (tx, ready) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let closing = stop.clone();
    if let Err(e) = s.try_aside(
        move || {
            crate::gently();
            render::prepare(paths, |_| !closing.load(Ordering::Relaxed))
        },
        move |_, prepared| {
            let _ = tx.send(prepared);
        },
    ) {
        s.complain(e.to_string());
        return;
    }
    s.dialog = Some(Dialog::Images(Box::new(Pictures {
        count,
        ready,
        stop,
        sources: vec![],
        cache: vec![],
        diff: None,
        names: vec![],
        opt: Options::new(count),
        selected: 0,
        limit: 0,
        custom: "1600".into(),
        multiple_frames,
    })));
}

impl Pictures {
    pub fn loaded(&self) -> bool {
        !self.sources.is_empty()
    }

    fn filenames(&mut self) {
        self.names =
            self.sources.iter().enumerate().map(|(n, s)| format!("{} · {}", n + 1, s.file.path.file_name().unwrap_or_default().to_string_lossy())).collect();
    }
    fn swap(&mut self, i: usize, j: usize) {
        self.sources.swap(i, j);
        self.cache.swap(i, j);
        self.filenames();
        self.selected = j;
    }
    fn submit(&self, s: &mut Shared, markup: bool) {
        let mut o = self.opt;
        if o.mode == Mode::Compare {
            o.edge = 16384;
        }
        let files = self.sources.iter().map(|src| src.file.clone()).collect();
        let root = s.c.output.folder.clone();
        let folder = if s.c.shots.subfolder { root.join("Screenshots") } else { root.clone() };
        let clips = s.library.clips.clone();
        s.jobs.add(tr("Обработка снимков", "Processing screenshots"), move |progress| {
            let result = render::run(files, o, &folder, markup, progress);
            if !markup && !result.as_ref().is_err_and(|e| e.is_empty()) {
                let refreshed = crate::library::scan(&root);
                *clips.lock().unwrap() = Arc::new(refreshed);
            }
            result
        });
        s.say(tr("Обработка снимков · Ctrl+J", "Processing screenshots · Ctrl+J"));
    }
    pub(crate) fn panel(&mut self, ui: &mut Ui, s: &mut Shared, mut body: Rect, mut line: Rect) -> bool {
        let t = ui.t;
        let title = body.take_top(34.);
        ui.text(title, tr("Снимки", "Images"), Style::Title, t.text);
        if ui.button(id("pictures cancel", 0), line.take_left(98.), tr("Отмена", "Cancel"), None, Kind::Plain) {
            return false;
        }
        if !self.loaded() {
            match self.ready.try_recv() {
                Ok(Ok(list)) => {
                    self.sources = list;
                    self.cache = (0..self.count).map(|_| Texture::default()).collect();
                    self.filenames();
                }
                Ok(Err(e)) => {
                    s.complain(e);
                    return false;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    s.complain(tr("Не удалось прочитать снимки", "Could not load images"));
                    return false;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ui.c.text(body, tr("Открываем снимки…", "Opening images…"), Style::Body, t.muted, Align::Centre);
                    return true;
                }
            }
        }
        let mut modes = vec![if self.count == 1 { tr("Оформление", "Frame") } else { tr("Коллаж", "Collage") }];
        if self.count == 2 {
            modes.push(tr("Сравнение", "Compare"));
        }
        modes.push(tr("Размер и формат", "Resize & convert"));
        let mut tabs = title;
        let n = match self.opt.mode {
            Mode::Arrange => 0,
            Mode::Compare => 1,
            Mode::Convert => modes.len() - 1,
        };
        if let Some(choice) = ui.segments(id("pictures mode", 0), tabs.take_right(ui.segments_width(&modes) + 38.), &modes, n) {
            self.opt.mode = if choice == 0 {
                Mode::Arrange
            } else if choice == modes.len() - 1 {
                Mode::Convert
            } else {
                Mode::Compare
            };
        }
        body.take_top(22.);
        body.h = line.y - body.y - 20.;
        let mut left = body.take_left(260.);
        body.take_left(24.);
        let min_height = match self.opt.mode {
            Mode::Arrange => 410.,
            Mode::Compare => 346.,
            Mode::Convert => 397.,
        };
        let offset = ui.begin_scroll(id("pictures options", self.opt.mode as usize), left, min_height);
        left = rect(left.x, left.y - offset, left.w - 12., min_height.max(left.h));
        let valid = match self.opt.mode {
            Mode::Arrange => self.arrange(ui, left),
            Mode::Compare => self.compare(ui, left),
            Mode::Convert => self.convert(ui, left),
        };
        ui.end_scroll();
        if let Err(e) = self.preview(ui, body) {
            s.complain(e);
            return false;
        }
        let batch = self.opt.mode == Mode::Convert;
        let save = if batch {
            if self.count == 1 { tr("Сохранить копию", "Save a copy") } else { tr("Сохранить копии", "Save copies") }
        } else {
            tr("Сохранить PNG", "Save PNG")
        };
        let free = ui.enabled;
        ui.enabled = free && valid;
        let done = ui.button(id("pictures save", 0), line.take_right(ui.button_width(save, Some(' ')) + 8.), save, Some('\u{e74e}'), Kind::Primary);
        line.take_right(8.);
        let markup = !batch && ui.button(id("pictures edit", 0), line.take_right(136.), tr("Разметить", "Annotate"), Some('\u{e70f}'), Kind::Plain);
        ui.enabled = free;
        if done || markup {
            self.submit(s, markup);
            return false;
        }
        line.take_left(16.);
        let hint = if self.multiple_frames {
            tr("Сохраним только первый кадр каждого файла", "Only the first frame of each file will be saved")
        } else {
            tr("Копии появятся в библиотеке. Оригиналы сохранятся.", "Copies go to the library. Originals stay intact.")
        };
        ui.text(line, hint, Style::Small, t.muted);
        true
    }
    fn picker(&mut self, ui: &mut Ui, left: &mut Rect, move_files: bool) {
        let mut row = left.take_top(32.);
        if self.count > 1 && move_files {
            let (up, down) = (self.selected > 0, self.selected + 1 < self.count);
            let enabled = ui.enabled;
            ui.enabled = enabled && down;
            if ui.icon_button(id("picture down", 0), row.take_right(30.), '\u{e74b}', tr("Позже", "Move later")) && down {
                self.swap(self.selected, self.selected + 1);
            }
            ui.enabled = enabled && up;
            if ui.icon_button(id("picture up", 0), row.take_right(30.), '\u{e74a}', tr("Раньше", "Move earlier")) && up {
                self.swap(self.selected, self.selected - 1);
            }
            ui.enabled = enabled;
            row.take_right(4.);
        }
        if self.count == 1 {
            ui.text(row, &self.names[0], Style::Strong, ui.t.text);
        } else if let Some(n) = ui.dropdown(id("pictures source", 0), row, &self.names, self.selected) {
            self.selected = n;
        }
        left.take_top(12.);
    }
    fn limit(&mut self, ui: &mut Ui, left: &mut Rect) -> bool {
        let mut row = left.take_top(32.);
        let mut items = vec![tr("Исходный размер", "Original size").into()];
        items.extend(LIMITS[1..].iter().map(|v| format!("{v} px")));
        items.push(tr("Свой размер", "Custom").into());
        if self.limit == LIMITS.len() {
            let field = row.take_right(88.);
            row.take_right(6.);
            ui.field(id("picture max", 0), field, &mut self.custom, "px");
        }
        if let Some(n) = ui.dropdown(id("picture limit", 0), row, &items, self.limit) {
            self.limit = n;
        }
        if let Some(edge) = LIMITS.get(self.limit).copied().or_else(|| self.custom.trim().parse::<u32>().ok().filter(|v| (1..=16384).contains(v))) {
            self.opt.edge = edge;
            true
        } else {
            ui.text(left.take_top(20.), tr("Укажите от 1 до 16 384 px", "Enter 1 to 16,384 px"), Style::Small, ui.t.red);
            false
        }
    }
    fn arrange(&mut self, ui: &mut Ui, mut left: Rect) -> bool {
        self.picker(ui, &mut left, true);
        if self.count > 1 {
            let mut labels = vec![tr("В один ряд", "Single row").into(), tr("В столбик", "Single column").into()];
            for n in 2..=self.count.saturating_sub(1).min(4) {
                labels.push(format!("{} · {n}", tr("Столбцов", "Columns")));
            }
            if let Some(n) = ui.dropdown(id("picture columns", 0), left.take_top(32.), &labels, self.opt.columns) {
                self.opt.columns = n;
            }
            left.take_top(10.);
        }
        let o = &mut self.opt;
        ui.text(left.take_top(22.), tr("Фон", "Background"), Style::SmallStrong, ui.t.muted);
        let colours = left.take_top(32.);
        for (n, label) in
            [tr("Лаванда", "Lavender"), tr("Графит", "Graphite"), tr("Песок", "Sand"), tr("Белый", "White"), tr("Прозрачный", "Transparent")].iter().enumerate()
        {
            let r = rect(colours.x + n as f32 * 42., colours.y, 32., 32.);
            let key = id("picture paper", n);
            let t = ui.control(key, r);
            if t.clicked {
                o.paper = n;
            }
            if n == 4 {
                checker(ui.c, r.inset(5.), 5.5);
            } else {
                ui.c.fill(r.inset(5.), 6., Options { paper: n, ..*o }.background());
            }
            let chosen = n == o.paper;
            ui.c.stroke(
                r.inset(1.),
                8.,
                if chosen { 2. } else { 1. },
                if chosen {
                    ui.t.accent
                } else if t.hot || t.focused {
                    ui.t.text
                } else {
                    ui.t.line
                },
            );
            ui.tip(key, t, r, label);
        }
        left.take_top(8.);
        if self.count > 1 {
            knob(ui, &mut left, tr("Интервал", "Spacing"), &mut o.space, 0., 128., "px");
        }
        knob(ui, &mut left, tr("Поля", "Margins"), &mut o.frame, 0., 160., "px");
        knob(ui, &mut left, tr("Скругление", "Corners"), &mut o.round, 0., 96., "px");
        let mut shadow = left.take_top(32.);
        ui.toggle(id("picture shadow", 0), shadow.take_right(42.), &mut o.shadow);
        ui.text(shadow, tr("Тень", "Shadow"), Style::Body, ui.t.text);
        left.take_top(6.);
        ui.text(left.take_top(24.), tr("Длинная сторона до", "Limit longest side to"), Style::SmallStrong, ui.t.muted);
        self.limit(ui, &mut left)
    }
    fn compare(&mut self, ui: &mut Ui, mut left: Rect) -> bool {
        for (n, src) in self.sources.iter().enumerate() {
            ui.text(left.take_top(26.), &self.names[n], Style::Strong, ui.t.text);
            ui.text(left.take_top(21.), &dimensions(src.file.size), Style::Small, ui.t.muted);
            left.take_top(8.);
        }
        if ui.button(id("pictures swap", 0), left.take_top(32.), tr("Поменять местами", "Swap images"), Some('\u{e8ab}'), Kind::Plain) {
            self.swap(0, 1);
        }
        left.take_top(20.);
        let same = self.sources[0].file.size == self.sources[1].file.size;
        let mut modes = vec![tr("Шторка", "Split").into(), tr("Наложение", "Overlay").into()];
        if same {
            modes.push(tr("Подсветить отличия", "Highlight differences").into());
        }
        if let Some(n) = ui.dropdown(id("pictures view", 0), left.take_top(32.), &modes, self.opt.view as usize) {
            self.opt.view = [View::Split, View::Blend, View::Difference][n];
        }
        left.take_top(14.);
        if self.opt.view != View::Difference {
            let mut part = 100. * self.opt.split;
            knob(
                ui,
                &mut left,
                if self.opt.view == View::Split { tr("Граница", "Divider") } else { tr("Второй снимок", "Second image") },
                &mut part,
                0.,
                100.,
                "%",
            );
            self.opt.split = part * 0.01;
        }
        left.take_top(14.);
        let text = if !same {
            tr("Снимки совмещены по центру. Для подсветки отличий нужны одинаковые размеры.", "Images align at the center. Highlighting requires equal sizes.")
        } else if self.opt.view == View::Difference {
            tr(
                "Чем ярче точка, тем больше изменение. Предпросмотр уменьшен. PNG сравнит исходные пиксели.",
                "Brighter pixels changed more. The preview is scaled. PNG compares original pixels.",
            )
        } else if self.opt.view == View::Split {
            tr("Перетащите границу на снимке. Двойной щелчок вернёт её в центр.", "Drag the divider on the image. Double-click to center it.")
        } else {
            tr("Двигайте ползунок, чтобы проявить второй снимок.", "Move the slider to reveal the second image.")
        };
        ui.c.paragraph(left.x, left.y, left.w, text, Style::Small, ui.t.muted);
        true
    }
    fn convert(&mut self, ui: &mut Ui, mut left: Rect) -> bool {
        self.picker(ui, &mut left, false);
        let src = &self.sources[self.selected];
        ui.text(left.take_top(22.), &format!("{} · {}", dimensions(src.file.size), i18n::bytes(src.file.bytes)), Style::Body, ui.t.muted);
        left.take_top(12.);
        ui.text(left.take_top(24.), tr("Длинная сторона до", "Limit longest side to"), Style::SmallStrong, ui.t.muted);
        let valid = self.limit(ui, &mut left);
        left.take_top(12.);
        ui.text(left.take_top(24.), tr("Повернуть по часовой", "Rotate clockwise"), Style::SmallStrong, ui.t.muted);
        if let Some(n) = ui.segments(id("picture rotate", 0), left.take_top(32.), &["0°", "90°", "180°", "270°"], self.opt.quarter) {
            self.opt.quarter = n;
        }
        left.take_top(12.);
        ui.text(left.take_top(24.), tr("Формат копий", "File format"), Style::SmallStrong, ui.t.muted);
        if let Some(n) = ui.segments(id("picture format", 0), left.take_top(32.), &["PNG", "JPEG"], self.opt.jpeg as usize) {
            self.opt.jpeg = n == 1;
        }
        left.take_top(12.);
        if self.opt.jpeg {
            knob(ui, &mut left, tr("Качество", "Quality"), &mut self.opt.quality, 40., 100., "%");
        }
        left.take_top(8.);
        let text = if self.opt.jpeg {
            tr("Вместо прозрачности будет белый фон.", "Transparent areas will be white.")
        } else {
            tr("Без потерь. Прозрачность сохранится.", "Lossless. Preserves transparency.")
        };
        ui.c.paragraph(left.x, left.y, left.w, text, Style::Small, ui.t.muted);
        valid
    }
    fn preview(&mut self, ui: &mut Ui, mut place: Rect) -> Result<(), String> {
        let t = ui.t;
        let c = ui.c;
        let bottom = place.take_bottom(28.).moved(0., 4.);
        c.fill(place, 8., if t.dark { t.back } else { t.raised });
        let sizes =
            if self.opt.mode == Mode::Convert { vec![self.sources[self.selected].file.size] } else { self.sources.iter().map(|s| s.file.size).collect() };
        let o = if self.opt.mode == Mode::Compare { Options { edge: 16384, ..self.opt } } else { self.opt };
        let plan = Plan::new(&sizes, o);
        let scene = plan.fit(place.inset(22.));
        if o.mode == Mode::Compare && o.view == View::Split {
            let touch = ui.control(id("pictures divider", 0), scene);
            if touch.pressed || touch.held {
                self.opt.split = ((ui.i.mouse.0 - scene.x) / scene.w).clamp(0., 1.);
            }
            if touch.double {
                self.opt.split = 0.5;
            }
            if touch.focused {
                if ui.i.key(VK_LEFT) {
                    self.opt.split = (self.opt.split - 0.01).max(0.);
                }
                if ui.i.key(VK_RIGHT) {
                    self.opt.split = (self.opt.split + 0.01).min(1.);
                }
            }
        }
        let o = Options { split: self.opt.split, ..o };
        if o.background().a == 0. {
            checker(c, scene, 11.);
        } else {
            c.fill(scene, 0., o.background());
        }
        match o.mode {
            Mode::Convert => {
                let image = self.cache[self.selected].get(c, &self.sources[self.selected].proxy, o.quarter)?;
                render::tile(c, scene, &plan, o, 0, image);
            }
            Mode::Compare if o.view == View::Difference => {
                let (shot, cache) = self.diff.get_or_insert_with(|| {
                    let mut diff = duplicate(&self.sources[0].proxy);
                    render::difference(&mut diff, &self.sources[1].proxy);
                    (diff, Texture::default())
                });
                render::tile(c, scene, &plan, o, 0, cache.get(c, shot, 0)?);
            }
            _ => {
                for (i, src) in self.sources.iter().enumerate() {
                    let image = self.cache[i].get(c, &src.proxy, 0)?;
                    render::tile(c, scene, &plan, o, i, image);
                }
            }
        }
        if o.mode == Mode::Compare && o.view == View::Split {
            let x = scene.x + o.split * scene.w;
            let y = scene.middle().1;
            c.line((x, scene.y), (x, scene.bottom()), 4., hex(0).fade(0.25));
            c.line((x, scene.y), (x, scene.bottom()), 2., hex(0xffffff));
            c.disc((x, y), 15., hex(0xffffff));
            c.icon(rect(x - 12., y - 10., 12., 20.), '\u{e76b}', Style::IconSmall, hex(0x171921));
            c.icon(rect(x, y - 10., 12., 20.), '\u{e76c}', Style::IconSmall, hex(0x171921));
        }
        let text = if o.mode == Mode::Convert && self.count > 1 {
            format!("{} {} / {}", tr("Просмотр", "Preview"), self.selected + 1, self.count)
        } else {
            i18n::count(self.count as u64, ["снимок", "снимка", "снимков"], ["image", "images"])
        };
        ui.text(bottom, &text, Style::Small, t.muted);
        let hint = if plan.scale < 1. { format!("{} · {}", tr("Уменьшено", "Scaled down"), dimensions(plan.size)) } else { dimensions(plan.size) };
        c.text(bottom, &hint, Style::SmallStrong, t.text, Align::Right);
        Ok(())
    }
}
pub(crate) fn checker(c: &Canvas, area: Rect, step: f32) {
    c.fill(area, 0., hex(0xdfe3e9));
    c.clip(area);
    let mut n = 0;
    let mut y = area.y;
    while y < area.bottom() {
        let mut x = area.x + step * (n % 2) as f32;
        while x < area.right() {
            c.fill(rect(x, y, step, step), 0., hex(0xbfc4ce));
            x += step * 2.;
        }
        n += 1;
        y += step;
    }
    c.unclip();
}
fn knob(ui: &mut Ui, left: &mut Rect, label: &str, value: &mut f32, low: f32, high: f32, unit: &str) {
    let mut row = left.take_top(38.);
    let suffix = row.take_right(54.);
    ui.text(row.take_left(90.), label, Style::Body, ui.t.text);
    ui.slider(id(label, 111), row, value, low, high);
    ui.c.text(suffix, &format!("{:.0} {unit}", *value), Style::SmallStrong, ui.t.text, Align::Right);
}
fn dimensions((w, h): Size) -> String {
    format!("{w} × {h} px")
}
