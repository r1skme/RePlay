use super::*;
use project::GraphicKind::*;
use replay_av::effects::{Layer, Stamp};

pub(super) const COLOURS: [u32; 6] = [0x121419, 0xFFFFFF, 0xFFB538, 0x45CDA1, 0x5ABAFF, 0xF16465];

fn within(b: Rect, [x, y, w, h]: [f32; 4]) -> Rect {
    rect(b.x + x * b.w, b.y + y * b.h, w * b.w, h * b.h)
}

fn colour_of(n: u8) -> Colour {
    hex(COLOURS[n.min(5) as usize])
}

impl Editor {
    /// Render text once with DirectWrite. Both preview and export then
    /// sample the same premultiplied image, including fallback glyphs.
    fn graphic_image(&mut self, g: &Graphic) -> Option<Arc<Bitmap>> {
        let key = (g.kind, g.colour, g.text.clone());
        if let Some(bitmap) = self.assets.get(&key) {
            return Some(bitmap.clone());
        }
        let colour = colour_of(g.colour);
        let bitmap = if g.kind == Mask {
            Bitmap::solid([(colour.b * 255.) as u8, (colour.g * 255.) as u8, (colour.r * 255.) as u8, 255])
        } else {
            if self.letters.is_none() {
                self.letters = Canvas::new(None, (1920, 256), 3.).ok();
            }
            let c = self.letters.as_ref()?;
            c.begin(hex(0).fade(0.));
            let (w, h) = match g.kind {
                Title => {
                    let style = Style::Heading;
                    let w = (c.measure(&g.text, style).ceil() + 32.).clamp(40., 638.);
                    let h = 42.;
                    let bg = if g.colour == 0 { hex(0xF3F3F1) } else { hex(0x101217) };
                    c.fill(rect(0., 0., w, h), 7., bg.fade(0.92));
                    c.text(rect(12., 0., w - 24., h), &g.text, style, colour, Align::Centre);
                    (w, h)
                }
                Box => {
                    c.stroke(rect(3., 3., 148., 72.), 6., 4., colour);
                    (154., 78.)
                }
                Arrow => {
                    c.shape(&[(1., 69.), (118., 16.), (94., 8.), (158., 1.), (123., 48.), (124., 29.), (5., 78.)], colour);
                    (160., 80.)
                }
                Mask => unreachable!(),
            };
            c.end().ok()?;
            let (width, height) = ((w * 3.).round() as u32, (h * 3.).round() as u32);
            let source = c.read().ok()?;
            let mut pixels = Vec::with_capacity((width * height * 4) as usize);
            for row in source.chunks_exact(c.size.0 as usize * 4).take(height as usize) {
                pixels.extend_from_slice(&row[..width as usize * 4]);
            }
            Arc::new(Bitmap { width, height, pixels })
        };
        if self.assets.len() > 32 {
            self.assets.clear();
        }
        self.assets.insert(key, bitmap.clone());
        Some(bitmap)
    }

    pub(super) fn rebuild_layers(&mut self) {
        let (size, _) = self.output();
        let ratio = size.1 as f32 / size.0.max(1) as f32;
        self.effects.layers.clear();
        for g in self.graphics.clone() {
            let Some(bitmap) = self.graphic_image(&g) else { continue };
            let [mut w, mut h] = g.size;
            if g.kind == Title {
                let raw = h * ratio * bitmap.width as f32 / bitmap.height as f32;
                w = raw.min(0.96);
                if raw > 0.96 {
                    h *= w / raw;
                }
            }
            let x = (g.centre[0] - w / 2.).clamp(0., 1. - w);
            let y = (g.centre[1] - h / 2.).clamp(0., 1. - h);
            let stamp = Stamp::new(bitmap, [x, y, w, h]);
            self.effects.layers.push(Layer { from: g.from, to: g.to, stamp, fade: if g.kind == Title { 0.14 } else { 0. } });
        }
    }

    pub(super) fn prepare_preview(&mut self, ui: &Ui, time: f64, picture: Option<(u32, u32, Vec<u8>)>) {
        let mut grade = self.effects.grade;
        if self.effects.fade > 0. {
            grade.level *= ((length(&self.parts) - time).min(time) / self.effects.fade).clamp(0., 1.) as f32;
        }
        let (w, h) = if let Some((w, h, data)) = picture {
            self.frame_pixels = data;
            (w, h)
        } else if self.displayed != grade
            && let Some((i, _)) = &self.picture
        {
            (i.width, i.height)
        } else {
            return;
        };
        if self.frame_pixels.len() != w as usize * h as usize * 4 {
            return;
        }
        let adjusted;
        let pixels = if grade == Grade::default() {
            &self.frame_pixels
        } else {
            adjusted = adjust(&self.frame_pixels, grade);
            &adjusted
        };
        self.displayed = grade;
        let small = tiny(w, h, pixels);
        match &self.picture {
            Some((i, b)) if (i.width, i.height) == (w, h) => {
                let _ = ui.c.refill(i, pixels);
                let _ = ui.c.refill(b, &small);
            }
            _ => self.picture = ui.c.load(w, h, pixels).and_then(|i| Ok((i, ui.c.load(16, 9, &small)?))).ok(),
        }
    }

    pub(super) fn composition(&self) -> Shape {
        match (self.frame, self.blur) {
            (Frame::Same, _) => Shape::Bars,
            (_, true) => Shape::Blur,
            _ => Shape::Fill(self.place as f64),
        }
    }

    pub(super) fn screen(&mut self, ui: &mut Ui, r: Rect, time: f64, problem: &str, playing: bool) {
        let t = ui.t;
        ui.c.fill(r, 0., if t.dark { hex(0x090A0C) } else { hex(0xE6E6E8) });
        let room = r.inset(12.);
        let shape = self.shape(&self.first());
        let w = room.w.min(room.h * shape);
        let b = room.centred(w, w / shape);
        let Some((n, at)) = locate(&self.parts, time) else { return };
        let part = self.parts[n].clone();
        let info = self.infos[&part.path].clone();
        let (output, _) = self.output();
        let scene = self.effects.at(&part.path, (info.width, info.height), at, time, length(&self.parts), output, self.composition());
        let mut size = ((b.w * ui.c.scale) as u32, (b.h * ui.c.scale) as u32);
        if self.frame != Frame::Same || self.effects.guides.contains_key(&part.path) {
            size.0 = size.0.max(size.1 * 2);
            size.1 = size.1.max(size.0 / 2);
        }
        if size != self.size {
            self.size = size;
            self.player.tell(Cmd::Size(size.0.min(1920), size.1.min(1080)));
        }
        ui.c.fill(b, 3., hex(0));
        if let Some((i, small)) = &self.picture {
            if self.blur && self.frame != Frame::Same {
                ui.c.image(small, b, 3., 0.55);
            }
            let src = within(rect(0., 0., i.width as f32, i.height as f32), scene.crop);
            let dst = within(b, scene.area);
            ui.c.image_part(i, src, dst, if scene.area == guide::WHOLE { 3. } else { 0. }, 1.);
            for stamp in &scene.stamps {
                if stamp.bounds().is_none() {
                    continue;
                }
                let pic = &stamp.bitmap;
                if self.textures.len() > 48 {
                    self.textures.clear();
                }
                if !self.textures.iter().any(|(q, _)| Arc::ptr_eq(q, pic))
                    && let Ok(i) = ui.c.load(pic.width, pic.height, &pic.pixels)
                {
                    self.textures.push((pic.clone(), i));
                }
                if let Some((_, image)) = self.textures.iter().find(|(q, _)| Arc::ptr_eq(q, pic)) {
                    ui.c.clip(within(b, stamp.clip));
                    ui.c.image_part(image, rect(0., 0., pic.width as f32, pic.height as f32), within(b, stamp.rect), 0., stamp.opacity);
                    ui.c.unclip();
                }
            }
        }
        if !problem.is_empty() {
            ui.c.text(b, problem, Style::Body, hex(0xFFFFFF), Align::Centre);
        }
        if self.panel == Panel::Layers {
            for (n, l) in self.effects.layers.iter().enumerate().rev() {
                if time < l.from || time >= l.to {
                    continue;
                }
                let r = within(b, l.stamp.rect);
                let hit = ui.touch(id("edit layer", n), r);
                if n == self.selected_layer || hit.hot {
                    ui.c.stroke(r.inset(-2.), 3., 1.5, t.accent);
                }
                if hit.pressed
                    && let Some(g) = self.graphics.get(n)
                {
                    self.pause();
                    self.moving_layer = Some((n, g.centre));
                    self.selected_layer = n;
                    break;
                }
            }
            if let Some((n, centre)) = self.moving_layer {
                if let Some(g) = self.graphics.get_mut(n)
                    && ui.i.down
                {
                    let (dx, dy) = ui.dragged();
                    g.centre = [(centre[0] + dx / b.w.max(1.)).clamp(0., 1.), (centre[1] + dy / b.h.max(1.)).clamp(0., 1.)];
                    self.rebuild_layers();
                    ui.s.again = true;
                } else {
                    self.moving_layer = None;
                }
                return;
            }
        }
        let hit = ui.touch(id("screen", 0), b);
        if hit.clicked {
            if self.panel == Panel::Zoom && !playing {
                let (mx, my) = ui.i.mouse;
                let inner = within(b, scene.area);
                if inner.has((mx, my)) {
                    let [x, y, w, h] = scene.crop;
                    let point = [x + w * (mx - inner.x) / inner.w, y + h * (my - inner.y) / inner.h];
                    self.remember();
                    let g = self.effects.guides.entry(part.path.clone()).or_insert_with(|| Guide { track: Default::default(), style: Default::default() });
                    if let Some(n) = g.style.selected(at) {
                        g.style.zooms[n].focus = point;
                        g.style.zooms[n].follow = false;
                    } else {
                        g.style.insert(Zoom::new(at, point, info.seconds, g.style.power));
                    }
                    ui.s.again = true;
                }
            } else {
                self.player.tell(Cmd::Play(!playing));
            }
        }
    }
}

/// Match YUV brightness / contrast / saturation in the preview's RGB buffer.
/// Only used when the picture has a colour change.
fn adjust(pixels: &[u8], g: Grade) -> Vec<u8> {
    let mut out = pixels.to_vec();
    let contrast = (g.contrast * g.level * 256.) as i32;
    let sat = (g.saturation * g.level * 256.) as i32;
    let offset = ((0.5 + g.brightness - 0.5 * g.contrast) * g.level * 255. * 256.) as i32;
    for p in out.chunks_exact_mut(4) {
        let y = (19 * p[0] as i32 + 183 * p[1] as i32 + 54 * p[2] as i32 + 128) >> 8;
        let grey = contrast * y + offset + 128;
        for c in &mut p[..3] {
            *c = ((grey + sat * (*c as i32 - y)) >> 8).clamp(0, 255) as u8;
        }
    }
    out
}
