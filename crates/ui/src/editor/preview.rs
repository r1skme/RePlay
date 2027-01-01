use super::*;
use project::GraphicKind::*;
use replay_av::effects::{Layer, Stamp, Treatment};

pub(super) const COLOURS: [u32; 6] = [0x121419, 0xFFFFFF, 0xFFB538, 0x45CDA1, 0x5ABAFF, 0xF16465];

fn within(b: Rect, [x, y, w, h]: [f32; 4]) -> Rect {
    rect(b.x + x * b.w, b.y + y * b.h, w * b.w, h * b.h)
}

impl Graphic {
    pub(super) fn rgb(&self) -> u32 {
        self.custom.unwrap_or(COLOURS[self.colour.min(5) as usize])
    }
}

impl Editor {
    /// Render text once with DirectWrite. Both preview and export then
    /// sample the same premultiplied image, including fallback glyphs.
    fn graphic_image(&mut self, g: &Graphic) -> Option<Arc<Bitmap>> {
        if g.video.is_some() {
            return Some(Bitmap::solid([0; 4]));
        }
        if g.kind == Picture {
            return self.images.get(g.image.as_ref()?).cloned();
        }
        let key = (g.kind, g.rgb(), g.text.clone(), g.lettering);
        if let Some(bitmap) = self.assets.get(&key) {
            return Some(bitmap.clone());
        }
        let colour = hex(g.rgb());
        let bitmap = if matches!(g.kind, Mask | Mosaic | Focus) {
            Bitmap::solid([(colour.b * 255.) as u8, (colour.g * 255.) as u8, (colour.r * 255.) as u8, 255])
        } else {
            if self.letters.is_none() {
                self.letters = Canvas::new(None, (1344, 384), 2.).ok();
            }
            let c = self.letters.as_ref()?;
            c.begin(hex(0).fade(0.));
            let (w, h) = match g.kind {
                Title => {
                    let style = Style::Heading;
                    let mut rows = Vec::new();
                    let mut line = String::new();
                    for word in g.text.split_whitespace() {
                        let next = if line.is_empty() { word.to_owned() } else { format!("{line} {word}") };
                        if !line.is_empty() && c.measure(&next, style) > 632. {
                            rows.push(std::mem::take(&mut line));
                        }
                        if !line.is_empty() {
                            line.push(' ');
                        }
                        if c.measure(word, style) > 632. {
                            for ch in word.chars() {
                                if c.measure(&format!("{line}{ch}"), style) > 632. && !line.is_empty() {
                                    rows.push(std::mem::take(&mut line));
                                }
                                line.push(ch);
                            }
                        } else {
                            line.push_str(word);
                        }
                    }
                    rows.push(line);
                    let w = (rows.iter().map(|s| c.measure(s, style)).fold(0., f32::max).ceil() + 32.).clamp(40., 670.);
                    let h = 42. + (rows.len() - 1) as f32 * 28.;
                    if h > 192. {
                        let _ = c.end();
                        return None;
                    }
                    let contrast = if colour.r * 0.299 + colour.g * 0.587 + colour.b * 0.114 < 0.47 { hex(0xF3F3F1) } else { hex(0x101217) };
                    if g.lettering == Lettering::Card {
                        c.fill(rect(0., 0., w, h), 7., contrast.fade(0.92));
                    }
                    for (i, line) in rows.iter().enumerate() {
                        let r = rect(12., i as f32 * 28., w - 24., 42.);
                        if g.lettering == Lettering::Outline {
                            for n in 0..12 {
                                let a = n as f32 * std::f32::consts::TAU / 12.;
                                c.text(rect(r.x + a.cos() * 1.8, r.y + a.sin() * 1.8, r.w, r.h), line, style, contrast, Align::Centre);
                            }
                        }
                        c.text(r, line, style, colour, Align::Centre);
                    }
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
                Mask | Picture | Mosaic | Focus => unreachable!(),
            };
            c.end().ok()?;
            let (width, height) = ((w * 2.).round() as u32, (h * 2.).round() as u32);
            let source = c.read().ok()?;
            let mut pixels = Vec::with_capacity((width * height * 4) as usize);
            for row in source.chunks_exact(c.size.0 as usize * 4).take(height as usize) {
                pixels.extend_from_slice(&row[..width as usize * 4]);
            }
            Arc::new(Bitmap { width, height, pixels })
        };
        if self.assets.len() > self.graphics.len() + 8 {
            self.assets.retain(|(kind, colour, text, lettering), _| {
                self.graphics.iter().any(|g| g.kind == *kind && g.rgb() == *colour && g.text == *text && g.lettering == *lettering)
            });
        }
        self.assets.insert(key, bitmap.clone());
        Some(bitmap)
    }

    pub(super) fn rebuild_layers(&mut self) {
        let (size, _) = self.output();
        let ratio = size.1 as f32 / size.0.max(1) as f32;
        self.effects.layers.clear();
        self.effects.joins = replay_av::effects::Joins::between(&self.parts, self.transition);
        for g in self.graphics.clone() {
            let Some(bitmap) = self.graphic_image(&g) else {
                self.effects.layers.clear();
                return;
            };
            let project = |k: Keyframe| {
                let [mut w, mut h] = k.size;
                if matches!(g.kind, Title | Picture) {
                    if g.kind == Title {
                        h = (h * (bitmap.height as f32 / 84.)).min(0.88);
                    }
                    let raw = h * ratio * g.video.as_ref().map_or(bitmap.width as f32 / bitmap.height as f32, inset::Video::aspect);
                    w = raw.min(0.96);
                    if raw > 0.96 {
                        h *= w / raw;
                    }
                }
                let x = (k.centre[0] - w / 2.).clamp(0., 1. - w);
                let y = (k.centre[1] - h / 2.).clamp(0., 1. - h);
                Keyframe { at: k.at, centre: [x + w * 0.5, y + h * 0.5], size: [w, h] }
            };
            let key = project(g.pose(g.from));
            let [w, h] = key.size;
            let path = g.path.map(project);
            let mut stamp = Stamp::new(bitmap, [key.centre[0] - w * 0.5, key.centre[1] - h * 0.5, w, h]);
            if g.kind != Mask {
                stamp.opacity = g.opacity;
            }
            let animation = g.motion();
            let treatment = match g.kind {
                Mosaic => Treatment::Mosaic(g.block),
                Focus => Treatment::Focus,
                _ => Treatment::Artwork,
            };
            self.effects.layers.push(Layer {
                treatment,
                video: g.video.clone(),
                from: g.from,
                to: g.to,
                stamp,
                path,
                fade: if animation == Animation::Fade { 0.14 } else { 0.28 },
                animation,
            });
        }
    }

    pub(super) fn prepare_preview(&mut self, ui: &Ui, time: f64, picture: Option<(u32, u32, Vec<u8>)>) {
        let mut grade = self.effects.grade;
        grade.level *= self.effects.joins.level(time);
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
        let at = part.picture_time(at);
        let info = self.infos[&part.path].clone();
        let (output, _) = self.output();
        let preview = self.review.as_ref().map_or(&self.effects, review::Review::scene);
        let mut scene = preview.at(&part.path, (info.width, info.height), at, time, length(&self.parts), output, self.composition());
        let mut size = ((b.w * ui.c.scale) as u32, (b.h * ui.c.scale) as u32);
        if self.frame != Frame::Same || self.effects.guides.contains_key(&part.path) {
            size.0 = size.0.max(size.1 * 2);
            size.1 = size.1.max(size.0 / 2);
        }
        let inset_problem = self.movies.prepare(&mut scene, self.waker, playing, size).err();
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
            if !scene.mosaics.is_empty() || !self.tiles.is_empty() {
                draw_mosaics(ui, b, output, &scene, &self.frame_pixels, (i.width, i.height), &mut self.tiles);
            }
            for (index, stamp) in scene.stamps.iter().enumerate() {
                let Some(bounds) = stamp.bounds() else { continue };
                let pic = &stamp.bitmap;
                // Round shared edges to the very same physical pixel.
                // Antialiasing adjacent, translucent bitmaps creates seams.
                if pic.width == 1 && pic.height == 1 && pic.pixels[3] == 255 && !scene.inserts.iter().any(|r| r.stamp == index) {
                    let p = &pic.pixels;
                    let colour = hex(u32::from_le_bytes([p[0], p[1], p[2], 0])).fade(stamp.opacity);
                    let edge = |v: f32| (v * ui.c.scale).round() / ui.c.scale;
                    let [x, y, w, h] = bounds;
                    let [left, top, right, bottom] = [b.x + x * b.w, b.y + y * b.h, b.x + (x + w) * b.w, b.y + (y + h) * b.h].map(edge);
                    ui.c.fill(rect(left, top, right - left, bottom - top), 0., colour);
                    continue;
                }
                let image = if let Some(n) = scene.inserts.iter().position(|req| req.stamp == index) {
                    self.movies.texture(ui, n, pic)
                } else {
                    if self.textures.len() > 48 {
                        self.textures.clear();
                    }
                    if !self.textures.iter().any(|(q, _)| Arc::ptr_eq(q, pic))
                        && let Ok(i) = ui.c.load(pic.width, pic.height, &pic.pixels)
                    {
                        self.textures.push((pic.clone(), i));
                    }
                    self.textures.iter().find(|(q, _)| Arc::ptr_eq(q, pic)).map(|(_, img)| img)
                };
                if let Some(image) = image {
                    ui.c.clip(within(b, stamp.clip));
                    ui.c.image_part(image, rect(0., 0., pic.width as f32, pic.height as f32), within(b, stamp.rect), 0., stamp.opacity);
                    ui.c.unclip();
                }
            }
        }
        let problem = inset_problem.as_deref().unwrap_or(problem);
        if !problem.is_empty() {
            ui.c.text(b, problem, Style::Body, hex(0xFFFFFF), Align::Centre);
        }
        if self.panel == Panel::Layers && self.place_layer(ui, b, time) {
            return;
        }
        let hit = ui.touch(id("screen", 0), b);
        if hit.clicked {
            if self.panel == Panel::Zoom && !playing && part.hold.is_none() {
                let (mx, my) = ui.i.mouse;
                let inner = within(b, scene.area);
                if inner.has((mx, my)) {
                    let [x, y, w, h] = scene.crop;
                    let point = [x + w * (mx - inner.x) / inner.w, y + h * (my - inner.y) / inner.h];
                    self.remember();
                    let g = self.effects.guides.entry(part.path.clone()).or_insert_with(|| Guide { track: Default::default(), style: Default::default() });
                    if let Some(n) = g.style.selected(at) {
                        let z = &mut g.style.zooms[n];
                        z.follow = false;
                        z.clicks_only = false;
                        z.automatic = false;
                        z.disabled = false;
                        if ui.i.shift {
                            z.pan_to = Some(point);
                        } else {
                            z.focus = point;
                        }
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

/// Map the sampled output grid back through the same crop as the D2D
/// preview. Upload only one pixel per tile, reusing the small texture.
fn draw_mosaics(
    ui: &Ui,
    view: Rect,
    output: (u32, u32),
    scene: &replay_av::effects::Scene,
    source: &[u8],
    (width, height): (u32, u32),
    textures: &mut Vec<Option<Image>>,
) {
    textures.resize_with(scene.mosaics.len(), || None);
    if width == 0 || height == 0 || source.len() != width as usize * height as usize * 4 {
        return;
    }
    let [u, v, uw, vh] = scene.crop;
    let [dx, dy, dw, dh] = scene.area;
    let (ow, oh) = (output.0 as f32, output.1 as f32);
    for (&m, slot) in scene.mosaics.iter().zip(textures) {
        let (cols, rows) = m.grid();
        let samples = m.average(|x, y| {
            let fx = u + ((x as f32 + 0.5) / ow - dx) * uw / dw;
            let fy = v + ((y as f32 + 0.5) / oh - dy) * vh / dh;
            let i = ((fx * width as f32) as u32).min(width - 1);
            let j = ((fy * height as f32) as u32).min(height - 1);
            let n = (j as usize * width as usize + i as usize) * 4;
            [source[n], source[n + 1], source[n + 2]]
        });
        let mut pixels = Vec::with_capacity(cols as usize * rows as usize * 4);
        for [b, g, r] in samples {
            pixels.extend_from_slice(&[b, g, r, 255]);
        }
        if scene.grade != Grade::default() {
            pixels = adjust(&pixels, scene.grade);
        }
        if let Some(image) = slot
            && (image.width, image.height) == (cols, rows)
        {
            if ui.c.refill(image, &pixels).is_err() {
                *slot = None;
            }
        } else {
            *slot = ui.c.load(cols, rows, &pixels).ok();
        }
        if let Some(image) = slot {
            let [x, y, w, h] = m.rect().map(|n| n as f32);
            let step = m.step() as f32;
            let dest = within(view, [x / ow, y / oh, w / ow, h / oh]);
            ui.c.nearest(image, rect(0., 0., w / step, h / step), dest);
        }
    }
}
