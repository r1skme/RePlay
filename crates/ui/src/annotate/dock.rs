//! Shared bottom tool strip. The region window is an unscaled editing
//! surface, so document geometry stays in physical screenshot coordinates.
use super::*;
use replay_core::ipc::ShotMode;

#[derive(Default)]
pub(super) struct Dock {
    moved: Option<Point>,
    drag: Option<Point>,
    top: bool,
}
#[derive(Clone, Copy)]
struct Layout {
    body: Rect,
    options: Rect,
    grip: Rect,
    menu: Rect,
    step: f32,
    wrap: usize,
}

impl Layout {
    fn place(bounds: Rect, dock: &Dock, inline: bool, options: bool) -> Self {
        let margin = if inline { 12. } else { 5. };
        let n = tools::palette().len();
        let end = if inline { 63. } else { 12. };
        let available = (bounds.w - end - 2. * margin - 24.).max(1.);
        let wrap = if available / n as f32 >= 26. { n } else { n.div_ceil(2) };
        let step = (available / wrap as f32).floor().clamp(18., if inline { 48. } else { 46. });
        let rows = n.div_ceil(wrap);
        let h = step * rows as f32 + 12.;
        let w = wrap as f32 * step + end + 24.;
        let (x, y) = dock.moved.unwrap_or(((bounds.middle().0 - w / 2.).round(), if dock.top { bounds.y + margin } else { bounds.bottom() - h - margin }));
        let x = x.clamp(bounds.x, (bounds.right() - w).max(bounds.x));
        let y = y.clamp(bounds.y, (bounds.bottom() - h).max(bounds.y));
        let body = rect(x, y, w, h);
        let grip = if inline { rect(x + 3., y + 4., 17., h - 8.) } else { Rect::default() };
        let menu = if inline { rect(body.right() - 42., y + 4., 38., h - 8.) } else { Rect::default() };
        let options = if options {
            let ow = (w - 16.).clamp(330., 540.);
            rect((x + (w - ow) / 2.).round(), if y - bounds.y >= 62. { y - 56. } else { y + h + 8. }, ow, 48.)
        } else {
            Rect::default()
        };
        Self { body, options, menu, grip, step, wrap }
    }
    fn cell(&self, n: usize) -> Rect {
        let col = n % self.wrap;
        let start = n - col;
        let gap = [1, 10, 14, 20].iter().filter(|&&i| i > start && i <= n).count() as f32 * 6.;
        let x = self.body.x + if self.grip.w > 0. { 20. } else { 6. };
        rect(x + self.step * col as f32 + gap, self.body.y + 6. + self.step * (n / self.wrap) as f32, self.step, self.step).inset(1.5)
    }
    fn hit(self, point: Point) -> bool {
        self.body.has(point) || self.options.has(point)
    }
}

impl Editor {
    pub(super) fn docked_tools(&mut self, ui: &mut Ui, r: Rect) {
        let l = Layout::place(r, &self.dock, false, false);
        self.strip(ui, l, false);
    }
    fn strip(&mut self, ui: &mut Ui, l: Layout, inline: bool) {
        use Tool::*;
        ui.c.shadow(l.body, 10., 0.42);
        ui.c.fill(l.body, 10., ui.t.panel);
        ui.c.stroke(l.body, 10., 1., ui.t.text.fade(0.1));
        for (n, (tool, key, name)) in tools::palette().into_iter().enumerate() {
            let b = l.cell(n);
            let k = id("image tool", n);
            let t = if inline { ui.touch(k, b) } else { ui.control(k, b) };
            if t.hot {
                ui.s.pointer = Pointer::Hand;
            }
            if matches!(n, 1 | 10 | 14 | 20) && n % l.wrap != 0 {
                ui.c.hair(b.x - 5., b.y + 3., 0., b.h - 6., ui.t.line);
            }
            let on = tool == self.tool;
            let hot = t.hot || t.focused;
            let bg = if on {
                ui.t.accent
            } else if hot {
                ui.t.text.fade(0.16)
            } else {
                ui.t.text.fade(if ui.t.dark { 0.055 } else { 0.043 })
            };
            ui.c.fill(b, 5., bg);
            let ink = if on { ui.t.on_accent } else { ui.t.text };
            if inline && tool == Crop {
                let (x, y) = b.middle();
                for dx in [-1., 1.] {
                    for dy in [-1., 1.] {
                        let p = (x + 8. * dx, y + 8. * dy);
                        ui.c.line(p, (x + 3. * dx, p.1), 2., ink);
                        ui.c.line(p, (p.0, y + 3. * dy), 2., ink);
                    }
                }
            } else {
                tools::icon(ui.c, tool, b, ink);
            }
            if tool == Highlight && !on {
                ui.c.fill(rect(b.middle().0 - 8., b.middle().1 + 6., 13., 3.), 1., hex(0xffd038));
            }
            let tip = if inline && tool == Crop {
                tr("Выделить область · Tab", "Select a region · Tab").to_string()
            } else if inline && self.tool == Crop && "TEWP".contains(key) {
                name.to_string()
            } else {
                format!("{name}  ·  {key}")
            };
            ui.tip(k, t, b, &tip);
            if t.clicked {
                ui.leave_text(id("caption", 0));
                self.pick_tool(tool);
                ui.s.again = true;
            }
        }
    }
}

pub(crate) struct Inline {
    editor: Editor,
    // Fixed until WM_DISPLAYCHANGE dismisses the frozen copy.
    screens: Vec<Rect>,
    monitor: Option<Rect>,
    layout: Option<Layout>,
}
pub(crate) fn actions() -> [(ShotMode, VIRTUAL_KEY, &'static str); 6] {
    [
        (ShotMode::Area, VK_S, tr("Снимок   S", "Capture   S")),
        (ShotMode::Markup, VK_E, tr("Редактор   E", "Edit   E")),
        (ShotMode::Pin, VK_P, tr("Закрепить   P", "Pin   P")),
        (ShotMode::Text, VK_T, tr("Распознать текст   T", "Extract text   T")),
        (ShotMode::Gif, VK_G, "GIF   G"),
        (ShotMode::Scroll, VK_W, tr("Прокрутка   W", "Scroll   W")),
    ]
}
impl Inline {
    pub fn new(source: Arc<Shot>, config: Config, waker: Waker) -> Self {
        let mut editor = Editor::shared(source, String::new(), config, waker, false);
        editor.tool = Tool::Crop;
        Self { editor, screens: Vec::new(), monitor: None, layout: None }
    }
    pub fn under(&self, at: Point) -> Option<Rect> {
        self.screens.iter().find(|s| s.has(at)).copied().or(self.monitor)
    }
    fn monitor(&mut self, ui: &Ui, origin: (i32, i32)) -> Rect {
        let all = ui.c.area();
        let k = ui.c.scale;
        let mut at = ui.i.mouse;
        if self.screens.is_empty() {
            if !self.editor.waker.handle().is_invalid() {
                use replay_engine::gpu;
                use windows::Win32::{Foundation::POINT, UI::WindowsAndMessaging::GetCursorPos};
                let _pixels = gpu::physical_pixels();
                for h in gpu::monitors() {
                    if let Some((r, _, _)) = gpu::info(h) {
                        let m =
                            rect((r.left - origin.0) as f32 / k, (r.top - origin.1) as f32 / k, (r.right - r.left) as f32 / k, (r.bottom - r.top) as f32 / k)
                                .common(all);
                        if m.w >= 445. && m.h >= 185. {
                            self.screens.push(m);
                        }
                    }
                }
                if !ui.i.inside {
                    let mut p = POINT::default();
                    if unsafe { GetCursorPos(&mut p) }.is_ok() {
                        at = ((p.x - origin.0) as f32 / k, (p.y - origin.1) as f32 / k);
                    }
                }
            }
            if self.screens.is_empty() {
                self.screens.push(all);
            }
        }
        // Follow the pointer by default. A manual drag anchors the strip
        // until Shift+Tab. Never move a menu or text field under a click.
        let dock = &self.editor.dock;
        let follows = (dock.moved.is_none() || dock.drag.is_some())
            && !ui.s.has_popup()
            && !ui.is_editing()
            && self.editor.drag.is_none()
            && (ui.i.inside || self.monitor.is_none());
        if follows || self.monitor.is_none() {
            self.monitor = self.under(at).or_else(|| self.screens.first().copied());
        }
        self.monitor.unwrap_or(all)
    }
    pub fn unmarked(&self) -> bool {
        self.editor.sheet.marks.is_empty()
    }
    pub fn output(&self, (x, y, w, h): (u32, u32, u32, u32)) -> Result<Shot, String> {
        let e = &self.editor;
        if e.sheet.marks.iter().any(|m| m.tool.caption() && m.label.trim().is_empty()) {
            return Err(tr("Введите подпись или удалите пустой объект", "Type a caption or remove the empty object").into());
        }
        let mut sheet = e.sheet.clone();
        sheet.crop = rect(x as f32, y as f32, w as f32, h as f32);
        let filtered = e.preview.cached(&sheet);
        sheet.render_image(&e.source, 100, false, filtered.as_deref().map(Vec::as_slice)).map_err(|e| e.message())
    }
    pub fn fail(&mut self, message: String) {
        self.editor.choose(Tool::Select);
        if let Some(n) = self.editor.sheet.marks.iter().position(|m| m.tool.caption() && m.label.trim().is_empty()) {
            self.editor.select(n);
        }
        self.editor.say(message, true);
    }
    pub fn pixel(&self, offset: usize) -> [u8; 4] {
        let e = &self.editor;
        e.preview.sample(&e.sheet, &e.source).and_then(|p| p.get(offset..offset + 4)).map_or([24, 24, 24, 255], |p| p.try_into().unwrap())
    }
    pub fn texture(&self) -> Option<&Image> {
        self.editor.preview.texture(&self.editor.sheet)
    }
    pub fn video(&mut self, ui: &mut Ui, all: Rect) {
        let e = &mut self.editor;
        if let Some((image, _)) = e.preview.sync(ui.c, &e.source, &e.sheet, e.waker, false) {
            ui.c.image(image, all, 0., 1.);
        }
    }
    /// Draw first, then the caller handles the selection if we return false.
    pub fn paint(&mut self, ui: &mut Ui, origin: (i32, i32), selecting: bool, mode: &mut ShotMode) -> bool {
        let screen = self.monitor(ui, origin);
        ui.floating = screen;
        let e = &mut self.editor;
        let k = ui.c.scale;
        e.extra.target = Some(rect(screen.x * k, screen.y * k, screen.w * k, screen.h * k));
        e.poll_photo();
        let was_editing = ui.is_editing();
        let editing = e.tool != Tool::Crop;
        let key = ui.enabled && !selecting && !was_editing;
        let mut keep = false;
        if key {
            if ui.i.key(VK_ESCAPE) && !editing {
                // Esc also works while the pointer is over the strip.
                return false;
            } else if ui.i.key(VK_TAB) && ui.i.shift {
                e.dock.top = !e.dock.top;
                e.dock.moved = None;
                ui.s.again = true;
            } else if ui.i.key(VK_TAB) || editing && (ui.i.key(VK_ESCAPE) || ui.i.right || ui.i.key(VK_RETURN)) {
                if e.drag.is_some() {
                    e.cancel_drag();
                } else {
                    e.choose(Tool::Crop);
                }
                keep = true;
                ui.s.again = true;
            } else if editing {
                e.image_keys(ui, true);
            } else if ui.i.ctrl_key('Z') || ui.i.ctrl_key('Y') {
                e.history(ui.i.shift || ui.i.ctrl_key('Y'));
                ui.s.again = true;
            } else if !ui.i.ctrl
                && let Some((tool, _, _)) = tools::palette().into_iter().find(|(_, k, _)| !"TEWP".contains(*k) && ui.i.key(VIRTUAL_KEY(*k as u16)))
            {
                e.pick_tool(tool);
                ui.s.again = true;
            }
        }
        let drawing = e.tool != Tool::Crop;
        let show = !selecting && e.drag.is_none() && screen.h >= 185. && screen.w >= 445.;
        let options = drawing && (e.current() != Tool::Select || e.selected.is_some());
        let l = Layout::place(screen, &e.dock, true, options);
        self.layout = show.then_some(l);
        let over = show && l.hit(ui.i.mouse);
        let before = ui.enabled;
        ui.enabled &= drawing && !over && !keep && e.dock.drag.is_none();
        let had = e.drag.is_some();
        if !drawing && e.sheet.marks.is_empty() {
            if let Some((texture, _)) = e.preview.sync(ui.c, &e.source, &e.sheet, e.waker, false) {
                ui.c.image(texture, ui.c.area(), 0., 1.);
            }
        } else {
            e.fixed_workspace(ui, ui.c.area());
        }
        ui.enabled = before;
        if !drawing && before && !was_editing && !ui.i.ctrl {
            for (action, button, _) in actions() {
                if ui.i.key(button) {
                    *mode = action;
                }
            }
        }
        if let Some(n) = ui.chosen(id("region finish", 0))
            && let Some((act, _, _)) = actions().get(n)
        {
            *mode = *act;
            e.choose(Tool::Crop);
            keep = true;
        }
        if e.drag.is_some() {
            self.layout = None;
        }
        if drawing && matches!(mode, ShotMode::Gif | ShotMode::Scroll) {
            *mode = ShotMode::Area;
        }
        let handled = keep || !before || editing || drawing || had || was_editing || (over && !ui.i.key(VK_RETURN)) || e.dock.drag.is_some();
        if handled {
            self.strip(ui, *mode);
        }
        handled
    }
    pub fn strip(&mut self, ui: &mut Ui, mode: ShotMode) {
        let Some(l) = self.layout else { return };
        let e = &mut self.editor;
        let drag = ui.touch(id("drag tools", 0), l.grip);
        if drag.pressed {
            e.dock.drag = Some((l.body.x, l.body.y));
        }
        if let Some((x, y)) = e.dock.drag {
            let (u, v) = ui.dragged();
            e.dock.moved = Some((x + u, y + v));
            if !ui.i.down {
                e.dock.drag = None;
            }
            ui.s.again = true;
        }
        if drag.hot || drag.held {
            ui.s.pointer = Pointer::Hand;
        }
        e.strip(ui, l, true);
        let (x, y) = l.grip.middle();
        for dx in [-2., 2.] {
            for dy in [-6., -2., 2., 6.] {
                ui.c.disc((x + dx, y + dy), 1.15, ui.t.muted);
            }
        }
        ui.tip(id("drag tools", 0), drag, l.grip, tr("Переместить панель · Shift+Tab", "Move toolbar · Shift+Tab"));
        let items = actions();
        let n = items.iter().position(|(a, _, _)| *a == mode).unwrap_or(0);
        let more = ui.touch(id("capture menu", 0), l.menu);
        if more.hot {
            ui.c.fill(l.menu.inset(2.), 5., ui.t.raised);
            ui.s.pointer = Pointer::Hand;
        }
        ui.c.icon(l.menu, '\u{e712}', Style::Icon, if n == 0 { ui.t.text } else { ui.t.accent });
        ui.tip(id("capture menu", 0), more, l.menu, tr("Действие после выделения", "After selection"));
        if more.clicked {
            ui.open_menu(id("region finish", 0), l.menu, items.iter().map(|(_, _, s)| s.to_string()).collect(), n);
        }
        if l.options.w > 0. {
            ui.c.shadow(l.options, 9., 0.35);
            ui.c.fill(l.options, 9., ui.t.panel);
            ui.c.stroke(l.options, 9., 1., ui.t.line);
            e.properties(ui, l.options.pad(12., 6.));
        }
        let msg = if let Some((text, _, when)) = &e.alert
            && when.elapsed().as_secs_f32() < 3.5
        {
            ui.s.later = Some(150);
            Some(text.to_owned())
        } else if n != 0 && e.tool == Tool::Crop {
            Some(items[n].2.to_string())
        } else if e.tool != Tool::Crop && l.options.w == 0. {
            Some(tr("Tab · Выделить область", "Tab · Select region").to_owned())
        } else {
            None
        };
        if let Some(msg) = msg {
            let w = (ui.c.measure(&msg, Style::SmallStrong) + 22.).min(l.body.w);
            let anchor = if l.options.w > 0. { l.options } else { l.body };
            let y = if anchor.y > ui.floating.y + 90. { anchor.y - 36. } else { anchor.bottom() + 6. };
            let button = rect(anchor.middle().0 - w / 2., y, w, 30.);
            ui.c.fill(button, 7., ui.t.panel);
            ui.c.text(button, &msg, Style::SmallStrong, ui.t.text, Align::Centre);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{region::Region, window::Stage};
    #[test]
    fn toolbar_never_loses_a_tool_on_a_narrow_or_portrait_display() {
        for width in [448., 552., 620., 708., 740., 760., 880., 960., 1250., 3440.] {
            for inline in [false, true] {
                let r = rect(2048., 120., width, 890.);
                let l = Layout::place(r, &Dock::default(), inline, true);
                assert!(l.body.x >= r.x && l.body.right() <= r.right());
                for i in 0..tools::palette().len() {
                    let cell = l.cell(i);
                    assert_eq!(cell.common(l.body), cell);
                    assert!(cell.w >= 22.);
                    assert!(l.menu.w == 0. || cell.right() <= l.menu.x);
                    for j in 0..i {
                        assert_eq!(cell.common(l.cell(j)).w * cell.common(l.cell(j)).h, 0.);
                    }
                }
            }
        }
    }

    #[test]
    fn toolbar_and_actions_stay_on_the_shorter_monitor_above_the_desktop_gap() {
        struct Workspace(Inline, ShotMode);
        impl crate::window::App for Workspace {
            fn theme(&self) -> Theme {
                DARK
            }
            fn frame(&mut self, ui: &mut Ui) {
                if !self.0.paint(ui, (-600, -100), false, &mut self.1) {
                    self.0.strip(ui, self.1);
                }
            }
        }
        let left = rect(0., 0., 600., 1024.);
        let right = rect(600., 100., 1040., 610.);
        let snap = Shot { width: 1640, height: 1024, pixels: vec![50u8; 1640 * 1024 * 4] };
        let mut panel = Inline::new(Arc::new(snap), Config::default(), Waker::NONE);
        panel.screens = vec![left, right];
        let mut app = Workspace(panel, ShotMode::Area);
        let mut stage = Stage::new((1640., 1024.), 1.).unwrap();
        stage.bare = true;
        stage.point(&mut app, 130., 750.);
        let b = app.0.layout.unwrap().body;
        assert_eq!(b.common(left), b);
        stage.point(&mut app, 1200., 230.);
        let l = app.0.layout.unwrap();
        assert_eq!(l.body.common(right), l.body);
        let (x, y) = l.menu.middle();
        stage.click(&mut app, x, y);
        assert!(stage.state.has_popup());
        // Crossing the monitor boundary while a menu is up cannot move it.
        stage.point(&mut app, 300., 330.);
        assert_eq!(app.0.monitor, Some(right));
        // The last item opens scrolling. It must be above the strip on
        // the landscape monitor, not below it in the virtual gap.
        stage.click(&mut app, x - 35., l.menu.y - 24.);
        stage.frame(&mut app);
        assert_eq!(app.1, ShotMode::Scroll);
        stage.point(&mut app, 300., 330.);
        assert_eq!(app.0.monitor, Some(left));
        let (x, y) = app.0.layout.unwrap().grip.middle();
        stage.press(&mut app, x, y);
        stage.point(&mut app, 900., 410.);
        stage.release(&mut app);
        stage.point(&mut app, 100., 330.);
        assert_eq!(app.0.monitor, Some(right), "manual placement is an anchor");
        stage.input.shift = true;
        stage.key(&mut app, VK_TAB, false);
        stage.frame(&mut app);
        assert_eq!(app.0.monitor, Some(left));
        assert!(app.0.layout.unwrap().body.y < 80.);
    }

    #[test]
    fn frozen_region_can_be_annotated_before_crop_in_physical_pixels() {
        if std::env::var_os("REPLAY_RENDER_RU").is_some() {
            i18n::set(config::Lang::Ru);
        }
        let home = std::env::temp_dir().join(format!("replay-dock-{}", std::process::id()));
        let mut c = Config::default();
        c.output.folder = home.clone();
        c.shots.clipboard = false;
        c.shots.annotate = false;
        let data = super::super::tests::fixture();
        for dpi in [1., 1.5] {
            let (width, height) = ((1280. * dpi) as u32, (800. * dpi) as u32);
            let source = Canvas::new(None, (width, height), 1.).unwrap();
            source.begin(hex(0x1d2636));
            let image = source.load(data.width, data.height, &data.pixels).unwrap();
            source.image(&image, rect(216. * dpi, 80. * dpi, 848. * dpi, 512. * dpi), 10., 1.);
            source.end().unwrap();
            let mut app = Region::new(Shot { width, height, pixels: source.read().unwrap() }, vec![], c.clone(), "Guide".into(), Waker::NONE);
            let mut stage = Stage::new((1280., 800.), dpi).unwrap();
            stage.bare = true;
            stage.frame(&mut app);
            let layout = Layout::place(stage.canvas.area(), &Dock::default(), true, false);
            let button = |stage: &mut Stage, app: &mut Region, k| {
                let (x, y) = layout.cell(k).middle();
                stage.click(app, x, y);
                assert!(app.result.is_none(), "clicked tool {k}");
            };
            let line = |stage: &mut Stage, app: &mut Region, a: Point, b: Point| {
                stage.press(app, a.0, a.1);
                stage.point(app, b.0, b.1);
                stage.release(app);
            };
            button(&mut stage, &mut app, 5);
            line(&mut stage, &mut app, (725., 248.), (876., 140.));
            button(&mut stage, &mut app, 8);
            line(&mut stage, &mut app, (575., 188.), (698., 252.));
            stage.input.text = "Сначала нажмите сюда".into();
            stage.frame(&mut app);
            stage.key(&mut app, VK_RETURN, false);
            button(&mut stage, &mut app, 20);
            line(&mut stage, &mut app, (878., 180.), (1026., 208.));
            button(&mut stage, &mut app, 13);
            stage.click(&mut app, 1002., 125.);
            button(&mut stage, &mut app, 12);
            stage.click(&mut app, 550., 316.);
            stage.key(&mut app, VK_Z, true);
            stage.key(&mut app, VK_Y, true);
            button(&mut stage, &mut app, 0);
            stage.point(&mut app, 19., 21.);
            if dpi == 1. {
                super::super::tests::snap(&stage, "region-dock");
            }
            let (x, y) = layout.grip.middle();
            line(&mut stage, &mut app, (x, y), (x + 20., 80.));
            assert!(app.result.is_none());
            line(&mut stage, &mut app, (216., 140.), (1064., 592.));
            let out = app.result.take().unwrap().unwrap().unwrap();
            let (w, h, pixels) = picture::load(&out).unwrap();
            assert_eq!((w, h), ((848. * dpi) as u32, (452. * dpi) as u32));
            let p = 4 * ((54. * dpi) as usize * w as usize + (718. * dpi) as usize);
            assert_eq!(&pixels[p..p + 4], &[14, 14, 14, 255]);
            let red = pixels.chunks_exact(4).filter(|p| p[2] > 230 && p[0] < 110 && p[1] < 120).count();
            assert!(red > 1200, "bubble and arrow missing ({red})");
        }
        std::fs::remove_dir_all(home).unwrap();
    }
}
