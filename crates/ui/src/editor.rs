//! Cuts clips and joins them. The clips themselves never change: everything happens in a new file.

use crate::app::{Go, Page, Shared};
use crate::canvas::*;
use crate::clips::{rate, vendor};
use crate::link::Outcome;
use crate::player::{Cmd, Player, length, locate};
use crate::ui::*;
use crate::window::Waker;
use replay_av::{Info, Part, Render, Shape};
use replay_core::config::{CodecWish, Container, Quality};
use replay_core::{files, i18n, tr};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use windows::Win32::UI::Input::KeyboardAndMouse::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Frame {
    Same,
    Tall,
    Square,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Way {
    /// Without encoding.
    Exact,
    Encode,
    Limit,
    Gif,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Drag {
    /// The left edge of a part, with its length before.
    Left(usize, Part3),
    Right(usize, Part3),
    Move(usize),
}

/// Where a part began and ended when the mouse took it.
type Part3 = (f64, f64, f64);

type Peaks = Arc<Mutex<HashMap<PathBuf, Option<Arc<Vec<u8>>>>>>;
const PEAKS: u32 = 20;
const SHORTEST: f64 = 0.1;

pub struct Editor {
    player: Player,
    waker: Waker,
    parts: Vec<Part>,
    infos: HashMap<PathBuf, Arc<Info>>,
    chosen: usize,
    past: Vec<Vec<Part>>,
    future: Vec<Vec<Part>>,
    /// Percent for every track of its own.
    volumes: Vec<f32>,
    frame: Frame,
    blur: bool,
    place: f32,
    way: Way,
    height: u32,
    codec: CodecWish,
    quality: Quality,
    limit: u32,
    drag: Option<Drag>,
    scrubbing: bool,
    /// Pixels per second, and how far the timeline is moved.
    zoom: f32,
    left: f32,
    frozen: Option<f32>,
    picture: Option<(Image, Image)>,
    canvas: u32,
    size: (u32, u32),
    peaks: Peaks,
    suggestions: Vec<PathBuf>,
}

impl Editor {
    pub fn new(waker: Waker) -> Self {
        Editor {
            player: Player::start(waker),
            waker,
            parts: Vec::new(),
            infos: HashMap::new(),
            chosen: 0,
            past: Vec::new(),
            future: Vec::new(),
            volumes: Vec::new(),
            frame: Frame::Same,
            blur: false,
            place: 0.5,
            way: Way::Exact,
            height: 0,
            codec: CodecWish::Auto,
            quality: Quality::High,
            limit: 10,
            drag: None,
            scrubbing: false,
            zoom: 1.0,
            left: 0.0,
            frozen: None,
            picture: None,
            canvas: 0,
            size: (0, 0),
            peaks: Default::default(),
            suggestions: Vec::new(),
        }
    }

    pub fn parts(&self) -> &[Part] {
        &self.parts
    }

    pub fn time(&self) -> f64 {
        self.player.view.lock().unwrap().time
    }

    pub fn has_picture(&self) -> bool {
        self.picture.is_some()
    }

    pub fn pause(&self) {
        self.player.tell(Cmd::Play(false));
    }

    /// Opens clips. With `best` only what lies around their markers stays.
    pub fn load(&mut self, s: &mut Shared, files: Vec<PathBuf>, best: bool) {
        self.parts.clear();
        self.infos.clear();
        self.past.clear();
        self.future.clear();
        self.volumes.clear();
        (self.chosen, self.zoom, self.left, self.picture) = (0, 1.0, 0.0, None);
        (self.frame, self.way) = (Frame::Same, Way::Exact);
        self.limit = s.c.share.limit_mb;
        let mut list = Vec::new();
        for f in files {
            match self.look(&f) {
                Ok(i) if best => list.extend(around_markers(&i)),
                Ok(i) => list.push(whole(&i)),
                Err(e) => s.complain(format!("{}: {e}", f.file_name().unwrap_or_default().to_string_lossy())),
            }
        }
        self.parts = list;
        self.send(0.0);
    }

    fn look(&mut self, path: &Path) -> Result<Arc<Info>, String> {
        if let Some(i) = self.infos.get(path) {
            return Ok(i.clone());
        }
        let info = Arc::new(replay_av::Reader::open(path).map_err(|e| e.to_string())?.info().clone());
        if info.width == 0 || info.seconds <= 0.0 {
            return Err(tr("В этом файле нет видео", "There is no video in this file").into());
        }
        let tracks = own_tracks(&info);
        if self.volumes.len() < tracks {
            self.volumes.resize(tracks, 1.0);
        }
        self.infos.insert(path.into(), info.clone());
        let (peaks, waker, path) = (self.peaks.clone(), self.waker, path.to_path_buf());
        // Long recordings have no waveform: reading hours of sound would take too long.
        if info.seconds < 1800.0 && !peaks.lock().unwrap().contains_key(&path) {
            peaks.lock().unwrap().insert(path.clone(), None);
            let _ = std::thread::Builder::new().name("peaks".into()).spawn(move || {
                crate::gently();
                let list = replay_av::peaks(&path, 0, PEAKS, &mut || true).unwrap_or_default();
                peaks.lock().unwrap().insert(path, Some(Arc::new(list)));
                waker.wake();
            });
        }
        Ok(info)
    }

    /// Volumes for the tracks in the files: the mix as long as nothing was changed, and the single tracks otherwise.
    fn gains(&self) -> Vec<f32> {
        if self.volumes.len() <= 1 {
            return vec![self.volumes.first().copied().unwrap_or(1.0)];
        }
        if self.volumes.iter().all(|v| *v == 1.0) {
            return vec![1.0];
        }
        std::iter::once(0.0).chain(self.volumes.iter().copied()).collect()
    }

    fn send(&self, t: f64) {
        self.player.tell(Cmd::Gains(self.gains()));
        self.player.tell(Cmd::Parts(self.parts.clone(), t));
    }

    /// Remembers how it was, so that it can be undone.
    fn remember(&mut self) {
        if self.past.last() != Some(&self.parts) {
            self.past.push(self.parts.clone());
            if self.past.len() > 100 {
                self.past.remove(0);
            }
        }
        self.future.clear();
    }

    fn undo(&mut self, back: bool, t: f64) {
        let (from, to) = if back { (&mut self.past, &mut self.future) } else { (&mut self.future, &mut self.past) };
        if let Some(p) = from.pop() {
            to.push(std::mem::replace(&mut self.parts, p));
            self.chosen = self.chosen.min(self.parts.len().saturating_sub(1));
            self.send(t.min(length(&self.parts)));
        }
    }

    fn split(&mut self, t: f64) {
        let Some((n, at)) = locate(&self.parts, t) else { return };
        let p = self.parts[n].clone();
        if at - p.from < SHORTEST || p.to - at < SHORTEST {
            return;
        }
        self.remember();
        self.parts[n].to = at;
        self.parts.insert(n + 1, Part { from: at, ..p });
        self.chosen = n + 1;
        self.send(t);
    }

    /// Takes away everything in the part before or after this moment.
    fn trim(&mut self, t: f64, begin: bool) {
        let Some((n, at)) = locate(&self.parts, t) else { return };
        let p = self.parts[n].clone();
        if (begin && p.to - at < SHORTEST) || (!begin && at - p.from < SHORTEST) {
            return;
        }
        self.remember();
        let start: f64 = self.parts[..n].iter().map(Part::seconds).sum();
        if begin { self.parts[n].from = at } else { self.parts[n].to = at }
        self.chosen = n;
        self.send(if begin { start } else { (start + self.parts[n].seconds() - 0.02).max(start) });
    }

    fn remove(&mut self, t: f64) {
        if self.chosen < self.parts.len() {
            self.remember();
            self.parts.remove(self.chosen);
            self.chosen = self.chosen.min(self.parts.len().saturating_sub(1));
            self.send(t.min(length(&self.parts)));
        }
    }

    pub fn page(&mut self, ui: &mut Ui, s: &mut Shared, r: Rect) {
        if self.parts.is_empty() {
            self.nothing(ui, s, r);
            return;
        }
        let (time, playing, problem, picture) = {
            let mut v = self.player.view.lock().unwrap();
            (v.time, v.playing, v.problem.clone(), v.picture.take())
        };
        if self.canvas != ui.c.serial {
            (self.canvas, self.picture) = (ui.c.serial, None);
            if picture.is_none() {
                self.player.tell(Cmd::Seek(time));
            }
        }
        if let Some((w, h, pixels)) = picture {
            let small = tiny(w, h, &pixels);
            match &self.picture {
                Some((i, b)) if (i.width, i.height) == (w, h) => {
                    let _ = ui.c.refill(i, &pixels);
                    let _ = ui.c.refill(b, &small);
                }
                _ => self.picture = ui.c.load(w, h, &pixels).and_then(|i| Ok((i, ui.c.load(16, 9, &small)?))).ok(),
            }
        }
        let mut area = r;
        let side = area.take_right(286.0);
        let line = area.take_bottom(196.0);
        let tools = area.take_bottom(50.0);
        self.screen(ui, area, &problem, playing);
        self.tools(ui, s, tools, time, playing);
        self.timeline(ui, s, line, time, playing);
        ui.c.hair(side.x, side.y, 0.0, side.h, ui.t.line);
        self.side(ui, s, side);
        self.shortcuts(ui, time, playing);
    }

    fn nothing(&mut self, ui: &mut Ui, s: &mut Shared, r: Rect) {
        let t = ui.t;
        let m = (r.x + r.w / 2.0, r.y + r.h / 2.0 - 70.0);
        ui.c.icon(rect(m.0 - 30.0, m.1 - 30.0, 60.0, 60.0), '\u{E8C6}', Style::IconLarge, t.muted);
        ui.c.text(rect(r.x, m.1 + 34.0, r.w, 24.0), tr("Выберите, что монтировать", "Choose what to edit"), Style::Heading, t.text, Align::Centre);
        ui.c.text(rect(r.x, m.1 + 60.0, r.w, 20.0), tr("Отметьте один или несколько клипов или перетащите файл сюда.", "Choose one or more clips, or drop a file here."), Style::Body, t.muted, Align::Centre);
        let (a, b) = (tr("К клипам", "Go to the clips"), tr("Последний клип", "The latest clip"));
        let (wa, wb) = (ui.button_width(a, None) + 16.0, ui.button_width(b, None) + 16.0);
        let x = m.0 - (wa + wb + 8.0) / 2.0;
        if ui.button(id("to clips", 0), rect(x, m.1 + 98.0, wa, 36.0), a, None, Kind::Plain) {
            s.go = Some(Go::Page(Page::Clips));
        }
        let newest = s.library.list().iter().find(|c| c.kind == crate::library::Kind::Video).map(|c| c.path.clone());
        if ui.button_on(id("to newest", 0), rect(x + wa + 8.0, m.1 + 98.0, wb, 36.0), b, None, Kind::Primary, newest.is_some()) {
            s.go = newest.map(|p| Go::Edit(vec![p]));
        }
    }

    /// The shape of the finished video.
    fn shape(&self, i: &Info) -> f32 {
        match self.frame {
            Frame::Same => i.width as f32 / i.height.max(1) as f32,
            Frame::Tall => 9.0 / 16.0,
            Frame::Square => 1.0,
        }
    }

    fn first(&self) -> Arc<Info> {
        self.parts.first().and_then(|p| self.infos.get(&p.path)).cloned().unwrap_or_default()
    }

    fn screen(&mut self, ui: &mut Ui, r: Rect, problem: &str, playing: bool) {
        let t = ui.t;
        ui.c.fill(r, 0.0, if t.dark { hex(0x0B0C0D) } else { hex(0xE4E2DC) });
        let room = r.inset(14.0);
        let shape = self.shape(&self.first());
        let w = room.w.min(room.h * shape);
        let b = room.centred(w, w / shape);
        let size = ((b.w * ui.c.scale) as u32, (b.h * ui.c.scale) as u32);
        // A cut picture needs more than it shows.
        let size = if self.frame == Frame::Same { size } else { (size.1 * 2, size.1) };
        if size != self.size {
            self.size = size;
            self.player.tell(Cmd::Size(size.0.min(1920), size.1.min(1080)));
        }
        ui.c.fill(b, 4.0, hex(0));
        if let Some((i, small)) = &self.picture {
            let (iw, ih) = (i.width as f32, i.height as f32);
            if self.frame != Frame::Same && !self.blur {
                // The part that stays.
                let part = if iw / ih > shape { let w = ih * shape; rect((iw - w) * self.place, 0.0, w, ih) } else { let h = iw / shape; rect(0.0, (ih - h) / 2.0, iw, h) };
                ui.c.image_part(i, part, b, 4.0, 1.0);
            } else {
                let scale = (b.w / iw).min(b.h / ih);
                let inner = b.centred(iw * scale, ih * scale);
                if self.blur && self.frame != Frame::Same {
                    ui.c.image(small, b, 4.0, 0.5);
                }
                ui.c.image_part(i, rect(0.0, 0.0, iw, ih), inner, if inner.w > b.w - 1.0 && inner.h > b.h - 1.0 { 4.0 } else { 0.0 }, 1.0);
            }
        }
        if !problem.is_empty() {
            ui.c.text(b, problem, Style::Body, hex(0xFFFFFF), Align::Centre);
        }
        if ui.touch(id("screen", 0), b).clicked {
            self.player.tell(Cmd::Play(!playing));
        }
    }

    fn tools(&mut self, ui: &mut Ui, s: &mut Shared, r: Rect, time: f64, playing: bool) {
        let t = ui.t;
        let mut line = r.pad(12.0, 8.0);
        if ui.icon_button(id("play", 0), line.take_left(36.0), if playing { '\u{E769}' } else { '\u{E768}' }, if playing { tr("Пауза · Пробел", "Pause · Space") } else { tr("Смотреть · Пробел", "Play · Space") }) {
            self.player.tell(Cmd::Play(!playing));
        }
        line.take_left(8.0);
        let text = format!("{} / {}", fine(time), fine(length(&self.parts)));
        ui.text(line.take_left(132.0), &text, Style::Body, t.text);
        let button = |ui: &mut Ui, line: &mut Rect, n: usize, glyph: char, tip: &str| ui.icon_button(id("tool", n), line.take_left(36.0), glyph, tip);
        if button(ui, &mut line, 0, '\u{E8C6}', tr("Разрезать здесь · S", "Cut here · S")) {
            self.split(time);
        }
        if button(ui, &mut line, 1, '\u{E892}', tr("Начать отсюда · I", "Begin here · I")) {
            self.trim(time, true);
        }
        if button(ui, &mut line, 2, '\u{E893}', tr("Закончить здесь · O", "End here · O")) {
            self.trim(time, false);
        }
        if button(ui, &mut line, 3, '\u{E74D}', tr("Убрать кусок · Delete", "Remove the part · Delete")) {
            self.remove(time);
        }
        line.take_left(8.0);
        if !self.past.is_empty() && button(ui, &mut line, 4, '\u{E7A7}', tr("Отменить · Ctrl+Z", "Undo · Ctrl+Z")) {
            self.undo(true, time);
        }
        if !self.future.is_empty() && button(ui, &mut line, 5, '\u{E7A6}', tr("Вернуть · Ctrl+Y", "Redo · Ctrl+Y")) {
            self.undo(false, time);
        }

        let add = tr("Добавить", "Add");
        let w = ui.button_width(add, Some(' '));
        let b = line.take_right(w);
        if ui.button(id("add", 0), b, add, Some('\u{E710}'), Kind::Plain) {
            let list = s.library.list();
            self.suggestions = list.iter().filter(|c| c.kind == crate::library::Kind::Video).take(10).map(|c| c.path.clone()).collect();
            let mut names: Vec<String> = list.iter().filter(|c| c.kind == crate::library::Kind::Video).take(10).map(|c| format!("{}, {}:{:02}", c.title, c.when.hour, c.when.minute)).collect();
            if !names.is_empty() {
                names.push("-".into());
            }
            names.push(tr("Выбрать файл…", "Choose a file…").into());
            ui.open_menu(id("add menu", 0), b, names, usize::MAX);
        }
        if let Some(n) = ui.chosen(id("add menu", 0)) {
            match self.suggestions.get(n).cloned() {
                Some(p) => self.append(s, &p),
                None => {
                    let (owner, folder) = (s.waker, s.c.output.folder.clone());
                    let wanted = PICKED.clone();
                    s.aside(move || crate::settings::pick_path(owner.handle(), &folder, false, &[(tr("Видео", "Videos"), "*.mp4;*.mkv;*.mov;*.webm")]), move |_, p| *wanted.lock().unwrap() = p);
                }
            }
        }
        if let Some(p) = PICKED.lock().unwrap().take() {
            self.append(s, &p);
        }
        line.take_right(8.0);
        let marks: usize = self.parts.iter().map(|p| self.markers(p).len()).sum();
        if marks > 0 {
            let best = tr("Вокруг меток", "Around markers");
            let w = ui.button_width(best, Some(' '));
            if line.w > w {
                let b = line.take_right(w);
                if ui.button(id("best", 0), b, best, Some('\u{E7C1}'), Kind::Plain) {
                    self.remember();
                    let mut files: Vec<PathBuf> = Vec::new();
                    for p in &self.parts {
                        if !files.contains(&p.path) {
                            files.push(p.path.clone());
                        }
                    }
                    self.parts = files.iter().filter_map(|f| self.infos.get(f)).flat_map(|i| around_markers(i)).collect();
                    self.chosen = 0;
                    self.send(0.0);
                }
                line.take_right(8.0);
            }
        }
        if let Some(p) = self.parts.get(self.chosen) {
            let speeds = [0.25, 0.5, 0.75, 1.0, 1.5, 2.0, 4.0, 8.0];
            let names: Vec<String> = speeds.iter().map(|s| format!("{}×", if i18n::is_russian() { s.to_string().replace('.', ",") } else { s.to_string() })).collect();
            let current = speeds.iter().position(|s| *s == p.speed).unwrap_or(3);
            if line.w > 92.0
                && let Some(n) = ui.dropdown(id("speed", 0), line.take_right(84.0), &names, current)
            {
                self.remember();
                self.parts[self.chosen].speed = speeds[n];
                let start: f64 = self.parts[..self.chosen].iter().map(Part::seconds).sum();
                self.send(start);
            }
        }
    }

    fn append(&mut self, s: &mut Shared, path: &Path) {
        match self.look(path) {
            Ok(i) => {
                self.remember();
                let t = length(&self.parts);
                self.parts.push(whole(&i));
                self.chosen = self.parts.len() - 1;
                self.send(t);
            }
            Err(e) => s.complain(e),
        }
    }

    /// Markers inside of a part, in seconds of the clip.
    fn markers(&self, p: &Part) -> Vec<(f64, String)> {
        self.infos.get(&p.path).map(|i| i.chapters.iter().filter(|c| c.0 > 0.01 && c.0 >= p.from && c.0 < p.to).cloned().collect()).unwrap_or_default()
    }

    fn timeline(&mut self, ui: &mut Ui, s: &mut Shared, r: Rect, time: f64, playing: bool) {
        let t = ui.t;
        ui.c.hair(r.x, r.y, r.w, 0.0, t.line);
        let view = rect(r.x + 16.0, r.y + 1.0, r.w - 32.0, r.h - 1.0);
        let total = length(&self.parts).max(0.1);
        let fit = (view.w - 2.0) / total as f32;
        if r.has(ui.i.mouse) && ui.enabled && ui.i.wheel != 0.0 {
            if ui.i.ctrl {
                // The moment under the mouse stays where it is.
                let under = (ui.i.mouse.0 - view.x + self.left) / (fit * self.zoom);
                self.zoom = (self.zoom * 1.25f32.powf(ui.i.wheel)).clamp(1.0, (400.0 / fit).max(1.0));
                self.left = under * fit * self.zoom - (ui.i.mouse.0 - view.x);
            } else {
                self.left -= ui.i.wheel * 80.0;
            }
        }
        let scale = self.frozen.unwrap_or(fit * self.zoom);
        self.left = self.left.clamp(0.0, (total as f32 * scale - view.w + 2.0).max(0.0));
        if playing && self.zoom > 1.0 {
            let x = time as f32 * scale - self.left;
            if x > view.w * 0.9 || x < 0.0 {
                self.left = time as f32 * scale - view.w * 0.1;
            }
        }
        let left = self.left;
        let x_of = |seconds: f64| view.x + seconds as f32 * scale - left;
        let time_at = |x: f32| ((x - view.x + left) / scale) as f64;

        // Ruler
        let ruler = rect(view.x, view.y + 6.0, view.w, 24.0);
        ui.push_clip(rect(r.x, r.y, r.w, r.h));
        let step = [0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 1800.0, 3600.0].into_iter().find(|s| *s as f32 * scale > 74.0).unwrap_or(7200.0);
        let mut mark = (time_at(view.x) / step).floor() * step;
        while x_of(mark) < view.right() {
            let x = x_of(mark);
            if x >= view.x - 1.0 && mark <= total + 0.001 && x + 30.0 < view.right() {
                ui.c.hair(x, ruler.bottom() - 6.0, 0.0, 5.0, t.muted.fade(0.6));
                let text = if step < 1.0 { fine(mark) } else { i18n::clock(mark) };
                ui.text(rect(x + 4.0, ruler.y, 70.0, 16.0), &text, Style::Small, t.muted);
            }
            mark += step;
        }

        // Parts
        let strip = rect(view.x, ruler.bottom() + 4.0, view.w, 112.0);
        let mut begin = 0.0;
        let parts = self.parts.clone();
        let mut change = None;
        let mut moving = None;
        for (n, p) in parts.iter().enumerate() {
            let seconds = p.seconds();
            let mut b = rect(x_of(begin), strip.y, (seconds as f32 * scale).max(4.0), strip.h);
            if let Some(Drag::Left(k, was)) = self.drag {
                // The right edge stays under the eyes while the left one moves.
                let gained = ((p.from - was.0) / p.speed) as f32 * scale;
                if n >= k {
                    b.x += gained;
                }
            }
            begin += seconds;
            if b.right() < view.x - 20.0 || b.x > view.right() + 20.0 {
                continue;
            }
            let on = n == self.chosen;
            let inner = rect(b.x + 1.0, b.y, (b.w - 2.0).max(2.0), b.h);
            let dragged = matches!(self.drag, Some(Drag::Move(k)) if k == n);
            if dragged {
                moving = Some((n, inner));
                ui.c.fill(inner, 6.0, t.panel.fade(0.5));
                continue;
            }
            self.part(ui, s, p, inner, view, on);

            // Edges first, because they lie above the rest.
            let grip = 9.0f32.min(inner.w / 3.0);
            let (gl, gr) = (rect(inner.x - 2.0, inner.y, grip + 2.0, inner.h), rect(inner.right() - grip, inner.y, grip + 2.0, inner.h));
            let (tl, tr_, body) = (ui.touch(id("grip left", n), gl), ui.touch(id("grip right", n), gr), ui.touch(id("part", n), inner));
            if tl.hot || tr_.hot || tl.held || tr_.held {
                ui.s.pointer = Pointer::Across;
            }
            if tl.pressed || tr_.pressed {
                self.remember();
                self.chosen = n;
                self.frozen = Some(scale);
                let was = (p.from, p.to, begin - seconds);
                self.drag = Some(if tl.pressed { Drag::Left(n, was) } else { Drag::Right(n, was) });
            }
            if body.pressed && !tl.pressed && !tr_.pressed {
                self.chosen = n;
                self.player.tell(Cmd::Seek(time_at(ui.i.mouse.0).clamp(0.0, total)));
            }
            if body.held && self.drag.is_none() && ui.dragged().0.abs() > 8.0 {
                if parts.len() > 1 {
                    self.remember();
                    self.frozen = Some(scale);
                    self.drag = Some(Drag::Move(n));
                } else {
                    self.player.tell(Cmd::Drag(time_at(ui.i.mouse.0).clamp(0.0, total)));
                    self.scrubbing = true;
                }
            }
        }

        // What the mouse does with them
        let moved = (ui.dragged().0 / scale) as f64;
        match self.drag {
            Some(Drag::Left(n, was)) => {
                let p = &mut self.parts[n];
                let to = (was.0 + moved * p.speed).clamp(0.0, was.1 - SHORTEST);
                if to != p.from {
                    p.from = to;
                    change = Some(was.2);
                }
            }
            Some(Drag::Right(n, was)) => {
                let most = self.infos.get(&self.parts[n].path).map_or(was.1, |i| i.seconds);
                let p = &mut self.parts[n];
                let to = (was.1 + moved * p.speed).clamp(was.0 + SHORTEST, most.max(was.0 + SHORTEST));
                if to != p.to {
                    p.to = to;
                    change = Some((was.2 + p.seconds() - 0.01).max(0.0));
                }
            }
            Some(Drag::Move(n)) => {
                let Some((_, b)) = moving else { self.drag = None; return ui.pop_clip() };
                let ghost = b.moved(ui.dragged().0, -6.0);
                // Before which part it would come to lie.
                let middle = ghost.x + ghost.w / 2.0;
                let mut place = 0;
                let mut at = 0.0;
                for (k, p) in parts.iter().enumerate() {
                    if k != n && middle > x_of(at + p.seconds() / 2.0) {
                        place = if k > n { k } else { k + 1 };
                    }
                    at += p.seconds();
                }
                let gap: f64 = parts.iter().enumerate().filter(|(k, _)| *k != n).map(|(_, p)| p.seconds()).take(place).sum();
                let gap = gap + if place > n { parts[n].seconds() } else { 0.0 };
                ui.c.fill(rect(x_of(gap) - 1.5, strip.y - 4.0, 3.0, strip.h + 8.0), 1.5, t.accent);
                self.part(ui, s, &parts[n], ghost, view, true);
                if ui.i.released || !ui.i.down {
                    let p = self.parts.remove(n);
                    self.parts.insert(place.min(self.parts.len()), p);
                    self.chosen = place.min(self.parts.len() - 1);
                    (self.drag, self.frozen) = (None, None);
                    let start: f64 = self.parts[..self.chosen].iter().map(Part::seconds).sum();
                    self.send(start);
                    ui.s.again = true;
                }
            }
            None => {}
        }
        if let Some(t) = change {
            self.player.tell(Cmd::Parts(self.parts.clone(), t));
            self.player.tell(Cmd::Drag(t));
        }
        if matches!(self.drag, Some(Drag::Left(..) | Drag::Right(..))) && (ui.i.released || !ui.i.down) {
            let to = match self.drag {
                Some(Drag::Left(_, was)) => was.2,
                Some(Drag::Right(n, was)) => (was.2 + self.parts[n].seconds() - 0.01).max(0.0),
                _ => 0.0,
            };
            (self.drag, self.frozen) = (None, None);
            self.send(to);
            ui.s.again = true;
        }

        // The place that is shown
        let scrub = ui.touch(id("ruler", 0), rect(r.x, ruler.y - 6.0, r.w, ruler.h + 8.0));
        if scrub.pressed || scrub.held {
            self.scrubbing = true;
            self.player.tell(Cmd::Drag(time_at(ui.i.mouse.0).clamp(0.0, total)));
        }
        if self.scrubbing && !ui.i.down {
            self.scrubbing = false;
            self.player.tell(Cmd::Seek(time));
        }
        let x = x_of(time.min(total)).clamp(view.x - 1.0, view.right() + 1.0);
        ui.c.fill(rect(x - 0.75, ruler.y + 8.0, 1.5, strip.bottom() - ruler.y - 2.0), 0.0, t.text);
        ui.c.shape(&[(x - 5.5, ruler.y + 4.0), (x + 5.5, ruler.y + 4.0), (x + 5.5, ruler.y + 9.0), (x, ruler.y + 15.0), (x - 5.5, ruler.y + 9.0)], t.text);

        // Markers of the recorder
        let mut begin = 0.0;
        for p in &parts {
            for (at, name) in self.markers(p) {
                let x = x_of(begin + (at - p.from) / p.speed);
                if x < view.x || x > view.right() {
                    continue;
                }
                let b = rect(x - 7.0, strip.y - 8.0, 14.0, 16.0);
                ui.c.shape(&[(x, strip.y - 6.0), (x + 5.0, strip.y - 1.0), (x, strip.y + 4.0), (x - 5.0, strip.y - 1.0)], t.accent);
                let touch = ui.touch(id("marker", (at * 100.0) as usize), b);
                ui.tip(id("marker", (at * 100.0) as usize), touch, b, &name);
                if touch.clicked {
                    self.player.tell(Cmd::Seek(begin + (at - p.from) / p.speed));
                }
            }
            begin += p.seconds();
        }
        ui.pop_clip();
        if self.zoom > 1.0 {
            let all = total as f32 * scale;
            let bar = rect(view.x, r.bottom() - 9.0, view.w, 3.0);
            ui.c.fill(rect(bar.x + bar.w * left / all, bar.y, bar.w * (view.w / all).min(1.0), 3.0), 1.5, t.muted.fade(0.5));
        }
    }

    /// One part on the timeline: its pictures and its sound.
    fn part(&mut self, ui: &mut Ui, s: &mut Shared, p: &Part, b: Rect, view: Rect, on: bool) {
        let t = ui.t;
        ui.c.fill(b, 6.0, t.panel);
        let seen = b.common(rect(view.x - 16.0, b.y, view.w + 32.0, b.h));
        let pictures = rect(b.x, b.y, b.w, 72.0);
        let info = self.infos.get(&p.path).cloned().unwrap_or_default();
        let each = pictures.h * info.width.max(16) as f32 / info.height.max(9) as f32;
        ui.push_clip(seen);
        let per = (p.to - p.from) / b.w as f64;
        let mut x = b.x;
        while x < b.right() {
            if x + each > seen.x && x < seen.right() {
                // The same few moments for every zoom, so most pictures are there already.
                let at = p.from + (x - b.x) as f64 * per;
                let grid = [0.5, 1.0, 2.0, 5.0, 10.0, 30.0, 60.0].into_iter().find(|g| *g >= each as f64 * per * 0.7).unwrap_or(120.0);
                let at = (at / grid).round() * grid;
                if let Some(i) = s.thumbs.moment(&p.path, at.min(info.seconds)) {
                    let w = each.min(b.right() - x);
                    let part = rect(0.0, 0.0, i.width as f32 * w / each, i.height as f32);
                    ui.c.image_part(i, part, rect(x, pictures.y, w, pictures.h), 0.0, 1.0);
                }
            }
            x += each;
        }
        let wave = rect(b.x, pictures.bottom(), b.w, b.h - pictures.h);
        ui.c.fill(wave, 0.0, t.panel);
        let peaks = self.peaks.lock().unwrap().get(&p.path).cloned().flatten();
        if let Some(list) = peaks.filter(|l| !l.is_empty()) {
            let middle = wave.y + wave.h / 2.0;
            let mut x = seen.x.max(b.x + 2.0);
            while x < seen.right().min(b.right() - 2.0) {
                let (a, z) = (p.from + (x - b.x) as f64 * per, p.from + (x + 3.0 - b.x) as f64 * per);
                let (a, z) = ((a * PEAKS as f64) as usize, (z * PEAKS as f64) as usize);
                let most = list.get(a.min(list.len() - 1)..=z.min(list.len() - 1)).and_then(|l| l.iter().max()).copied().unwrap_or(0);
                let h = (most as f32 / 255.0).sqrt() * (wave.h / 2.0 - 4.0);
                ui.c.fill(rect(x, middle - h.max(0.5), 2.0, h.max(0.5) * 2.0), 1.0, if on { t.text.fade(0.75) } else { t.muted.fade(0.8) });
                x += 3.0;
            }
        }
        if p.speed != 1.0 {
            let text = format!("{}×", if i18n::is_russian() { p.speed.to_string().replace('.', ",") } else { p.speed.to_string() });
            let w = ui.c.measure(&text, Style::SmallStrong) + 12.0;
            let tag = rect(b.x + 12.0, b.y + 6.0, w, 20.0);
            ui.c.fill(tag, 4.0, hex(0x0B0C0D).fade(0.75));
            ui.c.text(tag, &text, Style::SmallStrong, hex(0xFFFFFF), Align::Centre);
        }
        ui.pop_clip();
        if on {
            ui.c.stroke(b, 6.0, 2.0, t.accent);
            for x in [b.x, b.right() - 7.0] {
                if b.w > 24.0 {
                    ui.c.fill(rect(x, b.y, 7.0, b.h), 3.0, t.accent);
                    ui.c.fill(rect(x + 2.75, b.y + b.h / 2.0 - 9.0, 1.5, 18.0), 0.7, t.on_accent);
                }
            }
        }
    }

    fn shortcuts(&mut self, ui: &mut Ui, time: f64, playing: bool) {
        if !ui.enabled || ui.is_editing() {
            return;
        }
        let i = ui.i;
        if i.key(VK_SPACE) && !ui.has_key_focus() || i.keys.iter().any(|k| k.0 == b'K' as u16) {
            self.player.tell(Cmd::Play(!playing));
        }
        for (code, shift, ctrl) in i.keys.clone() {
            let many = if shift { 10 } else { 1 };
            match VIRTUAL_KEY(code) {
                VK_LEFT if ctrl => self.player.tell(Cmd::Seek((time - 1.0).max(0.0))),
                VK_RIGHT if ctrl => self.player.tell(Cmd::Seek(time + 1.0)),
                VK_LEFT => self.player.tell(Cmd::Step(-many)),
                VK_RIGHT => self.player.tell(Cmd::Step(many)),
                VK_HOME => self.player.tell(Cmd::Seek(0.0)),
                VK_END => self.player.tell(Cmd::Seek(length(&self.parts))),
                VK_DELETE | VK_BACK => self.remove(time),
                VK_S if !ctrl => self.split(time),
                VK_I => self.trim(time, true),
                VK_O => self.trim(time, false),
                VK_Z if ctrl => self.undo(!shift, time),
                VK_Y if ctrl => self.undo(false, time),
                _ => {}
            }
        }
    }

    /// Why it can't be done without encoding, if so.
    fn obstacle(&self) -> Option<&'static str> {
        if self.frame != Frame::Same {
            return Some(tr("Меняется кадр", "The shape changes"));
        }
        if self.parts.iter().any(|p| p.speed != 1.0) {
            return Some(tr("Меняется скорость", "The speed changes"));
        }
        if self.volumes.iter().any(|v| *v != 1.0) {
            return Some(tr("Меняется громкость", "The volume changes"));
        }
        let first = self.first();
        let same = |i: &Info| (i.width, i.height, &i.codec, i.ten_bit, i.sound.len()) == (first.width, first.height, &first.codec, first.ten_bit, first.sound.len());
        if !self.parts.iter().all(|p| self.infos.get(&p.path).is_some_and(|i| same(i))) {
            return Some(tr("Клипы разные", "The clips differ"));
        }
        None
    }

    /// The size and rate that an encoded file would get.
    fn output(&self) -> ((u32, u32), f64) {
        let i = self.first();
        let fps = self.parts.iter().filter_map(|p| self.infos.get(&p.path)).map(|i| i.rate()).fold(1.0, f64::max);
        let shape = self.shape(&i) as f64;
        // The short side of the video stays what it was.
        let short = i.width.min(i.height).max(2);
        let short = if self.height > 0 { self.height.min(short) } else { short };
        let even = |v: f64| (v / 2.0).round() as u32 * 2;
        let size = if shape >= 1.0 { (even(short as f64 * shape), even(short as f64)) } else { (even(short as f64), even(short as f64 / shape)) };
        // What encoders can take.
        let most = size.0.max(size.1);
        let size = if most > 4096 && self.way != Way::Exact { (even(size.0 as f64 * 4096.0 / most as f64), even(size.1 as f64 * 4096.0 / most as f64)) } else { size };
        (size, fps.min(240.0))
    }

    fn side(&mut self, ui: &mut Ui, s: &mut Shared, r: Rect) {
        let t = ui.t;
        let inner = r.pad(20.0, 0.0);
        let (x, w) = (inner.x, inner.w);
        let mut y = r.y + 18.0;
        let heading = |ui: &Ui, y: &mut f32, text: &str| {
            ui.text(rect(x, *y, w, 20.0), text, Style::SmallStrong, t.muted);
            *y += 26.0;
        };

        heading(ui, &mut y, tr("Кадр", "Shape"));
        let shapes = [tr("Как есть", "As it is"), "9:16", "1:1"];
        let current = [Frame::Same, Frame::Tall, Frame::Square].iter().position(|f| *f == self.frame).unwrap();
        if let Some(n) = ui.segments(id("shape", 0), rect(x, y, w, 34.0), &shapes, current) {
            self.frame = [Frame::Same, Frame::Tall, Frame::Square][n];
        }
        y += 42.0;
        if self.frame != Frame::Same {
            if let Some(n) = ui.segments(id("fill", 0), rect(x, y, w, 34.0), &[tr("Обрезать", "Crop"), tr("С размытием", "Blurred edges")], self.blur as usize) {
                self.blur = n == 1;
            }
            y += 40.0;
            if !self.blur {
                ui.slider(id("place", 0), rect(x - 7.0, y, w + 14.0, 28.0), &mut self.place, 0.0, 1.0);
                y += 34.0;
            }
        }
        y += 12.0;

        heading(ui, &mut y, tr("Громкость", "Volume"));
        let info = self.first();
        let own = own_tracks(&info);
        if self.volumes.is_empty() {
            ui.text(rect(x, y, w, 20.0), tr("В клипе нет звука", "The clip has no sound"), Style::Body, t.muted);
            y += 28.0;
        }
        for n in 0..self.volumes.len().min(6) {
            let track = if own > 1 { n + 1 } else { n };
            let name = info.sound.get(track).map(|s| s.title.clone()).filter(|t| !t.is_empty()).unwrap_or_else(|| if self.volumes.len() == 1 { tr("Весь звук", "All sound").into() } else { format!("{} {}", tr("Дорожка", "Track"), n + 1) });
            ui.text(rect(x, y, 92.0, 28.0), &name, Style::Body, t.text);
            let mut v = self.volumes[n] * 100.0;
            if ui.slider(id("gain", n), rect(x + 92.0, y, w - 92.0 - 46.0, 28.0), &mut v, 0.0, 200.0) {
                // Comes to rest at the middle, so the mix can be used again.
                self.volumes[n] = if (v - 100.0).abs() < 6.0 { 1.0 } else { (v / 5.0).round() * 0.05 };
                self.player.tell(Cmd::Gains(self.gains()));
            }
            ui.c.text(rect(x + w - 44.0, y, 44.0, 28.0), &format!("{:.0} %", self.volumes[n] * 100.0), Style::Small, t.muted, Align::Right);
            y += 32.0;
        }
        y += 14.0;

        heading(ui, &mut y, tr("Сохранить как", "Save as"));
        let obstacle = self.obstacle();
        if obstacle.is_some() && self.way == Way::Exact {
            self.way = Way::Encode;
        }
        let (size, fps) = self.output();
        let seconds = length(&self.parts);
        let about_exact = obstacle.map_or(tr("Мгновенно, качество не меняется", "At once, and nothing is lost").to_string(), |o| format!("{o}: {}", tr("нужно кодировать", "has to be encoded")));
        let ways = [
            (Way::Exact, tr("Без потерь", "Lossless"), about_exact),
            (Way::Encode, tr("Новое видео", "New video"), format!("{}×{}, {:.0} FPS", size.0, size.1, fps)),
            (Way::Limit, tr("Под размер", "Limited size"), format!("{} {} {}", tr("Не больше", "At most"), self.limit, tr("МБ", "MB"))),
            (Way::Gif, "GIF", if seconds > 60.0 { tr("Только до минуты", "Up to a minute only").into() } else { tr("Для чатов, без звука", "For chats, without sound").into() }),
        ];
        for (n, (way, name, about)) in ways.into_iter().enumerate() {
            let b = rect(x - 8.0, y, w + 16.0, 44.0);
            let can = !(way == Way::Exact && obstacle.is_some() || way == Way::Gif && seconds > 60.0);
            let was = ui.enabled;
            ui.enabled &= can;
            let touch = ui.touch(id("way", n), b);
            ui.enabled = was;
            let on = self.way == way;
            let h = ui.ease(id("way", n), if on { 1.0 } else if touch.hot { 0.6 } else { 0.0 });
            ui.c.fill(b, 6.0, t.raised.fade(h));
            let ink = if can { 1.0 } else { 0.45 };
            let dot = (b.x + 16.0, b.y + 22.0);
            ui.c.ring(dot, 7.0, 1.5, if on { t.accent } else { t.muted.fade(ink) });
            if on {
                ui.c.disc(dot, 3.5, t.accent);
            }
            ui.text(rect(b.x + 34.0, b.y + 4.0, b.w - 40.0, 20.0), name, Style::Strong, t.text.fade(ink));
            ui.text(rect(b.x + 34.0, b.y + 22.0, b.w - 40.0, 18.0), &about, Style::Small, t.muted.fade(ink.max(0.7)));
            if touch.hot {
                ui.s.pointer = Pointer::Hand;
            }
            if touch.pressed {
                self.way = way;
            }
            y += 46.0;
        }
        y += 8.0;
        let bottom = r.bottom() - 62.0;
        let half = (w - 8.0) / 2.0;
        if y + 34.0 < bottom {
            match self.way {
                Way::Encode => {
                    let i = self.first();
                    let short = i.width.min(i.height);
                    let heights: Vec<u32> = std::iter::once(0).chain([2160, 1440, 1080, 720, 480].into_iter().filter(|h| *h < short)).collect();
                    let names: Vec<String> = heights.iter().map(|h| if *h == 0 { tr("Размер клипа", "As the clip").into() } else { format!("{h}p") }).collect();
                    if let Some(n) = ui.dropdown(id("height", 0), rect(x, y, half, 34.0), &names, heights.iter().position(|h| *h == self.height).unwrap_or(0)) {
                        self.height = heights[n];
                    }
                    let codecs = [(CodecWish::Auto, tr("Кодек: авто", "Codec: auto")), (CodecWish::H264, "H.264"), (CodecWish::Hevc, "HEVC"), (CodecWish::Av1, "AV1")];
                    let names: Vec<String> = codecs.iter().map(|c| c.1.to_string()).collect();
                    if let Some(n) = ui.dropdown(id("codec2", 0), rect(x + half + 8.0, y, half, 34.0), &names, codecs.iter().position(|c| c.0 == self.codec).unwrap_or(0)) {
                        self.codec = codecs[n].0;
                    }
                }
                Way::Limit => {
                    let limits = [5, 10, 25, 50, 100, 200, 500];
                    let names: Vec<String> = limits.iter().map(|n| format!("{n} {}", tr("МБ", "MB"))).collect();
                    if let Some(n) = ui.dropdown(id("limit2", 0), rect(x, y, w, 34.0), &names, limits.iter().position(|l| *l == self.limit).unwrap_or(usize::MAX)) {
                        self.limit = limits[n];
                    }
                }
                _ => {}
            }
        }
        let save = tr("Сохранить", "Save");
        if ui.button(id("export", 0), rect(x, bottom + 6.0, w, 40.0), save, Some('\u{E74E}'), Kind::Primary) {
            self.export(s);
        }
    }

    fn export(&mut self, s: &mut Shared) {
        self.pause();
        let first = self.first();
        let folder = first.path.parent().map(Path::to_path_buf).unwrap_or_else(|| s.c.output.folder.clone());
        let stem = first.path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let several = self.infos.len() > 1;
        let name = format!("{stem} - {}", if several { tr("монтаж", "montage") } else { tr("фрагмент", "cut") });
        let parts = self.parts.clone();
        let (library, clips) = (s.library.clips.clone(), s.c.output.folder.clone());
        let refresh = move || *library.lock().unwrap() = Arc::new(crate::library::scan(&clips));
        let done = |path: PathBuf| {
            let size = std::fs::metadata(&path).map_or(0, |m| m.len());
            Outcome { text: format!("{}: {}", tr("Готово", "Done"), i18n::bytes(size)), path: Some(path) }
        };
        let text = |e: replay_av::Error| e.to_string();
        match self.way {
            Way::Exact => {
                // The container of the clip, because not every codec goes into every one.
                let container = match first.path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase().as_str() {
                    "mkv" | "webm" => Container::Mkv,
                    "mov" => Container::Mov,
                    _ => Container::Mp4,
                };
                let to = files::free(&folder, &name, replay_av::extension(container));
                s.jobs.add(tr("Сохранение", "Saving"), move |p| {
                    replay_av::cut(&parts, &to, container, p).map_err(text)?;
                    refresh();
                    Ok(done(to))
                });
            }
            Way::Encode | Way::Limit => {
                let limited = self.way == Way::Limit;
                let (size, fps) = self.output();
                let seconds = length(&parts);
                let kbps = if limited && seconds > 180.0 { 64 } else if limited { 96 } else { 192 };
                let most = if limited { self.limit as u64 * 1_000_000 } else { 0 };
                let (size, fps) = if limited { replay_av::size_for_bits(size, fps, (most as f64 * 7.7 / seconds - kbps as f64 * 1000.0).max(1.0)) } else { (size, fps) };
                let to = files::free(&folder, &name, "mp4");
                let shape = match (self.frame, self.blur) {
                    (Frame::Same, _) => Shape::Bars,
                    (_, true) => Shape::Blur,
                    _ => Shape::Fill(self.place as f64),
                };
                let (codec, quality, gains) = (if limited { CodecWish::H264 } else { self.codec }, self.quality, self.gains());
                s.jobs.add(tr("Кодирование", "Encoding"), move |p| {
                    let r = Render { parts, to: to.clone(), container: Container::Mp4, size, fps: rate(fps), shape, codec, quality, most_bytes: most, gains, kbps, fade: 0.0, vendor: vendor() };
                    replay_engine::gpu::editing::render(&r, p).map_err(text)?;
                    refresh();
                    Ok(done(to))
                });
            }
            Way::Gif => {
                let to = files::free(&folder, &name, "gif");
                s.jobs.add("GIF", move |p| {
                    replay_av::gif(&parts, &to, 480, 15, p).map_err(text)?;
                    refresh();
                    Ok(done(to))
                });
            }
        }
    }
}

static PICKED: std::sync::LazyLock<Arc<Mutex<Option<PathBuf>>>> = std::sync::LazyLock::new(Default::default);

fn whole(i: &Info) -> Part {
    Part { path: i.path.clone(), from: 0.0, to: i.seconds, speed: 1.0 }
}

/// Tracks that can be turned up and down. With more than one source the first track is the mix of the others.
fn own_tracks(i: &Info) -> usize {
    match i.sound.len() {
        n @ 0..=1 => n,
        n => n - 1,
    }
}

/// What is worth keeping of a clip: some seconds around every marker, or its end when there is none.
fn around_markers(i: &Info) -> Vec<Part> {
    const BEFORE: f64 = 6.0;
    const AFTER: f64 = 4.0;
    let mut list: Vec<(f64, f64)> = Vec::new();
    for (t, _) in i.chapters.iter().filter(|c| c.0 > 0.01) {
        let (from, to) = ((t - BEFORE).max(0.0), (t + AFTER).min(i.seconds));
        match list.last_mut() {
            Some(l) if from <= l.1 + 1.0 => l.1 = to.max(l.1),
            _ => list.push((from, to)),
        }
    }
    if list.is_empty() {
        list.push(((i.seconds - 15.0).max(0.0), i.seconds));
    }
    list.into_iter().filter(|l| l.1 - l.0 >= SHORTEST).map(|(from, to)| Part { path: i.path.clone(), from, to, speed: 1.0 }).collect()
}

/// A picture so small that it is a blur when it is drawn large.
fn tiny(w: u32, h: u32, pixels: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 * 9 * 4);
    for y in 0..9 {
        for x in 0..16 {
            let mut sum = [0u32; 4];
            for (dx, dy) in [(1, 1), (3, 1), (1, 3), (3, 3)] {
                let at = (((y * 4 + dy) * h / 36) * w + (x * 4 + dx) * w / 64) as usize * 4;
                for (s, v) in sum.iter_mut().zip(&pixels[at..at + 4]) {
                    *s += *v as u32;
                }
            }
            out.extend(sum.map(|s| (s / 4) as u8));
        }
    }
    out
}

/// `1:05,3`
fn fine(t: f64) -> String {
    let tenths = (t.max(0.0) * 10.0 + 0.0001) as u64;
    format!("{}{}{}", i18n::clock((tenths / 10) as f64), if i18n::is_russian() { "," } else { "." }, tenths % 10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_best_is_around_markers() {
        let mut i = Info { path: "a.mp4".into(), seconds: 60.0, chapters: vec![(0.0, "Start".into()), (3.0, "Kill".into()), (30.0, "Kill".into()), (36.0, "Ace".into())], ..Default::default() };
        let list: Vec<(f64, f64)> = around_markers(&i).iter().map(|p| (p.from, p.to)).collect();
        assert_eq!(list, [(0.0, 7.0), (24.0, 40.0)]);
        i.chapters.truncate(1);
        assert_eq!(around_markers(&i)[0].from, 45.0);
    }

    #[test]
    fn times_are_readable() {
        assert_eq!(fine(65.31), "1:05.3");
        assert_eq!(fine(0.1), "0:00.1");
        assert_eq!(tiny(64, 36, &vec![7; 64 * 36 * 4]), vec![7; 16 * 9 * 4]);
    }
}
