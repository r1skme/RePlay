use super::*;
use Tool::*;

pub(super) fn palette() -> [(Tool, char, &'static str); 23] {
    [
        (Crop, 'C', tr("Обрезать", "Crop")),
        (Select, 'V', tr("Выбрать и переместить", "Select and move")),
        (Frame, 'R', tr("Прямоугольник", "Rectangle")),
        (Oval, 'O', tr("Овал", "Ellipse")),
        (Line, 'L', tr("Линия", "Line")),
        (Arrow, 'A', tr("Стрелка", "Arrow")),
        (Pen, 'D', tr("Карандаш", "Pencil")),
        (Text, 'T', tr("Подпись", "Text")),
        (Bubble, 'Y', tr("Выноска", "Speech bubble")),
        (Step, 'N', tr("Номер", "Step")),
        (Photo, 'P', tr("Вставить картинку", "Insert image")),
        (Stamp, 'K', tr("Клонировать фрагмент", "Clone region")),
        (Emoji, 'J', tr("Эмодзи", "Emoji")),
        (Cursor, 'W', tr("Указатель мыши", "Cursor")),
        (Highlight, 'H', tr("Маркер", "Highlighter")),
        (Erase, 'E', tr("Умный ластик", "Smart eraser")),
        (Blur, 'B', tr("Размыть", "Blur")),
        (Pixel, 'M', tr("Мозаика", "Pixelate")),
        (Lens, 'Z', tr("Лупа", "Magnify")),
        (Focus, 'F', tr("Фокус", "Spotlight")),
        (Cover, 'X', tr("Скрыть данные", "Redact")),
        (Measure, 'U', tr("Размер", "Measure")),
        (Dropper, 'I', tr("Пипетка", "Pick colour")),
    ]
}

pub(super) fn icon(c: &Canvas, tool: Tool, r: Rect, t: Colour) {
    let (x, y) = r.middle();
    let line = |a: f32, b: f32, u: f32, v: f32| c.line((x + a, y + b), (x + u, y + v), 1.65, t);
    let glyph = |g| c.icon(r, g, Style::Icon, t);
    match tool {
        Select => {
            c.shape(&[(x - 5., y - 8.), (x - 4., y + 6.), (x - 0.5, y + 2.), (x + 6., y + 1.)], t);
            line(-1., 0., 3., 7.);
        }
        Arrow => {
            line(-6., 6., 6., -6.);
            line(-2., -6., 6., -6.);
            line(6., -6., 6., 2.);
        }
        Frame => c.stroke(r.centred(16., 12.), 2., 1.5, t),
        Oval => c.oval(r.centred(16., 13.), 1.5, t),
        Line => line(-6., 6., 6., -6.),
        Bubble => {
            c.stroke(rect(x - 8.5, y - 7.5, 17., 12.), 3., 1.6, t);
            c.shape(&[(x - 5., y + 4.), (x - 5., y + 9.), (x + 1., y + 4.)], t);
        }
        Photo => glyph('\u{eb9f}'),
        Stamp => {
            c.stroke(rect(x - 3., y - 3., 11., 11.), 1.5, 1.6, t);
            line(-8., -8., -5., -8.);
            line(-2., -8., 2., -8.);
            line(-8., -8., -8., -5.);
            line(-8., -2., -8., 1.);
            line(-8., 3., -6., 3.);
            line(3., -8., 3., -6.);
        }
        Emoji => {
            c.ring((x, y), 8., 1.5, t);
            for dx in [-3., 3.] {
                c.disc((x + dx, y - 2.), 1., t);
            }
            line(-3.5, 1.5, -1.5, 3.5);
            line(-1.5, 3.5, 1.5, 3.5);
            line(1.5, 3.5, 3.5, 1.5);
        }
        Cursor => {
            c.stroke(rect(x - 8., y - 8., 15., 15.), 2., 1.4, t);
            c.shape(&[(x - 3., y - 4.), (x - 2., y + 6.), (x + 1., y + 2.), (x + 6., y + 2.)], t);
            line(0., 1., 5., 8.);
        }
        Erase => {
            line(-8., 2., 2., -8.);
            line(2., -8., 8., -2.);
            line(8., -2., 0., 6.);
            line(-8., 2., -4., 6.);
            line(-4., 6., 8., 6.);
            line(-4., -2., 2., 4.);
        }
        Pen => glyph('\u{e70f}'),
        Highlight => {
            line(-7., 7., 6., 7.);
            c.line((x - 3., y + 3.), (x + 5., y - 5.), 5., t);
        }
        Step => {
            c.ring((x, y), 8., 1.4, t);
            c.text(r, "1", Style::SmallStrong, t, Align::Centre);
        }
        Text => {
            line(-6., -6., 6., -6.);
            line(0., -6., 0., 6.);
            line(-3., 6., 3., 6.);
        }
        Cover => {
            c.fill(r.centred(17., 11.), 2., t);
            c.line((x - 4., y), (x + 4., y), 1.5, contrast(t));
        }
        Pixel => {
            for j in 0..3 {
                for i in 0..3 {
                    c.fill(rect(x - 7. + i as f32 * 5., y - 7. + j as f32 * 5., 4., 4.), 0.6, t.fade(if (i + j) % 2 == 0 { 1. } else { 0.48 }));
                }
            }
        }
        Blur => {
            for n in (1..=6).rev() {
                c.disc((x, y), 1.5 * n as f32, t.fade(0.26));
            }
        }
        Focus => {
            c.stroke(r.centred(17., 15.), 2., 3., t.fade(0.60));
            c.stroke(r.centred(12., 10.), 1., 1.25, t);
        }
        Measure => {
            line(-7., 5., 7., -5.);
            line(-9., 2., -5., 8.);
            line(5., -8., 9., -2.);
        }
        Lens => glyph('\u{e8a3}'),
        Crop => glyph('\u{e7a8}'),
        Dropper => glyph('\u{ef3c}'),
    }
}

impl Editor {
    pub(super) fn pick_tool(&mut self, tool: Tool) {
        if tool == Photo {
            self.pick_photo(None);
        } else {
            self.choose(tool);
        }
    }
    pub(super) fn keys(&mut self, ui: &mut Ui) {
        self.image_keys(ui, false);
    }
    pub(super) fn image_keys(&mut self, ui: &mut Ui, inline: bool) {
        let i = ui.i;
        if i.key(VK_ESCAPE) && self.drag.is_some() {
            self.cancel_drag();
            return;
        }
        if self.drag.is_some() {
            return;
        }
        if !inline && i.ctrl_key('S') {
            self.finish(if i.shift { Action::SaveAs } else { Action::Save });
            return;
        }
        if ui.is_editing() {
            return;
        }
        if !inline && i.ctrl_key('B') {
            self.decorate();
            ui.s.again = true;
        } else if !inline && i.key(VK_Q) && !i.ctrl {
            self.extract(extract::Mode::Text);
        } else if !inline && i.ctrl_key('C') {
            self.finish(Action::Copy);
        } else if !inline && i.ctrl_key('P') {
            self.finish(Action::Pin);
        } else if i.ctrl_key('Z') || i.ctrl_key('Y') {
            self.history(i.shift || i.ctrl_key('Y'));
        } else if i.ctrl_key('D') {
            self.duplicate();
        } else if !inline && i.key(VK_ESCAPE) {
            if self.selected.take().is_none() {
                self.waker.close();
            }
        } else if i.key(VK_DELETE) || i.key(VK_BACK) {
            self.remove();
        } else if i.key(VK_0) {
            self.reset_view();
        } else if !inline && i.key(VK_RETURN) && !ui.has_key_focus() {
            self.finish(Action::Save);
        } else if !i.ctrl
            && let Some((tool, _, _)) = palette().into_iter().find(|(_, key, _)| i.key(VIRTUAL_KEY(*key as u16)))
        {
            self.pick_tool(tool);
        } else if i.ctrl && (i.key(VK_PRIOR) || i.key(VK_NEXT)) {
            self.layer(i.key(VK_PRIOR), i.shift);
            ui.s.again = true;
        } else if i.key(VK_G) && !i.ctrl {
            self.toggle_fill();
        } else if let Some(n) = self.selected {
            let d = if i.shift { 10. } else { 1. };
            let dx = d * (i.key(VK_RIGHT) as i32 - i.key(VK_LEFT) as i32) as f32;
            let dy = d * (i.key(VK_DOWN) as i32 - i.key(VK_UP) as i32) as f32;
            if dx != 0. || dy != 0. {
                self.remember();
                let m = &mut self.sheet.marks[n];
                m.move_by((dx, dy));
            }
        }
    }
    pub(super) fn header(&mut self, ui: &mut Ui, r: Rect) {
        let line = rect(0., 0., r.w, 44.);
        ui.c.fill(line, 0., ui.t.panel);
        ui.c.logo((26., 22.), 11., ui.t.accent, ui.t.text);
        let label = tr("Разметка", "Annotate");
        ui.text(rect(48., 0., 106., 44.), label, Style::Heading, ui.t.text);
        let wide = r.w >= 838.;
        let width = if wide { 131. } else { 36. };
        let design = rect(r.w - 532. - width, 6., width, 32.);
        if design.x > 188. {
            ui.text(rect(162., 0., design.x - 172., 44.), &self.title, Style::Body, ui.t.muted);
        }
        ui.s.solid.push(design);
        let name = tr("Оформить", "Style");
        let open = if wide {
            ui.button(id("style", 0), design, name, Some('\u{e771}'), Kind::Plain)
        } else {
            ui.icon_button(id("style", 0), design, '\u{e771}', tr("Оформить · Ctrl+B", "Style · Ctrl+B"))
        };
        if open {
            self.decorate();
            ui.s.again = true;
        }
        let read = rect(r.w - 524., 6., 98., 32.);
        ui.s.solid.push(read);
        if ui.button(id("text and codes", 0), read, "OCR · QR", None, Kind::Plain) {
            self.extract(extract::Mode::Text);
        }
        let mut controls = rect(r.w - 414., 6., 256., 32.);
        ui.s.solid.push(controls);
        let undo = controls.take_left(34.);
        let redo = controls.take_left(34.);
        if ui.icon_button(id("image undo", 0), undo, '\u{e7a7}', tr("Отменить  Ctrl+Z", "Undo  Ctrl+Z")) {
            self.history(false);
        }
        if ui.icon_button(id("image redo", 0), redo, '\u{e7a6}', tr("Повторить  Ctrl+Y", "Redo  Ctrl+Y")) {
            self.history(true);
        }
        controls.take_left(10.);
        ui.c.hair(controls.x, 12., 0., 20., ui.t.line);
        controls.take_left(8.);
        if ui.icon_button(id("image pin", 0), controls.take_left(34.), '\u{e718}', tr("Поверх окон  Ctrl+P", "Pin on top  Ctrl+P")) {
            self.finish(Action::Pin);
        }
        if ui.icon_button(id("image copy", 0), controls.take_left(34.), '\u{e8c8}', tr("Скопировать снимок  Ctrl+C", "Copy image  Ctrl+C")) {
            self.finish(Action::Copy);
        }
        if ui.icon_button(id("image folder", 0), controls.take_left(34.), '\u{e838}', tr("Сохранить как…  Ctrl+Shift+S", "Save as…  Ctrl+Shift+S"))
        {
            self.finish(Action::SaveAs);
        }
        if ui.icon_button(id("image del", 0), controls.take_left(34.), '\u{e74d}', tr("Удалить объект  Del", "Delete object  Del")) {
            self.remove();
        }
        if ui.icon_button(id("image duplicate", 0), controls.take_left(34.), '\u{e8e6}', tr("Дублировать  Ctrl+D", "Duplicate  Ctrl+D")) {
            self.duplicate();
        }
    }
    fn toggle_fill(&mut self) {
        if !matches!(self.current(), Frame | Oval | Text) {
            return;
        }
        self.filled = !self.filled;
        if let Some(n) = self.selected {
            self.remember();
            self.sheet.marks[n].filled = self.filled;
        }
    }
    pub(super) fn layer(&mut self, front: bool, all: bool) {
        let Some(n) = self.selected else { return };
        if !self.sheet.marks[n].tool.movable_layer() {
            return;
        }
        let mut to = n;
        let step = if front { 1 } else { -1 };
        let mut k = n;
        while let Some(next) = k.checked_add_signed(step).filter(|v| *v < self.sheet.marks.len()) {
            k = next;
            if self.sheet.marks[k].tool.movable_layer() {
                to = k;
                if !all {
                    break;
                }
            }
        }
        if to != n {
            self.remember();
            let m = self.sheet.marks.remove(n);
            self.sheet.marks.insert(to, m);
            self.select(to);
        }
    }
    fn duplicate(&mut self) {
        if let Some(n) = self.selected {
            self.remember();
            let mut m = self.sheet.marks[n].clone();
            m.move_by((14., 14.));
            self.sheet.marks.push(m);
            self.select(self.sheet.marks.len() - 1);
        }
    }
    pub(super) fn toolbar(&mut self, ui: &mut Ui, r: Rect) {
        let row = rect(0., 44., r.w, 56.);
        ui.c.fill(row, 0., ui.t.panel);
        ui.c.hair(0., 44., r.w, 0., ui.t.line);
        ui.c.hair(0., 99., r.w, 0., ui.t.line);
        let mut tools = rect(15., 54., r.w - 30., 36.);
        let save = tools.take_right(165.);
        let label = if self.busy.is_none() { tr("Сохранить копию", "Save a copy") } else { tr("Обработка…", "Working…") };
        if ui.button_on(id("save image", 0), save, label, Some('\u{e74e}'), Kind::Primary, self.busy.is_none()) {
            self.finish(Action::Save);
        }
        tools.take_right(8.);
        let jpg = self.config.shots.format == ShotFormat::Jpg;
        if let Some(n) = ui.dropdown(id("save type", 0), tools.take_right(83.), &["PNG".into(), "JPG".into()], jpg as usize) {
            self.config.shots.format = if n == 0 { ShotFormat::Png } else { ShotFormat::Jpg };
        }
        tools.take_right(8.);
        let sizes = [100, 75, 50, 25];
        let strings = sizes.map(|p| format!("{p} %"));
        if let Some(n) = ui.dropdown(id("export scale", 0), tools.take_right(89.), &strings, sizes.iter().position(|p| *p == self.percent).unwrap_or(0)) {
            self.percent = sizes[n];
        }
        tools.take_right(18.);
        self.properties(ui, tools);
    }
    pub(super) fn properties(&mut self, ui: &mut Ui, mut tools: Rect) {
        let tool = self.current();
        if matches!(tool, Emoji | Cursor) {
            self.symbols(ui, &mut tools);
        }
        if tool.caption() {
            let field = tools.take_left((tools.w * 0.4).min(336.));
            if ui.field(id("caption", 0), field, &mut self.text, tr("Подпись", "Label")) {
                self.text = self.text.chars().take(256).collect();
                if let Some(n) = self.selected {
                    if !self.editing {
                        self.remember();
                    }
                    self.editing = true;
                    self.sheet.marks[n].label.clone_from(&self.text);
                }
            }
            if !ui.is_editing() {
                self.editing = false;
            }
            tools.take_left(8.);
        }
        if matches!(tool, Frame | Oval | Text) {
            let tip = if tool == Text { tr("Текст без фона · G", "Plain text · G") } else { tr("Заливка · G", "Fill · G") };
            if ui.icon_toggle(id("image fill", 0), tools.take_left(35.), if tool == Text { '\u{e8d2}' } else { '\u{e790}' }, tip, self.filled) {
                self.toggle_fill();
            }
            tools.take_left(4.);
        }
        if tool.tinted() {
            let swatches = [0xff5d50, 0xff9a1e, 0xffd038, 0x44d48a, 0x40c9ff, 0x4580ff, 0xab80ff, 0xffffff, 0x1a1b1d];
            let cell = if tools.w < 320. {
                20.
            } else if tools.w < 424. {
                25.
            } else {
                30.
            };
            let visible = (((tools.w - 132.) / cell).floor() as usize).clamp(2, swatches.len());
            for (n, colour) in swatches.iter().take(visible).enumerate() {
                let box_ = tools.take_left(cell);
                let t = ui.control(id("image colour", n), box_);
                let rad = if cell == 20. { 6. } else { 8.5 };
                ui.c.disc(box_.middle(), rad, hex(*colour));
                ui.c.ring(box_.middle(), rad, 1., ui.t.text.fade(0.16));
                if *colour == self.colour || t.hot || t.focused {
                    ui.c.ring(box_.middle(), rad + 2.7, 1.5, if t.hot { ui.t.muted } else { ui.t.text });
                }
                if t.clicked {
                    self.colour = *colour;
                    if let Some(k) = self.selected {
                        self.remember();
                        self.sheet.marks[k].colour = *colour;
                    }
                }
            }
            tools.take_left(6.);
            let custom = !swatches[..visible].contains(&self.colour);
            if let Some(colour) = ui.colour_button(id("markup custom", 0), tools.take_left(32.), self.colour, custom) {
                if let Some(k) = self.selected {
                    self.remember();
                    self.sheet.marks[k].colour = colour;
                }
                self.colour = colour;
            }
            tools.take_left(8.);
        }
        if matches!(tool, Select | Cover | Crop | Dropper | Photo | Stamp | Erase) {
            let hint = match tool {
                Photo => tr("Тяните за угол, чтобы изменить размер. Shift — свободно.", "Drag a corner to resize. Hold Shift to stretch."),
                Stamp => tr("Обведите фрагмент и перетащите его копию", "Draw a box, then drag its copy"),
                Erase => tr("Восстановить фон по краям. Для секретов используйте «Скрыть».", "Extend nearby colours. Use Redact for secrets."),
                Dropper => tr("Щёлкните по снимку, чтобы выбрать цвет", "Click the image to sample a colour"),
                Cover => tr("Закрашивает данные в готовой копии", "Permanently covers data in the saved copy"),
                Crop => tr("Выделите нужную часть. Ctrl+Z отменяет обрезку.", "Drag a box. Ctrl+Z undoes the crop."),
                _ => tr("Перетащите объект или выделите его для изменения", "Drag an object or select it to edit"),
            };
            ui.text(tools, hint, Style::Body, ui.t.muted);
        } else if tool == Focus {
            let mut shade = self.sheet.shade * 100.;
            let label = tr("Затемнение", "Dimming");
            ui.text(tools.take_left(ui.c.measure(label, Style::Body) + 16.), label, Style::Body, ui.t.text);
            let slider = tools.take_left((tools.w - 60.).clamp(72., 225.));
            if ui.slider(id("focus shade", 0), slider, &mut shade, 15., 90.) {
                if !self.adjusting {
                    self.remember()
                }
                self.adjusting = true;
                self.sheet.shade = shade.round() / 100.;
            }
            if !ui.i.down {
                self.adjusting = false
            }
            ui.c.text(tools.take_left(55.), &format!("{:.0}%", self.sheet.shade * 100.), Style::Strong, ui.t.text, Align::Centre);
        } else if tools.w > 84. && tool != Highlight && !(matches!(tool, Frame | Oval) && self.filled) {
            let mut weight = self.weight;
            let slider = tools.take_left((tools.w - 43.).min(152.));
            if ui.slider(id("image line", 0), slider, &mut weight, 1., 12.) {
                self.weight = weight.round();
                if let Some(n) = self.selected {
                    if !self.adjusting {
                        self.remember();
                    }
                    self.adjusting = true;
                    self.sheet.marks[n].weight = self.weight;
                }
            }
            if !ui.i.down {
                self.adjusting = false;
            }
            ui.c.text(tools.take_left(43.), &format!("{:.0} px", self.weight), Style::Small, ui.t.muted, Align::Centre);
        }
    }

    pub(super) fn footer(&mut self, ui: &mut Ui, r: Rect) {
        let mut row = rect(r.x, r.bottom(), r.w, 46.);
        ui.c.fill(row, 0., ui.t.panel);
        ui.c.hair(row.x, row.y, row.w, 0., ui.t.line);
        row = row.pad(14., 6.);
        let fit = row.take_right(89.);
        if ui.button(id("fit", 0), fit, tr("Вписать", "Fit"), None, Kind::Ghost) {
            self.reset_view();
            ui.s.again = true;
        }
        let plus = row.take_right(34.);
        let scale = row.take_right(62.);
        let minus = row.take_right(34.);
        let dpi = ui.c.scale;
        let shown = self.display_scale(r, dpi);
        if ui.icon_button(id("zoom more", 0), plus, '\u{e710}', tr("Увеличить", "Zoom in")) {
            self.magnify(r, dpi, r.middle(), 1.25);
            ui.s.again = true;
        }
        if ui.icon_button(id("zoom less", 0), minus, '\u{e738}', tr("Уменьшить", "Zoom out")) {
            self.magnify(r, dpi, r.middle(), 0.8);
            ui.s.again = true;
        }
        if ui.button(id("to actual", 0), scale, &format!("{:.0}%", shown * 100.), None, Kind::Ghost) {
            self.magnify(r, dpi, r.middle(), 1. / shown);
            ui.s.again = true;
        }
        let p = self.percent as f32 / 100.;
        let bounds = self.sheet.bounds();
        let (w, h) = ((bounds.w * p).round().max(1.), (bounds.h * p).round().max(1.));
        let dim = format!("{w:.0} × {h:.0}");
        ui.text(row.take_left(ui.c.measure(&dim, Style::Strong) + 18.), &dim, Style::Strong, ui.t.text);
        if self.selected.is_some() && self.current().movable_layer() && self.sheet.marks.iter().filter(|m| m.tool.movable_layer()).nth(1).is_some() {
            if ui.icon_button(id("image down", 0), row.take_right(34.), '\u{e74b}', tr("Ниже · Ctrl+PgDn", "Move down · Ctrl+PgDn")) {
                self.layer(false, ui.i.shift);
                ui.s.again = true;
            }
            if ui.icon_button(id("image up", 0), row.take_right(34.), '\u{e74a}', tr("Выше · Ctrl+PgUp", "Move up · Ctrl+PgUp")) {
                self.layer(true, ui.i.shift);
                ui.s.again = true;
            }
        }
        let hint = match self.current() {
            Focus => tr("Выделите одну или несколько областей", "Drag to spotlight one or more areas"),
            Measure => tr("Размер исходника · Shift — шаг 45°", "Source pixels · Shift snaps to 45°"),
            Pixel | Blur => tr("Для секретных данных используйте «Скрыть»", "Use Redact for private information"),
            Dropper => "",
            Select => tr("Колесо — масштаб  ·  Перетаскивание — сдвиг", "Wheel to zoom  ·  Drag to pan"),
            Step => tr("Щелчок добавит следующий номер", "Click to add the next number"),
            Bubble => tr("Протяните от подписи к объекту и введите текст", "Drag from the caption to its tip, then type"),
            Text => tr("Щёлкните по снимку и введите текст", "Click the image, then type"),
            _ => tr("Колесо — масштаб  ·  Ctrl и перетаскивание — сдвиг", "Scroll to zoom  ·  Ctrl + drag to pan"),
        };
        if let Some(path) = &self.last
            && let Some(folder) = path.parent()
        {
            if ui.link(id("see copy", 0), row.x, row.y + 7., tr("Открыть папку", "Show folder")) {
                crate::clips::launch(folder);
            }
        } else if self.current() == Dropper {
            ui.c.disc((row.x + 9., row.middle().1), 8., hex(self.colour));
            row.take_left(26.);
            ui.text(row, &format!("#{:06X}", self.colour), Style::Strong, ui.t.muted);
        } else {
            ui.text(row, hint, Style::Small, ui.t.muted);
        }
    }
    pub(super) fn confirm(&mut self, ui: &mut Ui, r: Rect) {
        ui.c.fill(r, 0., hex(0).fade(0.54));
        let b = r.centred(458., 164.);
        ui.c.shadow(b, 12., 0.4);
        ui.c.fill(b, 12., ui.t.panel);
        ui.c.stroke(b, 12., 1., ui.t.line);
        let mut inner = b.inset(22.);
        ui.text(inner.take_top(32.), tr("Сохранить изменения?", "Save changes?"), Style::Heading, ui.t.text);
        ui.text(inner.take_top(32.), tr("Исходный снимок останется прежним.", "The original image will stay untouched."), Style::Body, ui.t.muted);
        let mut row = inner.take_bottom(36.);
        if ui.button(id("confirm save", 0), row.take_right(124.), tr("Сохранить", "Save"), None, Kind::Primary) {
            self.ask_close = false;
            self.after_save = true;
            self.finish(Action::Save);
        }
        row.take_right(8.);
        if ui.button(id("confirm cancel", 0), row.take_right(106.), tr("Отмена", "Cancel"), None, Kind::Plain) || ui.i.key(VK_ESCAPE) {
            self.ask_close = false;
            ui.s.again = true;
        }
        if ui.button(id("confirm discard", 0), row.take_left(149.), tr("Не сохранять", "Discard"), None, Kind::Ghost) {
            self.discard = true;
            self.waker.close();
        }
    }
}
