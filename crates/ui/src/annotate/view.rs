use super::*;

#[derive(Clone, Copy)]
struct View {
    at: Point,
    k: f32,
}
impl View {
    fn project(self, p: Point) -> Point {
        (self.at.0 + p.0 * self.k, self.at.1 + p.1 * self.k)
    }
    fn point(self, p: Point) -> Point {
        ((p.0 - self.at.0) / self.k, (p.1 - self.at.1) / self.k)
    }
    fn rect(self, r: Rect) -> Rect {
        let (x, y) = self.project((r.x, r.y));
        rect(x, y, r.w * self.k, r.h * self.k)
    }
}

impl Editor {
    fn fit(&self, r: Rect, dpi: f32) -> f32 {
        let crop = self.sheet.bounds();
        ((r.w - 52.).max(1.) / crop.w).min((r.h - 52.).max(1.) / crop.h).min(1. / dpi)
    }
    pub(super) fn display_scale(&self, r: Rect, dpi: f32) -> f32 {
        self.fit(r, dpi) * self.zoom * dpi
    }

    fn view(&self, r: Rect, dpi: f32) -> View {
        let k = self.fit(r, dpi) * self.zoom;
        let (x, y) = self.sheet.bounds().middle();
        let (u, v) = r.middle();
        View { at: (u + self.pan.0 - x * k, v + self.pan.1 - y * k), k }
    }
    pub(super) fn magnify(&mut self, r: Rect, dpi: f32, at: Point, mul: f32) {
        let old = self.view(r, dpi).point(at);
        self.zoom = (self.zoom * mul).clamp(0.25, 64.);
        let now = self.view(r, dpi).project(old);
        self.pan.0 += at.0 - now.0;
        self.pan.1 += at.1 - now.1;
    }

    pub(super) fn workspace(&mut self, ui: &mut Ui, r: Rect) {
        self.surface(ui, r, false)
    }
    pub(super) fn fixed_workspace(&mut self, ui: &mut Ui, r: Rect) {
        self.surface(ui, r, true)
    }
    fn surface(&mut self, ui: &mut Ui, r: Rect, fixed: bool) {
        let t = ui.touch(id("art board", 0), r);
        let dpi = ui.c.scale;
        if !fixed && t.hot && ui.i.wheel != 0. && self.drag.is_none() {
            self.magnify(r, dpi, ui.i.mouse, 1.18f32.powf(ui.i.wheel));
        }
        let crop = self.sheet.crop;
        let (w, h) = (crop.w, crop.h);
        let k = self.fit(r, dpi) * self.zoom;
        let limit = |outer: f32, inner: f32| ((outer + inner * k) * 0.5 - 50.).max(0.);
        self.pan.0 = self.pan.0.clamp(-limit(r.w, w), limit(r.w, w));
        self.pan.1 = self.pan.1.clamp(-limit(r.h, h), limit(r.h, h));
        let map = if fixed { View { at: (0., 0.), k: 1. / dpi } } else { self.view(r, dpi) };
        let image = map.rect(crop);
        let on = t.hot && image.has(ui.i.mouse);
        let (x, y) = map.point(ui.i.mouse);
        let p = (x.round().clamp(crop.x, crop.right()), y.round().clamp(crop.y, crop.bottom()));
        let over = |m: &Mark| m.hit(ui.c, p, 4. / map.k);
        let hit = self.sheet.marks.iter().rposition(over);
        let handle = self.selected.and_then(|n| {
            let m = &self.sheet.marks[n];
            let near = |v: Point| (p.0 - v.0).hypot(p.1 - v.1) * map.k < 8.;
            if m.tool.resize() && (near(m.a) || near(m.b)) { Some(near(m.b)) } else { None }
        });
        if t.hot {
            ui.s.pointer = if !on || ui.i.ctrl || (hit.is_some() && self.tool == Tool::Select) || handle.is_some() {
                Pointer::Hand
            } else if self.tool.caption() {
                Pointer::Text
            } else if self.tool == Tool::Select {
                Pointer::Arrow
            } else {
                Pointer::Cross
            };
        }
        if t.right {
            self.cancel_drag();
            self.choose(Tool::Select);
        }
        if t.pressed && (!fixed || !ui.i.ctrl) {
            let selected = self.selected.filter(|_| handle.is_some()).or_else(|| hit.filter(|n| self.tool == Tool::Select || self.selected == Some(*n)));
            if ui.i.ctrl || !on && handle.is_none() {
                self.drag = Some(Drag::Pan(self.pan));
            } else if let Some(n) = selected {
                self.select(n);
                let original = self.sheet.marks[n].clone();
                if original.tool.caption() && t.double {
                    ui.focus_text(id("caption", 0), &self.text);
                } else {
                    self.drag = Some(Drag::Move { start: p, original, end: handle });
                }
            } else if self.tool == Tool::Select {
                self.selected = None;
                if !fixed {
                    self.drag = Some(Drag::Pan(self.pan));
                }
            } else if self.tool == Tool::Dropper {
                let (x, y) = ((p.0 as u32).min(self.source.width - 1), (p.1 as u32).min(self.source.height - 1));
                let idx = ((y * self.source.width + x) * 4) as usize;
                if let Some(values) = self.preview.sample(&self.sheet, &self.source) {
                    let b = &values[idx..idx + 3];
                    self.colour = u32::from_be_bytes([0, b[2], b[1], b[0]]);
                    self.say(format!("#{:06X}   ·   RGB  {}, {}, {}", self.colour, b[2], b[1], b[0]), false);
                } else {
                    self.say(tr("Подождите, пока обновится фильтр", "Wait for the filter to finish"), false);
                }
            } else {
                self.selected = None;
                let mut m = Mark::new(self.tool, p, self.colour, self.weight);
                m.filled = self.filled;
                if self.tool == Tool::Cursor {
                    m.label.clone_from(&self.extra.cursor);
                }
                if self.tool == Tool::Emoji {
                    m.label.clone_from(&self.extra.emoji);
                }
                if self.tool.caption() {
                    m.label.clone_from(&self.text);
                }
                self.drag = Some(Drag::Draw(m));
            }
            ui.s.again = true;
        }
        if let Some(drag) = &mut self.drag {
            match drag {
                Drag::Pan(pan) => {
                    let d = ui.dragged();
                    self.pan = (pan.0 + d.0, pan.1 + d.1);
                    if t.held {
                        ui.s.pointer = Pointer::Hand;
                    }
                }
                Drag::Move { start, original, end } => {
                    if let Some(n) = self.selected {
                        let mut m = original.clone();
                        match end {
                            Some(false) => m.a = p,
                            Some(true) => m.stretch(p, ui.i.shift),
                            None => {
                                let b = m.bounds(ui.c);
                                let clamp = |v: f32, lo: f32, hi: f32| v.clamp(lo.min(0.), hi.max(0.));
                                let dx = clamp(p.0 - start.0, crop.x - b.x, crop.right() - b.right());
                                let dy = clamp(p.1 - start.1, crop.y - b.y, crop.bottom() - b.bottom());
                                m.move_by((dx.round(), dy.round()));
                            }
                        }
                        if m.usable() {
                            self.sheet.marks[n] = m;
                        }
                    }
                }
                Drag::Draw(m) => {
                    if !m.tool.single() {
                        m.stretch(p, ui.i.shift);
                    }
                }
            }
            if ui.i.released {
                self.commit_drag(ui);
            } else if !ui.i.down {
                self.cancel_drag();
            }
        }

        ui.c.fill(r, 0., if ui.t.dark { hex(0x101113) } else { hex(0xe4e5e7) });
        ui.push_clip(r);
        let map = if fixed { View { at: (0., 0.), k: 1. / dpi } } else { self.view(r, dpi) };
        let image = map.rect(self.sheet.crop);
        let dragging = self.drag.is_some() || self.adjusting;
        if let Some((texture, stale)) = self.preview.sync(ui.c, &self.source, &self.sheet, self.waker, dragging) {
            let outer = map.rect(self.sheet.bounds());
            if !fixed {
                ui.c.shadow(outer, 1., 0.35);
            }
            ui.c.clip(outer);
            if self.sheet.transparent(self.has_alpha) && self.config.shots.format == ShotFormat::Png {
                crate::images::checker(ui.c, outer.common(r), 10.);
            } else {
                ui.c.fill(outer, 0., hex(0xffffff));
            }
            ui.c.placed(map.at.0, map.at.1, map.k, || {
                let drawing = if let Some(Drag::Draw(m)) = &self.drag { Some(m) } else { None };
                let stale = stale.or_else(|| drawing.filter(|m| m.tool.filter()).map(|_| &[][..]));
                self.sheet.composed(ui.c, texture, drawing, stale.map(|history| (history, (4. / (map.k * dpi)).max(1.))));
            });
            ui.c.unclip();
            ui.c.clip(image);
            let preview = match &self.drag {
                Some(Drag::Draw(m)) => Some(m),
                Some(Drag::Move { .. }) => self.selected.map(|n| &self.sheet.marks[n]),
                _ => None,
            };
            if let Some(m) = preview {
                let patch = map.rect(m.area());
                if m.tool == Tool::Stamp && m.sample.is_none() {
                    ui.c.stroke(patch, 0., 1., ui.t.accent);
                } else if m.tool == Tool::Crop {
                    let shade = hex(0).fade(0.52);
                    for bar in [
                        rect(image.x, image.y, image.w, patch.y - image.y),
                        rect(image.x, patch.bottom(), image.w, image.bottom() - patch.bottom()),
                        rect(image.x, patch.y, patch.x - image.x, patch.h),
                        rect(patch.right(), patch.y, image.right() - patch.right(), patch.h),
                    ] {
                        ui.c.fill(bar, 0., shade);
                    }
                    ui.c.stroke(patch, 0., 1.5, ui.t.accent);
                    if patch.w > 110. && patch.h > 36. {
                        let tag = rect(patch.x + 6., patch.y + 6., 102., 24.);
                        ui.c.fill(tag, 4., hex(0).fade(0.8));
                        ui.c.text(tag, &format!("{:.0} × {:.0}", m.area().w, m.area().h), Style::SmallStrong, hex(0xffffff), Align::Centre);
                    }
                } else if matches!(m.tool, Tool::Blur | Tool::Pixel) {
                    ui.c.fill(patch, 0., hex(0x101112).fade(0.9));
                    ui.c.stroke(patch, 0., 1., ui.t.accent);
                }
            }
            ui.c.unclip();
            if stale.is_some() && !dragging {
                let badge = rect(r.right() - 156., r.y + 12., 141., 28.);
                ui.c.fill(badge, 6., ui.t.panel);
                ui.c.text(badge, tr("Обработка…", "Processing…"), Style::SmallStrong, ui.t.muted, Align::Centre);
                ui.s.later = Some(120);
            }
            if let Some(n) = self.selected
                && self.drag.is_none()
            {
                let m = &self.sheet.marks[n];
                let b = map.rect(m.bounds(ui.c)).inset(-4.);
                ui.c.stroke(b, 2., 3., hex(0x000000).fade(0.52));
                ui.c.stroke(b, 2., 1.4, ui.t.accent);
                if m.tool.resize() {
                    for p in [map.project(m.a), map.project(m.b)] {
                        ui.c.disc(p, 5., ui.t.accent);
                        ui.c.ring(p, 5., 1.5, hex(0xffffff));
                    }
                }
            }
        } else {
            ui.c.text(r, tr("Не удалось показать снимок", "Unable to display image"), Style::Strong, ui.t.red, Align::Centre);
        }
        ui.pop_clip();
    }

    pub(super) fn cancel_drag(&mut self) {
        if let Some(Drag::Move { original, .. }) = self.drag.take()
            && let Some(n) = self.selected
        {
            self.sheet.marks[n] = original;
        }
    }
    fn commit_drag(&mut self, ui: &mut Ui) {
        match self.drag.take() {
            Some(Drag::Move { original, .. }) => {
                if let Some(n) = self.selected
                    && self.sheet.marks[n] != original
                {
                    let current = std::mem::replace(&mut self.sheet.marks[n], original);
                    self.remember();
                    self.sheet.marks[n] = current;
                }
            }
            Some(Drag::Draw(mut m)) if m.usable() => {
                if m.tool == Tool::Stamp {
                    let r = m.area();
                    m.sample = Some(r);
                    let offset = |pos: f32, end: f32, limit: f32| {
                        if end + 18. <= limit {
                            18.
                        } else if pos >= 18. {
                            -18.
                        } else {
                            0.
                        }
                    };
                    m.move_by((offset(r.x, r.right(), self.sheet.crop.right()), offset(r.y, r.bottom(), self.sheet.crop.bottom())));
                }
                if m.tool == Tool::Bubble && (m.b.0 - m.a.0).hypot(m.b.1 - m.a.1) < 12. {
                    m.b = (m.a.0 + 16., (m.a.1 + 65. * m.scale()).min(self.sheet.crop.bottom()));
                }
                self.remember();
                if m.tool == Tool::Crop {
                    self.sheet.crop = m.area().common(self.sheet.crop);
                    self.choose(Tool::Select);
                    self.reset_view();
                } else {
                    self.sheet.marks.push(m);
                    self.select(self.sheet.marks.len() - 1);
                    if self.tool.caption() {
                        ui.focus_text(id("caption", 0), &self.text);
                    }
                }
            }
            _ => {}
        }
        ui.s.again = true;
    }
}
