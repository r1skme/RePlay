//! Portable, non-destructive edit decisions. Snapshots refer to the sources
//! and do not duplicate media, pointer samples or UI textures.
use super::*;
use serde::{Deserialize, Serialize};
use std::time::SystemTime;
#[path = "relink.rs"]
mod relink;
pub use relink::Relink;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(super) enum GraphicKind {
    Title,
    Mask,
    Mosaic,
    Focus,
    Box,
    Arrow,
    Picture,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub(super) enum Lettering {
    #[default]
    Card,
    Outline,
    Plain,
}

fn block_size() -> u8 {
    36
}
fn opaque() -> f32 {
    1.
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Graphic {
    pub kind: GraphicKind,
    #[serde(default = "block_size")]
    pub block: u8,
    pub text: String,
    pub colour: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom: Option<u32>,
    pub centre: [f32; 2],
    #[serde(default, skip_serializing_if = "MotionPath::is_empty")]
    pub path: MotionPath,
    pub size: [f32; 2],
    pub from: f64,
    pub to: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video: Option<inset::Video>,
    #[serde(default)]
    pub lettering: Lettering,
    #[serde(default = "opaque")]
    pub opacity: f32,
    #[serde(default)]
    pub animation: Option<Animation>,
}

impl Graphic {
    pub fn new(kind: GraphicKind, from: f64, total: f64) -> Self {
        use GraphicKind::*;
        let text = if kind == Title { tr("Ваш текст", "Your title").into() } else { String::new() };
        let (centre, size, colour) = match kind {
            Title => ([0.5, 0.82], [0.5, 0.12], 1),
            Mask => ([0.5, 0.5], [0.38, 0.14], 0),
            Mosaic => ([0.5, 0.5], [0.36, 0.36], 0),
            Focus => ([0.5, 0.5], [0.43, 0.38], 0),
            Box => ([0.5, 0.5], [0.33, 0.25], 2),
            Arrow => ([0.5, 0.5], [0.22, 0.2], 2),
            Picture => ([0.82, 0.16], [0.26, 0.20], 1),
        };
        let to = if matches!(kind, Mask | Picture) { total } else { (from + 3.).min(total) };
        Self {
            kind,
            block: block_size(),
            text,
            colour,
            custom: None,
            centre,
            path: Default::default(),
            size,
            from,
            to,
            image: None,
            video: None,
            lettering: Default::default(),
            opacity: if kind == Focus { 0.64 } else { 1. },
            animation: None,
        }
    }
    pub fn fraction(&self, time: f64) -> f64 {
        ((time - self.from) / (self.to - self.from).max(0.000001)).clamp(0., 1.)
    }
    pub fn absolute(&self, at: f64) -> f64 {
        self.from + at * (self.to - self.from)
    }
    pub fn pose(&self, time: f64) -> Keyframe {
        let at = self.fraction(time);
        self.path.at(at).unwrap_or(Keyframe { at, centre: self.centre, size: self.size })
    }
    pub fn set_pose(&mut self, key: Keyframe) -> bool {
        if self.path.is_empty() {
            self.centre = key.centre;
            self.size = key.size;
            true
        } else {
            self.path.put(key, 0.0004 / (self.to - self.from).max(0.001))
        }
    }
    pub fn motion(&self) -> Animation {
        if matches!(self.kind, GraphicKind::Mask | GraphicKind::Mosaic) {
            return Animation::Still;
        }
        self.animation.unwrap_or(if matches!(self.kind, GraphicKind::Title | GraphicKind::Focus) { Animation::Fade } else { Animation::Still })
    }

    pub fn label(&self) -> &str {
        match self.kind {
            GraphicKind::Title => &self.text,
            GraphicKind::Mask => tr("Скрыто", "Cover"),
            GraphicKind::Mosaic => tr("Мозаика", "Pixelate"),
            GraphicKind::Focus => tr("Подсветка", "Spotlight"),
            GraphicKind::Box => tr("Рамка", "Outline"),
            GraphicKind::Arrow => tr("Стрелка", "Arrow"),
            GraphicKind::Picture => self
                .image
                .as_ref()
                .or_else(|| self.video.as_ref().map(|v| &v.path))
                .and_then(|p| p.file_stem())
                .and_then(|n| n.to_str())
                .unwrap_or(tr("Картинка", "Image")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Snapshot {
    pub(super) parts: Vec<Part>,
    pub(super) chosen: usize,
    volumes: HashMap<PathBuf, Vec<f32>>,
    #[serde(default)]
    included: HashMap<PathBuf, Vec<bool>>,
    frame: Frame,
    blur: bool,
    place: f32,
    fade: f64,
    picture_fade: f64,
    #[serde(default)]
    transition: f64,
    #[serde(default)]
    audio: AudioMode,
    grade: Grade,
    styles: HashMap<PathBuf, guide::Style>,
    pub(super) graphics: Vec<Graphic>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) cues: Vec<Cue>,
    product: Product,
    container: Container,
    fps: u32,
    height: u32,
    codec: CodecWish,
    quality: Quality,
    bounded: bool,
    limit: u32,
    gif_fps: u32,
    gif_width: u32,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Document {
    pub(super) version: u32,
    pub(super) montage: Snapshot,
    #[serde(default)]
    pub(super) position: f64,
}

static OPEN: std::sync::LazyLock<Arc<Mutex<Option<PathBuf>>>> = std::sync::LazyLock::new(Default::default);

pub(super) fn picked() -> Option<PathBuf> {
    OPEN.lock().unwrap().take()
}

pub(super) fn is_project(path: &Path) -> bool {
    path.file_name().unwrap_or_default().to_string_lossy().to_ascii_lowercase().ends_with(".replay.json")
}

pub(super) fn container_of(path: &Path) -> Container {
    match path.extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase().as_str() {
        "mkv" | "webm" => Container::Mkv,
        "mov" => Container::Mov,
        _ => Container::Mp4,
    }
}

pub(super) fn mixed(info: &Info) -> bool {
    info.sound.len() > 1 && matches!(info.sound[0].title.as_str(), "Mix" | "Всё вместе" | "Микс")
}

pub(super) fn default_levels(info: &Info) -> Vec<f32> {
    if !mixed(info) {
        // An imported movie can have alternative languages or commentary.
        return (0..info.sound.len()).map(|n| if n == 0 { 1. } else { 0. }).collect();
    }
    let tracks = &info.sound[1..];
    let system = tracks.iter().any(|t| matches!(t.title.as_str(), "System" | "Система"));
    tracks.iter().map(|t| if !system || matches!(t.title.as_str(), "System" | "Система" | "Microphone" | "Микрофон") { 1. } else { 0. }).collect()
}

/// An original isolated track can live outside the stereo mix without
/// being muted. The system track already contains game and chat audio.
pub(super) fn default_mixer(info: &Info) -> (Vec<f32>, Vec<bool>) {
    let levels = default_levels(info);
    if mixed(info) {
        let included = levels.iter().map(|v| *v > 0.).collect();
        (vec![1.; levels.len()], included)
    } else {
        let included = vec![true; levels.len()];
        (levels, included)
    }
}

pub(super) fn modified(path: &Path) -> Option<SystemTime> {
    path.metadata().ok()?.modified().ok()
}

impl Editor {
    pub(super) fn snapshot(&self) -> Snapshot {
        Snapshot {
            parts: self.parts.clone(),
            chosen: self.chosen,
            volumes: self.volumes.clone(),
            included: self.included.clone(),
            frame: self.frame,
            blur: self.blur,
            place: self.place,
            fade: self.fade,
            picture_fade: self.effects.fade,
            transition: self.transition,
            audio: self.effects.audio,
            grade: self.effects.grade,
            styles: self.effects.guides.iter().map(|(p, g)| (p.clone(), g.style.clone())).collect(),
            graphics: self.graphics.clone(),
            cues: self.effects.cues.clone(),
            product: self.product,
            container: self.container,
            fps: self.fps,
            height: self.height,
            codec: self.codec,
            quality: self.quality,
            bounded: self.bounded,
            limit: self.limit,
            gif_fps: self.gif_fps,
            gif_width: self.gif_width,
        }
    }

    pub(super) fn remember(&mut self) {
        self.record_change(self.snapshot());
    }

    pub(super) fn record_change(&mut self, before: Snapshot) {
        if self.past.last() != Some(&before) {
            self.past.push(before);
            if self.past.len() > 100 {
                self.past.remove(0);
            }
        }
        self.future.clear();
        self.draft.changed();
    }

    pub(super) fn undo(&mut self, back: bool, t: f64) {
        let before = self.snapshot();
        let (from, to) = if back { (&mut self.past, &mut self.future) } else { (&mut self.future, &mut self.past) };
        if let Some(snapshot) = from.pop() {
            to.push(before);
            self.restore(snapshot, t);
            self.draft.changed();
        }
    }

    pub(super) fn restore(&mut self, state: Snapshot, t: f64) {
        self.lane_drag = None;
        self.drag = None;
        self.frozen = None;
        self.parts = state.parts;
        self.chosen = state.chosen.min(self.parts.len().saturating_sub(1));
        self.volumes = state.volumes;
        self.included = state.included;
        self.frame = state.frame;
        self.blur = state.blur;
        self.place = state.place;
        self.fade = state.fade;
        self.effects.grade = state.grade;
        self.effects.fade = state.picture_fade;
        self.transition = state.transition.clamp(0., 2.);
        self.effects.audio = state.audio;
        self.effects.guides.retain(|path, g| state.styles.contains_key(path) || !g.track.is_empty());
        for (path, guide) in &mut self.effects.guides {
            guide.style = state.styles.get(path).cloned().unwrap_or_default();
        }
        for (path, style) in state.styles {
            self.effects.guides.entry(path).or_insert_with(|| Guide { track: Default::default(), style });
        }
        self.effects.cues = state.cues;
        self.selected_cue = self.selected_cue.filter(|&i| i < self.effects.cues.len());
        self.graphics = state.graphics;
        self.selected_layer = self.selected_layer.min(self.graphics.len().saturating_sub(1));
        self.moving_layer = None;
        self.product = state.product;
        self.container = state.container;
        self.fps = state.fps;
        self.height = state.height;
        self.codec = state.codec;
        self.quality = state.quality;
        self.bounded = state.bounded;
        self.limit = state.limit;
        self.gif_fps = state.gif_fps;
        self.gif_width = state.gif_width;
        self.rebuild_layers();
        self.send(t.min(length(&self.parts)));
    }

    pub(super) fn duplicate(&mut self) {
        if let Some(p) = self.parts.get(self.chosen).cloned() {
            self.remember();
            self.chosen += 1;
            self.parts.insert(self.chosen, p);
            self.ripple(Edit::Duplicate(self.chosen - 1));
            self.send(length(&self.parts[..self.chosen]));
        }
    }

    pub(crate) fn pick_project(&self, s: &mut Shared) {
        let owner = s.waker;
        let folder = s.c.output.folder.clone();
        let pick = OPEN.clone();
        s.aside(
            move || {
                crate::settings::pick_path(
                    owner.handle(),
                    &folder,
                    false,
                    &[
                        (tr("Видео и проекты RePlay", "Videos and RePlay projects"), "*.replay.json;*.mp4;*.mkv;*.mov;*.webm"),
                        (tr("Проекты RePlay", "RePlay projects"), "*.replay.json"),
                    ],
                )
            },
            move |_, p| *pick.lock().unwrap() = p,
        );
    }

    pub(crate) fn save_project(&mut self, s: &mut Shared) -> bool {
        self.save_as(s, None)
    }
    fn save_as(&mut self, s: &mut Shared, chosen: Option<PathBuf>) -> bool {
        let Some(first) = self.parts.first() else {
            return false;
        };
        let parent = first.path.parent().unwrap_or(Path::new("."));
        let name = files::clean(&first.path.file_stem().unwrap_or_default().to_string_lossy());
        let replace =
            self.project.as_deref().filter(|p| chosen.is_none() && self.loaded_project.is_some() && self.loaded_project == modified(p)).map(Path::to_owned);
        let dest = chosen.or_else(|| replace.clone()).unwrap_or_else(|| files::free(parent, &name, "replay.json"));
        let mut state = self.snapshot();
        state.map_sources(|path| if path.parent() == dest.parent() { PathBuf::from(path.file_name().unwrap_or_default()) } else { path.to_owned() });
        let store = || -> std::io::Result<()> {
            let bytes = serde_json::to_vec_pretty(&Document { version: 1, montage: state, position: self.time() })?;
            if bytes.len() > 8 * 1024 * 1024 {
                return Err(std::io::Error::other(tr("Слишком большой проект", "Project too large")));
            }
            if replace.is_some() {
                // Replace only the same, explicitly opened project. Never a video.
                let next = files::free(dest.parent().unwrap_or(Path::new(".")), &name, "replay.tmp");
                let temp = files::Pending::new(&next)?;
                std::fs::write(temp.path(), &bytes)?;
                if modified(&dest) != self.loaded_project {
                    return Err(std::io::Error::other(tr("Проект изменился на диске", "Project changed on disk")));
                }
                std::fs::rename(temp.path(), &dest)?;
            } else {
                let temp = files::Pending::new(&dest)?;
                std::fs::write(temp.path(), &bytes)?;
                temp.publish()?;
            }
            Ok(())
        };
        match store() {
            Ok(()) => {
                self.loaded_project = modified(&dest);
                s.say(format!("{} · {}", tr("Проект сохранён", "Project saved"), dest.file_name().unwrap_or_default().to_string_lossy()));
                self.project = Some(dest);
                self.saved_document();
                true
            }
            Err(e) => {
                s.complain(e.to_string());
                false
            }
        }
    }

    /// The library may rename a source while this timeline is in the background.
    pub(crate) fn renamed(&mut self, from: &Path, to: &Path) {
        if from == to {
            return;
        }
        let referenced = |g: &Graphic| g.video.as_ref().is_some_and(|v| v.path == from);
        if !(self.infos.contains_key(from)
            || self.images.contains_key(from)
            || self.graphics.iter().any(referenced)
            || self.effects.cues.iter().any(|cue| cue.path == from)
            || self.past.iter().chain(&self.future).any(|state| state.graphics.iter().any(referenced) || state.cues.iter().any(|c| c.path == from)))
        {
            return;
        }
        let at = self.time();
        let replace = |path: &Path| if path == from { to.to_owned() } else { path.to_owned() };
        if let Some(mut info) = self.infos.remove(from) {
            Arc::make_mut(&mut info).path = to.to_owned();
            self.infos.insert(to.to_owned(), info);
        }
        if let Some(image) = self.images.remove(from) {
            self.images.insert(to.to_owned(), image);
        }
        if let Some(guide) = self.effects.guides.remove(from) {
            self.effects.guides.insert(to.to_owned(), guide);
        }
        for path in &mut self.suggestions {
            *path = replace(path);
        }
        for state in self.past.iter_mut().chain(&mut self.future).chain(&mut self.gesture) {
            state.map_sources(replace);
        }
        self.draft.renamed(replace);
        let mut now = self.snapshot();
        now.map_sources(replace);
        self.peaks.clear();
        self.restore(now, at);
        self.leave();
    }

    pub(super) fn open_project(&mut self, s: &mut Shared, path: &Path) -> Result<(), String> {
        let problem = || tr("Не удалось прочитать проект RePlay", "Unable to read RePlay project").to_string();
        if !is_project(path) || path.metadata().map_err(|_| problem())?.len() > 8 * 1024 * 1024 {
            return Err(problem());
        }
        let mut doc: Document = serde_json::from_slice(&std::fs::read(path).map_err(|_| problem())?).map_err(|_| problem())?;
        if doc.version != 1 {
            return Err(problem());
        }
        let parent = path.parent().unwrap_or(Path::new("."));
        doc.montage.map_sources(|source| {
            let path = if source.is_absolute() { source.to_owned() } else { parent.join(source) };
            s.library.catalog.resolve(&path)
        });
        if Relink::ask(s, path, &doc)? {
            self.pause();
            return Ok(());
        }
        self.open_document(s, path, doc, false)
    }
}

impl Snapshot {
    pub(super) fn same_edits(&self, other: &Snapshot) -> bool {
        if self.chosen == other.chosen {
            return self == other;
        }
        let mut comparable = self.clone();
        comparable.chosen = other.chosen;
        &comparable == other
    }
    pub(super) fn map_sources(&mut self, map: impl Fn(&Path) -> PathBuf) {
        self.included.retain(|k, _| self.parts.iter().any(|p| p.path == *k));
        self.included = std::mem::take(&mut self.included).into_iter().map(|(p, v)| (map(&p), v)).collect();
        self.volumes.retain(|k, _| self.parts.iter().any(|p| p.path == *k));
        self.styles.retain(|k, _| self.parts.iter().any(|p| p.path == *k));
        self.volumes = std::mem::take(&mut self.volumes).into_iter().map(|(p, v)| (map(&p), v)).collect();
        self.styles = std::mem::take(&mut self.styles).into_iter().map(|(p, v)| (map(&p), v)).collect();
        for part in &mut self.parts {
            part.path = map(&part.path);
        }
        for cue in &mut self.cues {
            cue.path = map(&cue.path);
        }
        for g in &mut self.graphics {
            if let Some(movie) = &mut g.video {
                movie.path = map(&movie.path);
            }
            if let Some(path) = g.image.as_mut() {
                *path = map(path);
            }
        }
    }

    pub(super) fn validate(&mut self, infos: &HashMap<PathBuf, Arc<Info>>) -> Result<(), String> {
        let invalid = || tr("Неверные параметры проекта", "Invalid project settings").to_string();
        if self.parts.is_empty() || self.parts.len() > 4096 || self.graphics.len() > 128 || self.styles.len() > 256 || !dub::valid(&self.cues) {
            return Err(invalid());
        }
        let mut sources = std::collections::HashSet::new();
        for part in &mut self.parts {
            let path = &part.path;
            if crate::library::kind_of(path) != Some(crate::library::Kind::Video) || !(0.25..=8.).contains(&part.speed) {
                return Err(invalid());
            }
            if sources.insert(path.clone()) {
                if sources.len() > 256 {
                    return Err(invalid());
                }
                let info = infos.get(path).ok_or_else(invalid)?;
                let (initial, routing) = default_mixer(info);
                let known = self.volumes.contains_key(path);
                let levels = self.volumes.entry(path.clone()).or_insert_with(|| initial.clone());
                if levels.len() != initial.len() {
                    // A replacement file must not unexpectedly unmute anything.
                    return Err(invalid());
                }
                let included = self.included.entry(path.clone()).or_insert_with(|| {
                    // Old documents stored routing in their gains. Keep all
                    // zeros excluded, even if the current default differs.
                    if known { vec![true; levels.len()] } else { routing }
                });
                if included.len() != levels.len() {
                    return Err(invalid());
                }
                for v in levels {
                    *v = v.clamp(0., 2.);
                }
            }
            if let Some(at) = part.hold {
                if at >= infos[path].seconds {
                    return Err(invalid());
                }
            } else {
                part.to = part.to.min(infos[path].seconds);
            }
            if !part.valid() {
                return Err(invalid());
            }
        }
        if !inset::fits(self.graphics.iter().filter_map(|g| g.video.as_ref().map(|_| (g.from, g.to)))) {
            return Err(inset::limit().into());
        }
        for g in &mut self.graphics {
            if g.from < 0. || g.to <= g.from || g.text.len() > 512 || !g.path.valid() {
                return Err(invalid());
            }
            if (usize::from(g.image.is_some()) + usize::from(g.video.is_some())) != usize::from(g.kind == GraphicKind::Picture)
                || g.video.as_ref().is_some_and(|v| !v.valid(g.to - g.from))
            {
                return Err(invalid());
            }
            g.colour = g.colour.min(5);
            g.custom = g.custom.filter(|rgb| *rgb <= 0xffffff);
            g.opacity = g.opacity.clamp(0.02, 1.);
            g.block = g.block.clamp(8, 100);
            if matches!(g.kind, GraphicKind::Mask | GraphicKind::Mosaic) {
                g.opacity = 1.;
                g.animation = None;
            }
            for i in 0..2 {
                g.centre[i] = g.centre[i].clamp(0., 1.);
                g.size[i] = g.size[i].clamp(0.01, 1.);
            }
        }
        for style in self.styles.values_mut() {
            if style.zooms.len() > 8192 {
                return Err(invalid());
            }
            style.smooth = style.smooth.clamp(0., 1.);
            style.scale = style.scale.clamp(0.5, 3.);
            style.power = style.power.clamp(1., 4.);
            let mut before = 0.;
            for z in &mut style.zooms {
                if z.to <= z.from || z.from < before {
                    return Err(invalid());
                }
                z.power = z.power.clamp(1., 4.);
                z.ramp = z.ramp.clamp(0.08, 1.2);
                if let Some(pan) = &mut z.pan_to {
                    for axis in pan {
                        *axis = axis.clamp(0., 1.);
                    }
                }
                for p in &mut z.focus {
                    *p = p.clamp(0., 1.);
                }
                before = z.to;
            }
        }
        self.grade.brightness = self.grade.brightness.clamp(-0.5, 0.5);
        self.grade.contrast = self.grade.contrast.clamp(0., 2.);
        self.grade.saturation = self.grade.saturation.clamp(0., 2.);
        self.grade.level = 1.;
        self.place = self.place.clamp(0., 1.);
        self.fade = self.fade.clamp(0., 5.);
        self.picture_fade = self.picture_fade.clamp(0., 5.);
        self.height = self.height.min(16384);
        self.fps = self.fps.min(500);
        self.limit = self.limit.clamp(1, 4096);
        self.gif_width = self.gif_width.clamp(160, 960);
        self.gif_fps = self.gif_fps.clamp(5, 30);
        Ok(())
    }
}

pub(super) type Destination = Arc<Mutex<Option<Chosen>>>;
pub(super) struct Chosen {
    state: Snapshot,
    project: bool,
    path: PathBuf,
}

impl Editor {
    pub(crate) fn choose_destination(&mut self, s: &mut Shared, project: bool) {
        use crate::destination::{self, Format};
        let Some(first) = self.parts.first() else {
            return;
        };
        self.pause();
        let name = if project { files::clean(&first.path.file_stem().unwrap_or_default().to_string_lossy()) } else { self.export_name() };
        let source = if project { self.project.as_ref().unwrap_or(&first.path) } else { &first.path };
        let folder = source.parent().unwrap_or(&s.c.output.folder).to_owned();
        let format = if project {
            Format::Project
        } else if self.product == Product::Gif {
            Format::Render("gif")
        } else {
            Format::Render(replay_av::extension(self.container))
        };
        let (owner, reply, state) = (s.waker, self.destination.clone(), self.snapshot());
        if let Err(e) = s.try_aside(
            move || destination::choose(owner, &folder, &name, format),
            move |s, result| match result {
                Ok(Some(path)) => *reply.lock().unwrap() = Some(Chosen { state, project, path }),
                Err(e) => s.complain(e),
                Ok(None) => {}
            },
        ) {
            s.complain(e.to_string());
        }
    }
    pub(super) fn destination(&mut self, s: &mut Shared) {
        let Some(choice) = self.destination.lock().unwrap().take() else {
            return;
        };
        if self.parts.is_empty() || self.snapshot() != choice.state {
            s.complain(tr("Монтаж изменился. Укажите имя заново.", "The edit has changed. Choose a file name again."));
        } else if choice.project {
            self.save_as(s, Some(choice.path));
        } else {
            self.export_to(s, Some(choice.path));
        }
    }
}

#[cfg(test)]
mod save_tests {
    use super::*;
    use crate::{app::Main, library::Library, link::Link};

    #[test]
    fn choosing_a_name_never_replaces_an_unrelated_project_or_resumes_a_different_edit() {
        let root = std::env::temp_dir().join(format!("replay-names-{}-{}", std::process::id(), files::unix_ms()));
        std::fs::create_dir(&root).unwrap();
        let mut c = replay_core::config::Config { updates: false, first_run_done: true, ..Default::default() };
        c.output.folder = root.clone();
        let mut m = Main::new(Waker::NONE, Link::fixed(None, None), Library::fixed(vec![]), c, |_| {});
        let source = root.join("слой.mp4");
        let dest = root.join("Версия 2.replay.json");
        let busy = root.join("другой.replay.json");
        let (ed, s) = (&mut m.editor, &mut m.s);
        ed.parts.push(Part { hold: None, path: source.clone(), from: 0.5, to: 3., speed: 1. });
        assert!(ed.save_project(s));
        let original = ed.project.clone().unwrap();
        let before = std::fs::read(&original).unwrap();
        let pick = |e: &Editor, p: &Path| *e.destination.lock().unwrap() = Some(Chosen { state: e.snapshot(), path: p.to_owned(), project: true });
        pick(ed, &busy);
        std::fs::write(&busy, b"other project").unwrap();
        ed.destination(s);
        assert_eq!(std::fs::read(&busy).unwrap(), b"other project");
        assert_eq!(ed.project.as_ref(), Some(&original));
        pick(ed, &dest);
        ed.parts[0].to = 2.;
        ed.destination(s);
        assert!(!dest.exists());
        pick(ed, &dest);
        ed.destination(s);
        assert_eq!(ed.project.as_ref(), Some(&dest));
        ed.parts[0].speed = 2.;
        assert!(ed.save_project(s));
        assert_eq!(std::fs::read(&original).unwrap(), before);
        let saved: Document = serde_json::from_slice(&std::fs::read(&dest).unwrap()).unwrap();
        let p = &saved.montage.parts[0];
        assert_eq!(p.path, Path::new("слой.mp4"));
        assert_eq!((p.from, p.to, p.speed), (0.5, 2., 2.));
        drop(m);
        for path in [original, dest, busy] {
            std::fs::remove_file(path).unwrap();
        }
        std::fs::remove_dir(root).unwrap();
    }
}
