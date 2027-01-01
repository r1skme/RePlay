//! Timeline handles for camera moves and overlays. A camera move belongs to
//! source time. A graphic belongs to the finished movie. Both use the same
//! display-time constraints, even across a cut or a change in playback speed.
use super::*;

pub(super) const SOUND_HEIGHT: f32 = 29.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Camera(usize, usize),
    Graphic(usize),
    Audio(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Handle {
    Left,
    Body,
    Right,
}

#[derive(Clone, Copy)]
struct Span {
    target: Target,
    from: f64,
    to: f64,
    min: f64,
    max: f64,
    rate: f64,
    /// Full timeline position of source second zero.
    origin: f64,
    source_speed: f64,
}

impl Span {
    fn drag(self, handle: Handle, delta: f64, points: &[f64], radius: f64) -> (f64, f64) {
        let Span { from, to, min, max, rate, .. } = self;
        let duration = to - from;
        let least = duration.min(match self.target {
            Target::Camera(_, _) => 0.35,
            Target::Graphic(_) => 1. / rate,
            Target::Audio(_) => 0.01,
        });
        let snap = |v: f64| points.iter().map(|p| p - v).filter(|d| d.abs() <= radius).min_by(|a, b| a.abs().total_cmp(&b.abs()));
        let frame = |v: f64| self.origin + ((v - self.origin) * rate).round() / rate;
        match handle {
            Handle::Left => {
                let t = from + delta;
                let next = snap(t).map_or_else(|| frame(t), |d| t + d);
                (next.max(min).min(to - least), to)
            }
            Handle::Right => {
                let t = to + delta;
                let next = snap(t).map_or_else(|| frame(t), |d| t + d);
                (from, next.min(max).max(from + least))
            }
            Handle::Body => {
                let a = from + delta;
                let b = to + delta;
                let snap_shift = snap(a).into_iter().chain(snap(b)).min_by(|a, b| a.abs().total_cmp(&b.abs()));
                let next = snap_shift.map_or_else(|| frame(a), |d| a + d);
                let start = next.min(max - duration).max(min);
                (start, (start + duration).min(max))
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Motion {
    span: Span,
    handle: Handle,
    x: f32,
    playhead: f64,
    moved: bool,
    original_trim: (f64, f64),
}

#[derive(Default)]
pub(super) struct Rows {
    levels: Vec<usize>,
    pub count: usize,
}

impl Rows {
    /// Share a lane when time spans do not overlap. The layer picker stays
    /// available with more than three simultaneous graphics on small screens.
    pub fn for_graphics(graphics: &[Graphic]) -> Self {
        let mut levels = vec![0; graphics.len()];
        let mut end = [0.; 3];
        let mut sorted: Vec<_> = (0..graphics.len()).collect();
        sorted.sort_by(|a, b| graphics[*a].from.total_cmp(&graphics[*b].from));
        let mut count = 0;
        for i in sorted {
            let level = end.iter().position(|v| *v <= graphics[i].from).unwrap_or(2);
            levels[i] = level;
            end[level] = end[level].max(graphics[i].to);
            count = count.max(level + 1);
        }
        Self { levels, count }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Viewport {
    pub view: Rect,
    pub y: f32,
    pub scale: f32,
    pub left: f64,
    pub total: f64,
    pub time: f64,
}

impl Editor {
    pub(super) fn lanes(&mut self, ui: &mut Ui, v: Viewport, rows: &Rows, has_zoom: bool) -> f32 {
        let Viewport { view, mut y, scale, left, total, time } = v;
        let x_of = |at: f64| view.x + (at * scale as f64 - left) as f32;
        let mut pressed = None;
        let mut paint = |ui: &mut Ui, b: Rect, title: &str, ink: Colour, span: Span, on: bool| {
            let area = b.common(view);
            if area.w < 1. {
                return;
            }
            let key = match span.target {
                Target::Camera(n, i) => id("camera bar", n * 8192 + i),
                Target::Graphic(i) => id("graphic bar", i),
                Target::Audio(i) => id("sound bar", i),
            };
            let hit = ui.touch(key, area);
            let grip = 7_f32.min(b.w * 0.28);
            let handle = if ui.i.mouse.0 < b.x + grip {
                Handle::Left
            } else if ui.i.mouse.0 > b.right() - grip {
                Handle::Right
            } else {
                Handle::Body
            };
            if hit.hot || hit.held {
                ui.s.pointer = if handle == Handle::Body { Pointer::Hand } else { Pointer::Across };
            }
            if hit.pressed {
                pressed = Some(Motion { span, handle, x: ui.i.mouse.0, playhead: time, moved: false, original_trim: (0., 0.) });
            }
            ui.c.fill(
                area,
                3.,
                ink.fade(if hit.hot || hit.held {
                    0.4
                } else if on {
                    0.27
                } else {
                    0.17
                }),
            );
            if area.w > 42. {
                let bounds = if matches!(span.target, Target::Audio(_)) { rect(area.x, area.y, area.w, 15.) } else { area };
                ui.c.text(bounds.pad(7., 0.), title, Style::SmallStrong, ink, Align::Centre);
            }
            if on || hit.hot || hit.held {
                for x in [b.x + 3., b.right() - 4.5] {
                    if area.w > 14. && x >= area.x && x < area.right() - 1. {
                        ui.c.fill(rect(x, b.y + 3., 1.5, b.h - 6.), 0.7, ink);
                    }
                }
            }
            if hit.hot {
                let tip = if area.w < 80. {
                    format!("{title}  ·  {} – {}", fine(span.from.max(0.)), fine(span.to.min(total)))
                } else {
                    tr("Потяните за край или переместите полосу. Shift отключает привязку.", "Drag an edge or move the bar. Hold Shift to disable snapping.")
                        .to_owned()
                };
                ui.tip(key, hit, area, &tip);
            }
        };
        if has_zoom {
            let mut start = 0.;
            for (n, p) in self.parts.iter().enumerate() {
                if p.hold.is_none()
                    && x_of(start + p.seconds()) >= view.x
                    && x_of(start) <= view.right()
                    && let Some(guide) = self.effects.guides.get(&p.path)
                {
                    let zooms = &guide.style.zooms;
                    let origin = start - p.from / p.speed;
                    let map = |v: f64| origin + v / p.speed;
                    let first = zooms.partition_point(|z| z.to <= p.from.max((left / scale as f64 - origin) * p.speed));
                    for (j, z) in zooms[first..].iter().take_while(|z| z.from < p.to).enumerate() {
                        let i = first + j;
                        let from = map(z.from);
                        let to = map(z.to);
                        let x = x_of(from.max(start));
                        if x > view.right() {
                            break;
                        }
                        let b = rect(x, y, (x_of(to.min(start + p.seconds())) - x - 2.).max(2.), 16.);
                        let min = i.checked_sub(1).map_or(p.from, |prev| zooms[prev].to.max(p.from)).min(z.from);
                        let max = zooms.get(i + 1).map_or(p.to, |next| next.from.min(p.to)).max(z.to);
                        let span = Span {
                            target: Target::Camera(n, i),
                            from,
                            to,
                            min: map(min),
                            max: map(max),
                            origin,
                            source_speed: p.speed,
                            rate: (self.infos[&p.path].rate() * p.speed).max(1.),
                        };
                        let ink = if ui.t.dark { hex(0x78C6F5) } else { hex(0x156D9E) };
                        let name = if z.disabled { tr("Выкл.", "Off").to_string() } else { format!("{:.1}×", z.power) };
                        paint(ui, b, &name, if z.disabled { ui.t.muted } else { ink }, span, self.panel == Panel::Zoom && time >= from && time < to);
                    }
                }
                start += p.seconds();
            }
            y += 18.;
        }
        if !self.graphics.is_empty() {
            let rate = self.output().1.max(1.);
            for (i, g) in self.graphics.iter().enumerate() {
                let x = x_of(g.from);
                if x > view.right() || x_of(g.to) < view.x || g.from >= total {
                    continue;
                }
                let b = rect(x, y + rows.levels[i] as f32 * 18., (x_of(g.to.min(total)) - x - 2.).max(2.), 16.);
                let ink = if ui.t.dark { hex(0xC1A3F5) } else { hex(0x7541BC) };
                let title = g.label();
                let span = Span { target: Target::Graphic(i), from: g.from, to: g.to.min(total), min: 0., max: total, origin: 0., source_speed: 1., rate };
                paint(ui, b, if g.path.is_empty() { title } else { "" }, ink, span, self.panel == Panel::Layers && self.selected_layer == i);
                for key in g.path.visible() {
                    let x = x_of(g.absolute(key.at));
                    let y = b.middle().1;
                    if x >= view.x && x < view.right() {
                        let colour = if (time - g.absolute(key.at)).abs() < 0.0004 { ui.t.accent } else { ink };
                        ui.c.shape(&[(x - 4., y), (x, y - 5.), (x + 4., y), (x, y + 5.)], colour);
                    }
                }
            }
            y += rows.count as f32 * 18.;
        }

        for role in Role::ALL {
            let mut any = false;
            for (i, c) in self.effects.cues.iter().enumerate().filter(|(_, c)| c.role == role) {
                any = true;
                let x = x_of(c.at);
                let to = c.end().min(total);
                if x > view.right() || x_of(to) < view.x || c.at >= total {
                    continue;
                }
                let (min, max) = cues::bounds(&self.effects.cues, role, c.at, Some(i), total);
                let span = Span { target: Target::Audio(i), from: c.at, to, min, max, origin: 0., source_speed: 1., rate: replay_av::RATE as f64 };
                let ink = match (role, ui.t.dark) {
                    (Role::Voice, true) => hex(0x72DFC5),
                    (Role::Voice, false) => hex(0x007966),
                    (Role::Background, true) => hex(0xF6BF72),
                    (Role::Background, false) => hex(0x975100),
                };
                let name = c.path.file_stem().unwrap_or_default().to_string_lossy();
                let title = if name.eq_ignore_ascii_case(role.name()) { role.name().to_owned() } else { format!("{}  ·  {}", role.name(), name) };
                let b = rect(x, y, (x_of(to) - x - 2.).max(2.), SOUND_HEIGHT - 2.);
                let muted = c.volume == 0. || self.effects.audio == AudioMode::Silent;
                let colour = if muted { ui.t.muted } else { ink };
                paint(ui, b, &title, colour, span, self.cue_index() == Some(i));
                let visible = b.common(view).pad(5., 0.);
                let sample = |pos: f32| c.from + ((pos - x) / scale) as f64;
                if visible.w > 5.
                    && let Some(peaks) = self.peaks.visible(&c.path, 0, sample(visible.x), sample(visible.right()), self.waker)
                {
                    let mut pos = visible.x;
                    let middle = if b.w > 42. { b.bottom() - 7. } else { b.middle().1 };
                    let scale = if b.w > 42. { 5. } else { 10. };
                    while pos + 1.5 <= visible.right() {
                        if let Some(level) = peaks.peak(sample(pos), sample(pos + 2.5)) {
                            let height = scale * ((level as f32 / 255.) * c.volume).clamp(0., 1.).sqrt();
                            ui.c.fill(rect(pos, middle - height.max(0.5), 1.55, 2. * height.max(0.5)), 0.65, colour.fade(if muted { 0.35 } else { 0.84 }));
                        }
                        pos += 2.5;
                    }
                }
            }
            if any {
                y += SOUND_HEIGHT;
            }
        }
        if let Some(mut m) = pressed {
            match m.span.target {
                Target::Camera(n, _) => {
                    self.panel = Panel::Zoom;
                    self.chosen = n;
                }
                Target::Audio(i) => {
                    self.panel = Panel::Audio;
                    self.selected_cue = Some(i);
                    let cue = &self.effects.cues[i];
                    m.original_trim = (cue.from, cue.to);
                    if m.handle == Handle::Left {
                        m.span.min = m.span.min.max(cue.at - cue.from);
                    } else if m.handle == Handle::Right {
                        m.span.max = m.span.max.min(cue.at + cue.duration - cue.from);
                    }
                    ui.scroll_to(id("audio clip scroll", 0), 0.);
                }
                Target::Graphic(i) => {
                    self.panel = Panel::Layers;
                    self.selected_layer = i;
                    if let Some(asset) = &self.graphics[i].video {
                        m.original_trim = (asset.start, asset.duration);
                        if !asset.repeat && asset.speed > 0. {
                            match m.handle {
                                Handle::Left => m.span.min = m.span.min.max(m.span.from - asset.start / asset.speed),
                                Handle::Right => m.span.max = m.span.max.min(m.span.from + asset.seconds()),
                                Handle::Body => {}
                            }
                        }
                    }
                }
            }
            self.pause();
            self.lane_drag = Some(m);
            ui.s.again = true;
        }
        if let Some(motion) = self.lane_drag.take() {
            self.move_lane(ui, motion, v);
        }
        y
    }

    fn move_lane(&mut self, ui: &mut Ui, mut motion: Motion, v: Viewport) {
        let span = motion.span;
        let dx = ui.i.mouse.0 - motion.x;
        let done = !ui.i.down || ui.i.released;
        if !motion.moved && dx.abs() >= 3. {
            self.remember();
            motion.moved = true;
        }
        let (mut from, mut to) = (span.from, span.to);
        if motion.moved {
            let mut points = vec![motion.playhead, span.min, span.max];
            let mut start = 0.;
            for p in &self.parts {
                points.push(start);
                start += p.seconds();
            }
            for (i, g) in self.graphics.iter().enumerate() {
                if span.target != Target::Graphic(i) {
                    points.extend([g.from, g.to]);
                }
            }
            for (i, c) in self.effects.cues.iter().enumerate() {
                if span.target != Target::Audio(i) {
                    points.extend([c.at, c.end()]);
                }
            }
            let radius = if ui.i.shift { -1. } else { 6. / v.scale as f64 };
            (from, to) = span.drag(motion.handle, dx as f64 / v.scale as f64, &points, radius);
            match span.target {
                Target::Camera(n, i) => {
                    let Some(p) = self.parts.get(n) else { return };
                    let Some(guide) = self.effects.guides.get_mut(&p.path) else { return };
                    let zooms = &mut guide.style.zooms;
                    if i >= zooms.len() {
                        return;
                    }
                    let low = i.checked_sub(1).map_or(0., |k| zooms[k].to);
                    let high = zooms.get(i + 1).map_or(self.infos[&p.path].seconds, |z| z.from);
                    let original = |v: f64| (v - span.origin) * span.source_speed;
                    zooms[i].automatic = false;
                    zooms[i].from = original(from).max(low);
                    zooms[i].to = original(to).min(high);
                }
                Target::Audio(i) => {
                    let Some(c) = self.effects.cues.get_mut(i) else { return };
                    let (a, b) = motion.original_trim;
                    c.at = from;
                    c.from = if motion.handle == Handle::Left { (a + (from - span.from)).max(0.) } else { a };
                    c.to = if motion.handle == Handle::Right { (a + (to - from)).min(c.duration) } else { b };
                }
                Target::Graphic(i) => {
                    if let Some(g) = self.graphics.get(i) {
                        let mut trial = g.clone();
                        (trial.from, trial.to) = (from, to);
                        if let Some(asset) = &mut trial.video {
                            if motion.handle == Handle::Left {
                                let start = motion.original_trim.0 + (from - span.from) * asset.speed;
                                asset.start = if asset.repeat { start.rem_euclid(asset.duration) } else { start.max(0.) };
                            }
                            if !asset.valid(to - from) || !movies::active(&self.graphics, i, &trial) {
                                if done {
                                    self.warning = Some(inset::limit().into());
                                }
                                trial = g.clone();
                                (from, to) = (g.from, g.to);
                            }
                        }
                        self.graphics[i] = trial;
                        self.rebuild_layers();
                    }
                }
            }
            let label = format!("{}  –  {}   ·   {}", fine(from.max(0.)), fine(to.min(v.total)), fine(to - from));
            let width = ui.c.measure(&label, Style::SmallStrong) + 24.;
            let x = (ui.i.mouse.0 - width / 2.).clamp(v.view.x, (v.view.right() - width).max(v.view.x));
            let tag = rect(x, v.y - 31., width, 26.);
            ui.c.fill(tag, 6., ui.t.raised);
            ui.c.text(tag, &label, Style::SmallStrong, ui.t.text, Align::Centre);
            ui.s.again = true;
        }
        if done {
            let (lo, hi) = if let Target::Camera(n, _) = span.target {
                let lo = length(&self.parts[..n]);
                (lo, lo + self.parts[n].seconds())
            } else {
                (0., v.total)
            };
            if let Target::Audio(_) = span.target {
                if motion.moved {
                    self.player.tell(Cmd::Gains(self.mix()));
                }
                let at = if motion.moved { from } else { ((motion.x - v.view.x) as f64 + v.left) / v.scale as f64 };
                self.pause_at(at.clamp(from, to.max(from)));
            } else if !motion.moved
                && let Target::Graphic(i) = span.target
                && let Some(g) = self.graphics.get(i)
                && !g.path.is_empty()
            {
                let at = ((motion.x - v.view.x) as f64 + v.left) / v.scale as f64;
                let key = g
                    .path
                    .visible()
                    .map(|k| g.absolute(k.at))
                    .filter(|t| (*t - at).abs() * v.scale as f64 <= 7.)
                    .min_by(|a, b| (*a - at).abs().total_cmp(&(*b - at).abs()));
                self.pause_at(key.unwrap_or(at).clamp(g.from, (g.to - 0.0001).max(g.from)));
            } else {
                self.pause_at((from.max(lo) + to.min(hi)) / 2.);
            }
        } else {
            self.lane_drag = Some(motion);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapping_is_reversible_and_cannot_cross_adjacent_zooms() {
        let span = Span { target: Target::Camera(1, 2), from: 4., to: 6., min: 3.5, max: 10., origin: 2., source_speed: 2., rate: 60. };
        assert_eq!(span.drag(Handle::Body, -5., &[], 0.1), (3.5, 5.5));
        assert_eq!(span.drag(Handle::Body, 8., &[], 0.1), (8., 10.));
        assert_eq!(span.drag(Handle::Body, 1.96, &[8.], 0.1), (6., 8.));
        assert_eq!(span.drag(Handle::Body, 1.96, &[8.], -1.), (2. + 238. / 60., 4. + 238. / 60.));
        assert_eq!(span.drag(Handle::Left, 8., &[], 0.1), (5.65, 6.));
        assert_eq!(span.drag(Handle::Right, -8., &[], 0.1), (4., 4.35));
    }
}
