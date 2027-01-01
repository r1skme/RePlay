//! Cuts clips and joins them. The clips themselves never change: everything happens in a new file.

use crate::app::{Go, Page, Shared};
use crate::canvas::*;
use crate::clips::{rate, vendor};
use crate::link::Outcome;
use crate::player::{Cmd, Mix, Player, length, locate};
mod assets;
mod cues;
use cues::CueEdit;
use replay_av::dub::{self, Cue, Role};
mod inspector;
mod keyframes;
mod lanes;
mod movies;
use replay_av::inset;
mod loading;
pub use loading::Loading;
mod placement;
mod preview;
mod project;
pub use project::Relink;
mod freeze;
mod recovery;
mod review;
mod ripple;
use ripple::Edit;
mod waves;
use crate::ui::*;
use crate::window::Waker;
use project::{Graphic, GraphicKind, Lettering, Snapshot, default_levels, default_mixer, mixed};
use replay_av::effects::{Animation, AudioMode, Bitmap, Effects, Grade, Guide};
use replay_av::motion::{Keyframe, MotionPath};
use replay_av::{Info, Part, Render, Shape};
use replay_core::config::{CodecWish, Container, Quality};
use replay_core::guide::{self, Zoom};
use replay_core::{files, i18n, tr};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use windows::Win32::UI::Input::KeyboardAndMouse::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
enum Frame {
    Same,
    Tall,
    Square,
    Wide,
    Portrait,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
enum Panel {
    Clip,
    Audio,
    Zoom,
    Layers,
    Output,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
enum Product {
    Movie,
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

const SHORTEST: f64 = 0.1;

/// Preserve sub-frame accuracy when a zoomed day of video is hundreds
/// of millions of pixels long. Convert to f32 only at the screen edge.
#[derive(Clone, Copy)]
struct Axis {
    origin: f32,
    scale: f64,
    left: f64,
}
impl Axis {
    fn x(self, time: f64) -> f32 {
        self.origin + (time * self.scale - self.left) as f32
    }
    fn time(self, x: f32) -> f64 {
        ((x - self.origin) as f64 + self.left) / self.scale
    }
}

pub struct Editor {
    draft: recovery::Draft,
    player: Player,
    warning: Option<String>,
    waker: Waker,
    parts: Vec<Part>,
    infos: HashMap<PathBuf, Arc<Info>>,
    chosen: usize,
    past: Vec<Snapshot>,
    future: Vec<Snapshot>,
    gesture: Option<Snapshot>,
    volumes: HashMap<PathBuf, Vec<f32>>,
    included: HashMap<PathBuf, Vec<bool>>,
    fade: f64,
    transition: f64,
    panel: Panel,
    heights: [f32; 5],
    effects: Effects,
    review: Option<review::Review>,
    graphics: Vec<Graphic>,
    selected_layer: usize,
    selected_cue: Option<usize>,
    moving_layer: Option<placement::Placement>,
    assets: HashMap<(GraphicKind, u32, String, Lettering), Arc<Bitmap>>,
    images: HashMap<PathBuf, Arc<Bitmap>>,
    import: assets::Inbox,
    textures: Vec<(Arc<Bitmap>, Image)>,
    tiles: Vec<Option<Image>>,
    movies: movies::Monitor,
    letters: Option<Canvas>,
    frame_pixels: Vec<u8>,
    displayed: Grade,
    project: Option<PathBuf>,
    loaded_project: Option<std::time::SystemTime>,
    destination: project::Destination,
    frame: Frame,
    blur: bool,
    place: f32,
    product: Product,
    container: Container,
    fps: u32,
    bounded: bool,
    gif_fps: u32,
    gif_width: u32,
    height: u32,
    codec: CodecWish,
    quality: Quality,
    limit: u32,
    drag: Option<Drag>,
    lane_drag: Option<lanes::Motion>,
    scrubbing: Option<f64>,
    last_playhead: f64,
    /// Pixels per second, and how far the timeline is moved.
    zoom: f32,
    left: f64,
    frozen: Option<f32>,
    picture: Option<(Image, Image)>,
    canvas: u32,
    size: (u32, u32),
    peaks: waves::Waves,
    suggestions: Vec<PathBuf>,
}

impl Editor {
    pub fn new(waker: Waker) -> Self {
        Editor {
            draft: Default::default(),
            player: Player::start(waker),
            warning: None,
            waker,
            parts: Vec::new(),
            infos: HashMap::new(),
            chosen: 0,
            past: Vec::new(),
            future: Vec::new(),
            gesture: None,
            volumes: HashMap::new(),
            included: HashMap::new(),
            fade: 0.,
            transition: 0.,
            panel: Panel::Clip,
            heights: [0.; 5],
            effects: Effects::default(),
            review: None,
            graphics: Vec::new(),
            selected_layer: 0,
            selected_cue: None,
            moving_layer: None,
            assets: HashMap::new(),
            images: HashMap::new(),
            import: Default::default(),
            textures: vec![],
            tiles: vec![],
            movies: Default::default(),
            letters: None,
            frame_pixels: vec![],
            displayed: Grade::default(),
            project: None,
            loaded_project: None,
            destination: Default::default(),
            frame: Frame::Same,
            blur: false,
            place: 0.5,
            product: Product::Movie,
            container: Container::Mp4,
            fps: 0,
            bounded: false,
            gif_fps: 15,
            gif_width: 480,
            height: 0,
            codec: CodecWish::Auto,
            quality: Quality::High,
            limit: 10,
            drag: None,
            lane_drag: None,
            scrubbing: None,
            last_playhead: 0.,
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

    pub fn leave(&mut self) {
        self.movies = Default::default();
        self.peaks.clear();
        self.player.tell(Cmd::Release);
    }

    pub(crate) fn enter(&self) {
        if !self.parts.is_empty() {
            self.player.seek(self.time());
        }
    }

    pub fn pause(&self) {
        self.player.tell(Cmd::Play(false));
    }

    /// Opens clips. With `best` only what lies around their markers stays.
    pub fn load(&mut self, s: &mut Shared, files: Vec<PathBuf>, best: bool) {
        if !self.protect(s, Some((files.clone(), best))) {
            return;
        }
        self.replace_media(s, files, best);
    }

    pub(crate) fn is_document(path: &Path) -> bool {
        project::is_project(path)
    }

    pub(crate) fn replace_media(&mut self, s: &mut Shared, files: Vec<PathBuf>, best: bool) {
        if let [path] = files.as_slice()
            && project::is_project(path)
        {
            if let Err(e) = self.open_project(s, path) {
                s.complain(e);
            }
            return;
        }
        if let Err(e) = self.open_media(s, files, best) {
            s.complain(e);
        }
    }

    fn open_sources(&mut self, s: &mut Shared, out: loading::Prepared) {
        self.pause();
        self.parts.clear();
        self.peaks.clear();
        self.infos.clear();
        self.past.clear();
        self.future.clear();
        self.volumes.clear();
        self.included.clear();
        (self.chosen, self.zoom, self.left, self.picture) = (0, 1.0, 0.0, None);
        self.frame = Frame::Same;
        self.panel = Panel::Clip;
        self.gesture = None;
        self.lane_drag = None;
        self.drag = None;
        self.frozen = None;
        self.scrubbing = None;
        self.fade = 0.;
        self.transition = 0.;
        self.effects = Effects::default();
        self.review = None;
        self.graphics.clear();
        self.assets.clear();
        self.images.clear();
        self.import = Default::default();
        self.textures.clear();
        self.tiles.clear();
        self.movies = Default::default();
        self.frame_pixels.clear();
        self.project = None;
        self.loaded_project = None;
        self.selected_layer = 0;
        self.selected_cue = None;
        self.moving_layer = None;
        self.product = Product::Movie;
        self.container = Container::Mp4;
        self.bounded = false;
        self.height = 0;
        self.fps = 0;
        self.codec = CodecWish::Auto;
        self.quality = Quality::High;
        self.blur = false;
        self.place = 0.5;
        self.limit = s.c.share.limit_mb;
        self.suggestions.clear();
        self.parts = out.parts;
        self.infos = out.infos;
        self.images = out.images;
        self.effects.guides = out.guides;
        for (path, info) in &self.infos {
            let (levels, routing) = default_mixer(info);
            self.volumes.insert(path.clone(), levels);
            self.included.insert(path.clone(), routing);
        }
        if let Some(part) = self.parts.first() {
            self.container = project::container_of(&part.path);
            if self.infos.get(&part.path).is_some_and(|info| mixed(info)) {
                self.effects.audio = AudioMode::Separate;
            }
            if self.effects.guides.contains_key(&part.path) {
                self.panel = Panel::Zoom;
            }
        }
    }

    fn mix(&self) -> Arc<Mix> {
        let mut mix = Mix {
            cues: if self.effects.audio == AudioMode::Silent { vec![] } else { self.effects.cues.clone() },
            fade: self.fade,
            joins: replay_av::effects::Joins::between(&self.parts, self.transition),
            ..Default::default()
        };
        for part in &self.parts {
            let path = &part.path;
            if self.effects.audio == AudioMode::Silent {
                mix.levels.insert(path.clone(), vec![0.; self.infos[path].sound.len()]);
            } else if let (Some(levels), Some(info)) = (self.volumes.get(path), self.infos.get(path)) {
                let mut gains = levels.clone();
                if let Some(route) = self.included.get(path) {
                    for (volume, enabled) in gains.iter_mut().zip(route) {
                        if !enabled {
                            *volume = 0.;
                        }
                    }
                }
                if gains == default_levels(info) {
                    continue;
                }
                if mixed(info) {
                    gains.insert(0, 0.);
                }
                mix.levels.insert(path.clone(), gains);
            }
        }
        Arc::new(mix)
    }

    fn send(&mut self, t: f64) {
        self.effects.joins = replay_av::effects::Joins::between(&self.parts, self.transition);
        self.player.tell(Cmd::Gains(self.mix()));
        self.player.set_parts(self.parts.clone(), t);
    }

    fn split(&mut self, t: f64) {
        let Some((n, at)) = locate(&self.parts, t) else { return };
        let p = self.parts[n].clone();
        if self.parts.len() >= 4096 {
            self.warning = Some(tr("Достигнут предел в 4096 фрагментов.", "Reached 4096 segments.").into());
            return;
        }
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
        if begin {
            self.parts[n].from = at
        } else {
            self.parts[n].to = at
        }
        self.chosen = n;
        self.ripple(Edit::Same);
        self.send(if begin { start } else { (start + self.parts[n].seconds() - 0.02).max(start) });
    }

    fn remove(&mut self, t: f64) {
        if self.chosen < self.parts.len() {
            self.remember();
            self.parts.remove(self.chosen);
            self.ripple(Edit::Remove(self.chosen));
            self.chosen = self.chosen.min(self.parts.len().saturating_sub(1));
            self.send(t.min(length(&self.parts)));
        }
    }

    pub fn page(&mut self, ui: &mut Ui, s: &mut Shared, r: Rect) {
        if let Some(message) = self.warning.take() {
            s.complain(message);
        }
        self.destination(s);
        if let Some(path) = project::picked() {
            self.load(s, vec![path], false);
        }
        if ui.enabled && self.review.is_none() && !ui.is_editing() {
            if ui.i.ctrl_key('O') {
                self.pick_project(s);
            }
            if ui.i.ctrl_key('S') && !self.parts.is_empty() {
                if ui.i.shift {
                    self.choose_destination(s, true);
                } else {
                    self.save_project(s);
                }
            }
            if ui.i.ctrl_key('P') && !self.parts.is_empty() {
                self.snapshot_frame(s, self.time());
            }
            if ui.i.ctrl_key('E') && !self.parts.is_empty() {
                if ui.i.shift {
                    self.choose_destination(s, false);
                } else {
                    self.export(s);
                }
            }
        }
        if self.parts.is_empty() {
            if ui.enabled && ui.i.ctrl_key('Z') {
                self.undo(true, 0.);
            }
            self.nothing(ui, s, r);
            return;
        }
        let (time, playing, problem, picture) = {
            let mut v = self.player.view.lock().unwrap();
            (v.time, v.playing, v.problem.clone(), v.picture.take())
        };
        if self.canvas != ui.c.serial {
            (self.canvas, self.picture) = (ui.c.serial, None);
            self.textures.clear();
            self.tiles.clear();
            self.movies = Default::default();
            if picture.is_none() {
                self.player.seek(time);
            }
        }
        self.receive_asset(s);
        self.prepare_preview(ui, time, picture);
        if let Some(review) = &self.review {
            if review.for_part(&self.parts) {
                self.review_frame(ui, r, time, playing, &problem);
                return;
            }
            self.review = None;
        }
        let mut area = r;
        let side = area.take_right((r.w * 0.30).clamp(284., 352.));
        let extra = Role::ALL.iter().filter(|&&r| self.effects.cues.iter().any(|c| c.role == r)).count();
        let line = area.take_bottom(196.0 + lanes::SOUND_HEIGHT * extra as f32);
        let tools = area.take_bottom(50.0);
        self.screen(ui, area, time, &problem, playing);
        self.tools(ui, s, tools, time, playing);
        self.timeline(ui, s, line, time, playing);
        ui.c.hair(side.x, side.y, 0.0, side.h, ui.t.line);
        if !self.parts.is_empty() {
            self.side(ui, s, side, time);
            self.shortcuts(ui, playing);
        }
    }

    fn nothing(&mut self, ui: &mut Ui, s: &mut Shared, r: Rect) {
        let t = ui.t;
        let m = (r.x + r.w / 2.0, r.y + r.h / 2.0 - 70.0);
        ui.c.icon(rect(m.0 - 30.0, m.1 - 30.0, 60.0, 60.0), '\u{E8C6}', Style::IconLarge, t.muted);
        ui.c.text(rect(r.x, m.1 + 34.0, r.w, 24.0), tr("Выберите, что монтировать", "Choose what to edit"), Style::Heading, t.text, Align::Centre);
        ui.c.text(
            rect(r.x, m.1 + 60.0, r.w, 20.0),
            tr("Отметьте один или несколько клипов или перетащите файл сюда.", "Choose one or more clips, or drop a file here."),
            Style::Body,
            t.muted,
            Align::Centre,
        );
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
        if ui.button(
            id("open project", 0),
            rect(m.0 - 118., m.1 + 148., 236., 36.),
            tr("Открыть проект или видео", "Open project or video"),
            Some('\u{E8E5}'),
            Kind::Ghost,
        ) {
            self.pick_project(s);
        }
        self.drafts_menu(ui, s, rect(m.0 - 118., m.1 + 190., 236., 36.), false);
    }

    /// The shape of the finished video.
    fn shape(&self, i: &Info) -> f32 {
        match self.frame {
            Frame::Same => i.width as f32 / i.height.max(1) as f32,
            Frame::Tall => 9.0 / 16.0,
            Frame::Wide => 16. / 9.,
            Frame::Portrait => 4. / 5.,
            Frame::Square => 1.0,
        }
    }

    fn first(&self) -> Arc<Info> {
        self.parts.first().and_then(|p| self.infos.get(&p.path)).cloned().unwrap_or_default()
    }

    fn tools(&mut self, ui: &mut Ui, s: &mut Shared, r: Rect, time: f64, playing: bool) {
        let t = ui.t;
        let mut line = r.pad(12.0, 8.0);
        if ui.icon_button(
            id("play", 0),
            line.take_left(36.0),
            if playing { '\u{E769}' } else { '\u{E768}' },
            if playing { tr("Пауза · Пробел", "Pause · Space") } else { tr("Смотреть · Пробел", "Play · Space") },
        ) {
            self.player.tell(Cmd::Play(!playing));
        }
        line.take_left(8.0);
        let target = length(&self.parts);
        let text = if !playing { precise(time) } else { fine(time) };
        let detail = format!("{} / {}", text, fine(target));
        let w = ui.c.measure(&detail, Style::Body) + 10.;
        let spot = line.take_left(132.);
        ui.text(spot, if w > 132. { &text } else { &detail }, Style::Body, t.text);
        let mark = ui.touch(id("time detail", 0), spot);
        ui.tip(
            id("time detail", 0),
            mark,
            spot,
            &format!("{} / {}  ·  {}", precise(time), precise(target), tr("Метки и разрезы — Page Up / Down", "Markers and cuts — Page Up / Down")),
        );
        let button = |ui: &mut Ui, line: &mut Rect, n: usize, glyph: char, tip: &str| ui.icon_button(id("tool", n), line.take_left(36.0), glyph, tip);
        if button(ui, &mut line, 0, '\u{E8C6}', tr("Разрезать здесь · S", "Cut here · S")) && !self.edit_selected(CueEdit::Split, time) {
            self.split(time);
        }
        if button(ui, &mut line, 1, '\u{E892}', tr("Начать отсюда · I", "Begin here · I")) && !self.edit_selected(CueEdit::Start, time) {
            self.trim(time, true);
        }
        if button(ui, &mut line, 2, '\u{E893}', tr("Закончить здесь · O", "End here · O")) && !self.edit_selected(CueEdit::End, time) {
            self.trim(time, false);
        }
        if button(ui, &mut line, 3, '\u{E74D}', tr("Убрать кусок · Delete", "Remove the part · Delete")) && !self.edit_selected(CueEdit::Remove, time)
        {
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
            let mut names: Vec<String> = list
                .iter()
                .filter(|c| c.kind == crate::library::Kind::Video)
                .take(10)
                .map(|c| format!("{}, {}:{:02}", c.title, c.when.hour, c.when.minute))
                .collect();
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
                    s.aside(
                        move || crate::settings::pick_path(owner.handle(), &folder, false, &[(tr("Видео", "Videos"), "*.mp4;*.mkv;*.mov;*.webm")]),
                        move |_, p| *wanted.lock().unwrap() = p,
                    );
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
            if line.w > w + 98. {
                let b = line.take_right(w);
                if ui.button(id("best", 0), b, best, Some('\u{E7C1}'), Kind::Plain) {
                    self.highlights();
                }
                line.take_right(8.0);
            }
        }
        if let Some(p) = self.parts.get(self.chosen) {
            if p.hold.is_some() {
                if line.w > 65. {
                    self.hold_menu(ui, line.take_right(84f32.min(line.w)), self.chosen);
                }
                return;
            }
            let speeds = [0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0, 4.0, 8.0];
            let names: Vec<String> =
                speeds.iter().map(|s| format!("{}×", if i18n::is_russian() { s.to_string().replace('.', ",") } else { s.to_string() })).collect();
            let current = speeds.iter().position(|s| *s == p.speed).unwrap_or(3);
            if line.w > 65.0
                && let Some(n) = ui.dropdown(id("speed", 0), line.take_right(84.0f32.min(line.w)), &names, current)
            {
                self.remember();
                self.parts[self.chosen].speed = speeds[n];
                self.ripple(Edit::Same);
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
                self.ripple(Edit::Same);
                self.chosen = self.parts.len() - 1;
                self.send(t);
            }
            Err(e) => s.complain(e),
        }
    }

    /// Markers inside of a part, in seconds of the clip.
    fn markers(&self, p: &Part) -> Vec<(f64, String)> {
        if p.hold.is_some() {
            return Vec::new();
        }
        self.infos.get(&p.path).map(|i| i.chapters.iter().filter(|c| c.0 > 0.01 && c.0 >= p.from && c.0 < p.to).cloned().collect()).unwrap_or_default()
    }

    fn timeline(&mut self, ui: &mut Ui, s: &mut Shared, r: Rect, time: f64, playing: bool) {
        let t = ui.t;
        ui.c.hair(r.x, r.y, r.w, 0.0, t.line);
        let view = rect(r.x + 16.0, r.y + 1.0, r.w - 32.0, r.h - 1.0);
        let total = length(&self.parts).max(0.1);
        let fit = (view.w - 2.0) / total as f32;
        let fps = self.output().1;
        let max_scale = (fps as f32 * 10.).max(500.);
        let maximum = (max_scale / fit).max(1.);
        self.zoom = self.zoom.clamp(1., maximum);
        if r.has(ui.i.mouse) && ui.enabled && ui.i.wheel != 0.0 {
            if ui.i.ctrl {
                // The moment under the mouse stays where it is.
                let dx = (ui.i.mouse.0 - view.x) as f64;
                let under = (dx + self.left) / (fit * self.zoom) as f64;
                self.zoom = (self.zoom * 1.25f32.powf(ui.i.wheel)).clamp(1., maximum);
                self.left = under * (fit * self.zoom) as f64 - dx;
            } else {
                self.left -= ui.i.wheel as f64 * 80.;
            }
        }
        let scale = self.frozen.unwrap_or(fit * self.zoom);
        let sc = scale as f64;
        // Keep precision in long projects. At 500 fps a day spans more
        // than 400 million pixels, beyond sub-frame precision in f32.
        let width = view.w as f64;
        let limit = (total * sc - width + 2.).max(0.);
        self.left = self.left.clamp(0., limit);
        if (playing || time != self.last_playhead) && self.zoom > 1. && !ui.i.down {
            let x = time * sc - self.left;
            if x > width * 0.93 || x < 0. {
                self.left = (time * sc - width * if x < 0. { 0.75 } else { 0.18 }).clamp(0., limit);
            }
        }
        self.last_playhead = time;
        let left = self.left;
        let axis = Axis { origin: view.x, scale: sc, left };
        let x_of = |seconds: f64| axis.x(seconds);
        let time_at = |x: f32| axis.time(x);
        let to_frame = |t: f64| if sc / fps >= 4. && !ui.i.shift { ((t * fps).round() / fps).clamp(0., total) } else { t.clamp(0., total) };

        // Ruler
        let ruler = rect(view.x, view.y + 6.0, view.w, 24.0);
        ui.push_clip(rect(r.x, r.y, r.w, r.h));
        if sc / fps >= 4. {
            let start = (time_at(view.x) * fps).floor() as u64;
            let last = ((time_at(view.right()).min(total) * fps).ceil() as u64).min(start.saturating_add(8192));
            for n in start..=last {
                ui.c.hair(x_of(n as f64 / fps), ruler.bottom() - 4., 0., 3., t.muted.fade(0.55));
            }
        }
        let step = [0.01, 0.02, 0.05, 0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 1800.0, 3600.0]
            .into_iter()
            .find(|s| *s as f32 * scale > 82.0)
            .unwrap_or_else(|| (82. / sc / 3600.).ceil().max(2.) * 3600.);
        let mut mark = (time_at(view.x) / step).floor() * step;
        while x_of(mark) < view.right() {
            let x = x_of(mark);
            if x >= view.x - 1.0 && mark <= total + 0.001 && x + 30.0 < view.right() {
                ui.c.hair(x, ruler.bottom() - 6.0, 0.0, 5.0, t.muted.fade(0.6));
                let text = if step < 0.1 || step == 0.25 {
                    precise(mark)
                } else if step < 1. {
                    fine(mark)
                } else {
                    i18n::clock(mark)
                };
                ui.text(rect(x + 4.0, ruler.y, 80.0, 16.0), &text, Style::Small, t.muted);
            }
            mark += step;
        }

        self.peaks.begin();
        // Parts
        let has_zoom = self.effects.guides.values().any(|g| !g.style.zooms.is_empty());
        let rows = lanes::Rows::for_graphics(&self.graphics);
        let lanes = usize::from(has_zoom) + rows.count;
        let strip = rect(view.x, ruler.bottom() + 4.0, view.w, 112.0 - lanes as f32 * 17.0);
        let mut begin = 0.0;
        let parts = self.parts.clone();
        let mut change = None;
        let mut moving = None;
        for (n, p) in parts.iter().enumerate() {
            let seconds = p.seconds();
            let mut b = rect(x_of(begin), strip.y, (seconds as f32 * scale).max(4.0), strip.h);
            if let Some(Drag::Left(k, was)) = self.drag {
                // The right edge stays under the eyes while the left one moves.
                let moving = &parts[k];
                let gained = (((was.1 - was.0) / moving.speed) - moving.seconds()) as f32 * scale;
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
            if (tl.pressed || tr_.pressed || body.pressed) && (self.panel == Panel::Layers || self.cue_index().is_some()) {
                self.panel = Panel::Clip;
                ui.s.again = true;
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
                self.player.seek(to_frame(time_at(ui.i.mouse.0)));
            }
            if body.held && self.drag.is_none() && ui.dragged().0.abs() > 8.0 {
                if parts.len() > 1 {
                    self.remember();
                    self.frozen = Some(scale);
                    self.drag = Some(Drag::Move(n));
                } else {
                    let at = to_frame(time_at(ui.i.mouse.0));
                    self.player.drag(at);
                    self.scrubbing = Some(at);
                }
            }
        }

        // What the mouse does with them
        let moved = (ui.dragged().0 / scale) as f64;
        match self.drag {
            Some(Drag::Left(n, was)) => {
                let p = &mut self.parts[n];
                if p.hold.is_some() {
                    let duration = (was.1 - was.0 - moved).clamp(SHORTEST, 600.);
                    if duration != p.seconds() {
                        p.from = 0.;
                        p.to = duration;
                        change = Some(was.2);
                    }
                } else {
                    let to = (was.0 + moved * p.speed).clamp(0., (was.1 - SHORTEST.min(was.1 - was.0)).max(0.));
                    if to != p.from {
                        p.from = to;
                        change = Some(was.2);
                    }
                }
            }
            Some(Drag::Right(n, was)) => {
                let most = if self.parts[n].hold.is_some() { 600. } else { self.infos.get(&self.parts[n].path).map_or(was.1, |i| i.seconds) };
                let p = &mut self.parts[n];
                let to = (was.1 + moved * p.speed).clamp((was.0 + SHORTEST.min(was.1 - was.0)).min(most), most);
                if to != p.to {
                    p.to = to;
                    change = Some((was.2 + p.seconds() - 0.01).max(0.0));
                }
            }
            Some(Drag::Move(n)) => {
                let Some((_, b)) = moving else {
                    self.drag = None;
                    return ui.pop_clip();
                };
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
                    self.ripple(Edit::Move(n, self.chosen));
                    (self.drag, self.frozen) = (None, None);
                    let start: f64 = self.parts[..self.chosen].iter().map(Part::seconds).sum();
                    self.send(start);
                    ui.s.again = true;
                }
            }
            None => {}
        }
        if let Some(t) = change {
            self.player.set_parts(self.parts.clone(), t);
            self.player.drag(t);
        }
        if matches!(self.drag, Some(Drag::Left(..) | Drag::Right(..))) && (ui.i.released || !ui.i.down) {
            let to = match self.drag {
                Some(Drag::Left(_, was)) => was.2,
                Some(Drag::Right(n, was)) => (was.2 + self.parts[n].seconds() - 0.01).max(0.0),
                _ => 0.0,
            };
            (self.drag, self.frozen) = (None, None);
            self.ripple(Edit::Same);
            self.send(to);
            ui.s.again = true;
        }

        let lane_y = self.lanes(ui, lanes::Viewport { view, y: strip.bottom() + 5., scale, left, total, time }, &rows, has_zoom);
        let mut footer = rect(view.x, r.bottom() - 36., view.w, 28.);
        let zoom_in = ui.icon_button(id("timeline plus", 0), footer.take_right(29.), '\u{E710}', tr("Приблизить шкалу", "Zoom in"));
        let mut z = self.zoom.log2();
        let max = maximum.log2().max(0.01);
        let moved = ui.slider(id("zoom timeline", 0), footer.take_right(98.), &mut z, 0., max);
        let zoom_out = ui.icon_button(id("timeline minus", 0), footer.take_right(29.), '\u{E738}', tr("Отдалить шкалу", "Zoom out"));
        let reset = ui.icon_button(id("timeline fit", 0), footer.take_right(32.), '\u{E9A6}', tr("Весь монтаж", "Fit timeline"));
        if moved || zoom_in || zoom_out || reset {
            let step = if zoom_in {
                0.6
            } else if zoom_out {
                -0.6
            } else {
                0.
            };
            self.zoom = if reset { 1. } else { 2f32.powf((z + step).clamp(0., max)) };
            self.left = (time * (fit * self.zoom) as f64 - width / 2.).max(0.);
            ui.s.again = true;
        }
        let name = if footer.w > 320. {
            tr("S  Разрезать      I / O  Обрезать      Ctrl+D  Дубликат", "S  Split      I / O  Trim      Ctrl+D  Duplicate")
        } else {
            tr("S  Разрезать", "S  Split")
        };
        ui.text(footer, name, Style::Small, t.muted);
        // The place that is shown
        let scrub = ui.touch(id("ruler", 0), rect(r.x, ruler.y - 6.0, r.w, ruler.h + 8.0));
        if scrub.pressed || scrub.held {
            let at = to_frame(time_at(ui.i.mouse.0));
            self.scrubbing = Some(at);
            self.player.drag(at);
        }
        let at = self.scrubbing.unwrap_or(time);
        if !ui.i.down
            && let Some(last) = self.scrubbing.take()
        {
            self.player.seek(last);
        }
        let x = x_of(at.min(total)).clamp(view.x - 1., view.right() + 1.);
        ui.c.fill(rect(x - 0.75, ruler.y + 8.0, 1.5, lane_y - ruler.y - 4.0), 0.0, t.text);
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
                    self.player.seek(begin + (at - p.from) / p.speed);
                }
            }
            begin += p.seconds();
        }
        ui.pop_clip();
        if self.zoom > 1.0 {
            let bar = rect(view.x, r.bottom() - 9., view.w, 3.);
            let size = (bar.w * (width / (total * sc)).min(1.) as f32).max(18.);
            let grip = rect(bar.x + (bar.w - size) * (left / limit.max(1.)) as f32, bar.y, size, 3.);
            let p = ui.touch(id("scroll timeline", 0), bar.pad(0., -4.));
            if p.hot || p.held {
                ui.s.pointer = Pointer::Hand;
            }
            if p.pressed || p.held {
                self.left = ((ui.i.mouse.0 - bar.x - size / 2.) / (bar.w - size).max(1.)).clamp(0., 1.) as f64 * limit;
                ui.s.again = true;
            }
            ui.c.fill(bar, 1.5, t.muted.fade(0.14));
            ui.c.fill(grip, 1.5, t.muted.fade(if p.hot || p.held { 1. } else { 0.65 }));
        }
    }

    /// One part on the timeline: its pictures and its sound.
    fn part(&mut self, ui: &mut Ui, s: &mut Shared, p: &Part, b: Rect, view: Rect, on: bool) {
        let t = ui.t;
        ui.c.fill(b, 6.0, t.panel);
        let seen = b.common(rect(view.x - 16.0, b.y, view.w + 32.0, b.h));
        let pictures = rect(b.x, b.y, b.w, b.h * 0.635);
        let info = self.infos.get(&p.path).cloned().unwrap_or_default();
        let each = (pictures.h * info.width.max(16) as f32 / info.height.max(9) as f32).max(12.0);
        ui.push_clip(seen);
        let per = (p.to - p.from) / b.w as f64;
        // Skip off-screen thumbnails even at frame-level zoom on a long recording.
        let mut x = b.x + ((seen.x - b.x) / each).floor().max(0.) * each;
        while x < b.right().min(seen.right()) {
            if x + each > seen.x && x < seen.right() {
                // The same few moments for every zoom, so most pictures are there already.
                let at = p.from + (x - b.x) as f64 * per;
                let span = each as f64 * per;
                let frame = 1. / info.rate().max(1.);
                let precise = p.hold.is_some() || span <= 1.0 || p.to - p.from < 2.;
                let grid = if precise { frame } else { [0.5, 1.0, 2.0, 5.0, 10.0, 30.0, 60.0].into_iter().find(|g| *g >= span * 0.7).unwrap_or(120.) };
                let at = ((at / grid).round() * grid).clamp(p.from, (p.to - frame).max(p.from));
                if let Some(i) = s.thumbs.moment(&p.path, p.picture_time(at).min(info.seconds), precise) {
                    let w = each.min(b.right() - x);
                    let part = rect(0.0, 0.0, i.width as f32 * w / each, i.height as f32);
                    ui.c.image_part(i, part, rect(x, pictures.y, w, pictures.h), 0.0, 1.0);
                }
            }
            x += each;
        }
        let wave = rect(b.x, pictures.bottom(), b.w, b.h - pictures.h);
        ui.c.fill(wave, 0.0, t.panel);
        if p.hold.is_some() {
            ui.c.fill(wave, 0., t.accent.fade(0.10));
            let label = tr("Стоп-кадр", "Freeze frame");
            let name = if seen.w > ui.c.measure(label, Style::SmallStrong) + 16. { label } else { "Ⅱ" };
            ui.c.text(rect(seen.x, wave.y, seen.w, wave.h), name, Style::SmallStrong, t.accent_text, Align::Centre);
        } else if !info.sound.is_empty() && seen.w > 4. {
            // Show the soloed source when exactly one track is active.
            let active_in_mix = self.included.get(&p.path);
            let mut active = self
                .volumes
                .get(&p.path)
                .into_iter()
                .flatten()
                .enumerate()
                .filter(|(n, v)| **v > 0. && active_in_mix.and_then(|m| m.get(*n)).copied().unwrap_or(true));
            let (track, volume) = match (active.next(), active.next()) {
                (None, _) => (0, 0.),
                (Some((n, gain)), None) => (n + usize::from(mixed(&info)), *gain),
                _ => (0, 1.),
            };
            let seconds = |x: f32| (p.from + (x - b.x) as f64 * per).clamp(p.from, p.to);
            let middle = wave.y + wave.h / 2.;
            if volume == 0. || self.effects.audio == AudioMode::Silent {
                ui.c.hair(seen.x, middle, seen.w, 0., t.muted.fade(0.5));
            } else if let Some(region) = self.peaks.visible(&p.path, track, seconds(seen.x), seconds(seen.right()), self.waker) {
                let mut x = seen.x.max(b.x + 2.0);
                while x < seen.right().min(b.right() - 2.0) {
                    if let Some(most) = region.peak(seconds(x), seconds(x + 3.)) {
                        let h = (most as f32 * volume / 255.).min(1.).sqrt() * (wave.h / 2. - 4.);
                        ui.c.fill(rect(x, middle - h.max(0.5), 2.0, h.max(0.5) * 2.0), 1.0, if on { t.text.fade(0.75) } else { t.muted.fade(0.8) });
                    }
                    x += 3.;
                }
            } else if seen.w > 300. {
                ui.c.text(
                    rect(seen.x, wave.y, seen.w, wave.h),
                    tr("Увеличьте шкалу, чтобы увидеть звук", "Zoom in to see the waveform"),
                    Style::Small,
                    t.muted,
                    Align::Centre,
                );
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

    fn jump(&self, time: f64, next: bool) {
        let mut positions = vec![0.];
        let mut start = 0.;
        for p in &self.parts {
            for (marker, _) in self.markers(p) {
                positions.push(start + (marker - p.from) / p.speed);
            }
            start += p.seconds();
            positions.push(start);
        }
        let target = if next {
            positions.into_iter().filter(|t| *t > time + 0.001).min_by(f64::total_cmp).unwrap_or(start)
        } else {
            positions.into_iter().filter(|t| *t < time - 0.001).max_by(f64::total_cmp).unwrap_or(0.)
        };
        self.pause_at(target);
    }

    pub(crate) fn snapshot_frame(&mut self, s: &mut Shared, time: f64) {
        self.pause();
        self.rebuild_layers();
        if self.effects.layers.len() != self.graphics.len() {
            s.complain(tr("Не удалось подготовить слой.", "Unable to render a layer."));
            return;
        }
        let total = length(&self.parts);
        let (size, rate) = self.output();
        let time = time.min((total - 1. / rate.max(1.)).max(0.));
        let Some((index, at)) = locate(&self.parts, time) else { return };
        let part = self.parts[index].clone();
        let shape = self.composition();
        let effects = self.effects.clone();
        let first = self.first();
        let folder = first.path.parent().unwrap_or(&s.c.output.folder).to_owned();
        let stem = first.path.file_stem().unwrap_or_default().to_string_lossy();
        let name = files::clean(&format!("{} - {} {}", stem.chars().take(60).collect::<String>(), tr("кадр", "frame"), precise(time).replace(':', "-")));
        let (library, clips) = (s.library.clips.clone(), s.c.output.folder.clone());
        s.jobs.add(tr("Кадр в PNG", "Frame to PNG"), move |progress| {
            let stop = || tr("Отменено", "Cancelled").to_owned();
            if !progress(0.) {
                return Err(stop());
            }
            let mut pixels = replay_av::still(&part, at, time, total, size, shape, &effects).map_err(|e| e.to_string())?;
            if !progress(0.75) {
                return Err(stop());
            }
            let dest = files::free(&folder, &name, "png");
            let file = files::Pending::new(&dest).map_err(|e| e.to_string())?;
            replay_engine::picture::save(file.path(), size.0, size.1, &mut pixels).map_err(|e| e.message())?;
            if !progress(1.) {
                return Err(stop());
            }
            file.publish().map_err(|e| e.to_string())?;
            *library.lock().unwrap() = Arc::new(crate::library::scan(&clips));
            Ok(Outcome { text: format!("PNG  ·  {} × {}", size.0, size.1), path: Some(dest) })
        });
    }

    fn step(&self, mut time: f64, frames: i32) {
        self.player.tell(Cmd::Play(false));
        let total = length(&self.parts);
        for _ in 0..frames.unsigned_abs() {
            // At a join the preceding frame can belong to a different
            // source with its own frame rate and playback speed.
            let search = if frames < 0 { (time - 1e-9).max(0.) } else { time };
            let Some((n, _)) = locate(&self.parts, search) else { break };
            let p = &self.parts[n];
            let period = 1. / (self.infos[&p.path].rate().clamp(1., 1000.) * p.speed.max(0.25));
            time = (time + f64::from(frames.signum()) * period).clamp(0., total);
        }
        self.player.seek(time);
    }

    fn shortcuts(&mut self, ui: &mut Ui, playing: bool) {
        if !ui.enabled || ui.is_editing() || self.lane_drag.is_some() || self.drag.is_some() || self.moving_layer.is_some() {
            return;
        }
        let i = ui.i;
        if i.key(VK_SPACE) && !ui.has_key_focus() || i.keys.iter().any(|k| k.0 == b'K' as u16 && !k.2) {
            self.player.tell(Cmd::Play(!playing));
        }
        for (code, shift, ctrl) in i.keys.clone() {
            let time = self.time();
            let many = if shift { 10 } else { 1 };
            match VIRTUAL_KEY(code) {
                VK_PRIOR => self.jump(time, false),
                VK_NEXT => self.jump(time, true),
                VK_LEFT if ctrl => self.player.seek((time - 1.0).max(0.0)),
                VK_RIGHT if ctrl => self.player.seek(time + 1.0),
                VK_LEFT => self.step(time, -many),
                VK_RIGHT => self.step(time, many),
                VK_HOME => self.player.seek(0.0),
                VK_END => self.player.seek(length(&self.parts)),
                VK_V if !ctrl && self.panel == Panel::Layers && self.graphics.get(self.selected_layer).is_some_and(|g| (g.from..g.to).contains(&time)) => {
                    self.pause();
                    if self.graphics[self.selected_layer].limit_at(time) {
                        self.warning = Some(keyframes::limit().into());
                    } else {
                        self.remember();
                        self.graphics[self.selected_layer].toggle_key(time);
                        self.rebuild_layers();
                    }
                    ui.s.again = true;
                }
                VK_DELETE | VK_BACK if self.panel == Panel::Layers && self.selected_layer < self.graphics.len() => {
                    self.remember();
                    self.graphics.remove(self.selected_layer);
                    self.selected_layer = self.selected_layer.min(self.graphics.len().saturating_sub(1));
                    self.rebuild_layers();
                }
                VK_D if ctrl && self.panel == Panel::Layers && self.selected_layer < self.graphics.len() => {
                    if self.graphics.len() < assets::MAX_LAYERS {
                        self.remember();
                        self.duplicate_layer();
                        self.rebuild_layers();
                    }
                }
                VK_DELETE | VK_BACK if self.edit_cue(CueEdit::Remove, time) => {}
                VK_S if !ctrl && self.edit_selected(CueEdit::Split, time) => {}
                VK_D if ctrl && self.edit_cue(CueEdit::Duplicate, time) => {}
                VK_I if !ctrl && self.edit_selected(CueEdit::Start, time) => {}
                VK_O if !ctrl && self.edit_selected(CueEdit::End, time) => {}
                VK_DELETE | VK_BACK => self.remove(time),
                VK_F if !ctrl => self.freeze(time),
                VK_S if !ctrl => self.split(time),
                VK_D if ctrl => self.duplicate(),
                VK_I if !ctrl => self.trim(time, true),
                VK_O if !ctrl => self.trim(time, false),
                VK_Z if ctrl => self.undo(!shift, time),
                VK_Y if ctrl => self.undo(false, time),
                _ => {}
            }
        }
    }
}

static PICKED: std::sync::LazyLock<Arc<Mutex<Option<PathBuf>>>> = std::sync::LazyLock::new(Default::default);

fn whole(i: &Info) -> Part {
    Part { hold: None, path: i.path.clone(), from: 0.0, to: i.seconds, speed: 1.0 }
}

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
    list.into_iter().filter(|l| l.1 - l.0 >= SHORTEST).map(|(from, to)| Part { hold: None, path: i.path.clone(), from, to, speed: 1.0 }).collect()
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

fn precise(t: f64) -> String {
    let ms = (t.max(0.) * 1000.).round() as u64;
    format!("{}{}{:03}", i18n::clock((ms / 1000) as f64), if i18n::is_russian() { "," } else { "." }, ms % 1000)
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
    fn a_day_at_500_fps_keeps_the_last_frames_distinct() {
        let axis = Axis { origin: 16., scale: 5000., left: 86400. * 5000. - 1024. };
        for k in 0..100 {
            let t = 86400. - k as f64 / 500.;
            let x = axis.x(t);
            assert_eq!(x, 1040. - k as f32 * 10.);
            assert!((axis.time(x) - t).abs() < 1e-8);
        }
    }

    #[test]
    fn the_best_is_around_markers() {
        let mut i = Info {
            path: "a.mp4".into(),
            seconds: 60.0,
            chapters: vec![(0.0, "Start".into()), (3.0, "Kill".into()), (30.0, "Kill".into()), (36.0, "Ace".into())],
            ..Default::default()
        };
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
