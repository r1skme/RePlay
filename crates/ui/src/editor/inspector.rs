//! Keep the four editing tools visible. Export chooses stream copy, an
//! audio remix or rendering by itself. File constraints live one click away.
use super::*;
mod sound;
mod video;

struct Column {
    x: f32,
    y: f32,
    width: f32,
}

impl Column {
    fn row(&mut self, h: f32) -> Rect {
        let r = rect(self.x, self.y, self.width, h);
        self.y += h;
        r
    }

    fn label(&mut self, ui: &Ui, name: &str) {
        ui.text(self.row(27.), name, Style::Strong, ui.t.text);
    }

    fn note(&mut self, ui: &Ui, text: &str) {
        self.y += ui.c.paragraph(self.x, self.y + 3., self.width, text, Style::Small, ui.t.muted) + 8.;
    }

    fn gap(&mut self, ui: &Ui) {
        self.y += 14.;
        ui.c.hair(self.x, self.y, self.width, 0., ui.t.line);
        self.y += 12.;
    }

    fn toggle(&mut self, ui: &mut Ui, name: &str, label: &str, value: &mut bool) -> bool {
        let r = self.row(36.);
        ui.text(rect(r.x, r.y, r.w - 48., r.h), label, Style::Body, ui.t.text);
        ui.toggle(id(name, 0), r, value)
    }

    fn slide(&mut self, ui: &mut Ui, key: Id, label: &str, text: &str, value: &mut f32, lo: f32, hi: f32) -> bool {
        let r = self.row(23.);
        ui.text(rect(r.x, r.y, r.w - 62., r.h), label, Style::Body, ui.t.text);
        ui.c.text(r, text, Style::SmallStrong, ui.t.muted, Align::Right);
        let slider = self.row(26.).pad(-6., 0.);
        let changed = ui.slider(key, slider, value, lo, hi);
        self.y += 4.;
        changed
    }

    fn percent(&mut self, ui: &mut Ui, name: &str, label: &str, value: &mut f32, lo: f32, hi: f32) -> bool {
        let text = format!("{:.0} %", *value * 100.);
        let changed = self.slide(ui, id(name, 0), label, &text, value, lo, hi);
        if changed {
            *value = ((*value * 100.).round() / 100.).clamp(lo, hi);
        }
        changed
    }

    fn seconds(&mut self, ui: &mut Ui, key: Id, label: &str, value: &mut f64, max: f64) {
        let mut f = *value as f32;
        let text = format!("{} {}", decimal(f), tr("с", "s"));
        if self.slide(ui, key, label, &text, &mut f, 0., max.max(0.01) as f32) {
            *value = ((f * 10.).round() as f64 / 10.).clamp(0., max);
        }
    }

    fn pick<T: Copy + PartialEq>(&mut self, ui: &mut Ui, name: &str, label: &str, options: &[(T, &str)], value: &mut T) {
        self.label(ui, label);
        let names: Vec<_> = options.iter().map(|(_, label)| label.to_string()).collect();
        let current = options.iter().position(|(v, _)| v == value).unwrap_or(0);
        if let Some(n) = ui.dropdown(id(name, 0), self.row(34.), &names, current) {
            *value = options[n].0;
        }
        self.y += 8.;
    }
}

fn decimal(x: f32) -> String {
    let text = format!("{x:.1}");
    if i18n::is_russian() { text.replace('.', ",") } else { text }
}

impl Editor {
    pub(super) fn output(&self) -> ((u32, u32), f64) {
        let i = self.first();
        let fps = self.parts.iter().filter_map(|p| self.infos.get(&p.path)).map(|i| i.rate()).fold(1.0, f64::max);
        let fps = if self.fps == 0 { fps.clamp(1., 500.) } else { self.fps as f64 };
        let shape = self.shape(&i).max(0.01) as f64;
        let short = i.width.min(i.height).max(2);
        let short = if self.height == 0 { short } else { self.height.min(short) };
        let even = |v: f64| ((v / 2.).round() as u32).clamp(1, 8192) * 2;
        let mut size = if shape >= 1. { (even(short as f64 * shape), even(short as f64)) } else { (even(short as f64), even(short as f64 / shape)) };
        if self.frame == Frame::Same && self.height == 0 {
            size = (even(i.width as f64), even(i.height as f64));
        }
        if self.product == Product::Gif {
            let width = self.gif_width.min(size.0) & !1;
            return ((width, even(width as f64 / shape)), self.gif_fps as f64);
        }
        if self.bounded {
            let seconds = length(&self.parts).max(0.01);
            let bits = self.limit as f64 * 7_700_000. / seconds - if seconds > 180. { 64_000. } else { 96_000. };
            return replay_av::size_for_bits(size, fps, bits.max(1.));
        }
        (size, fps)
    }

    pub(super) fn side(&mut self, ui: &mut Ui, s: &mut Shared, mut r: Rect, time: f64) {
        let theme = ui.t;
        ui.c.fill(r, 0., theme.panel);
        ui.c.hair(r.x, r.y, 0., r.h, theme.line);
        let mut top = r.take_top(52.).pad(14., 9.);
        let first = self.first();
        if ui.icon_button(id("save project", 0), top.take_right(32.), '\u{E74E}', tr("Сохранить проект · Ctrl+S", "Save project · Ctrl+S")) {
            self.save_project(s);
        }
        if ui.icon_button(id("open project", 0), top.take_right(32.), '\u{E8DA}', tr("Открыть видео или проект · Ctrl+O", "Open video or project · Ctrl+O"))
        {
            self.pick_project(s);
        }
        self.drafts_menu(ui, s, top.take_right(32.), true);
        if ui.icon_button(id("frame png", 0), top.take_right(32.), '\u{E722}', tr("Сохранить кадр в PNG · Ctrl+P", "Save frame as PNG · Ctrl+P"))
        {
            self.snapshot_frame(s, time);
        }
        let name = self.project.as_ref().unwrap_or(&first.path).file_stem().unwrap_or_default().to_string_lossy();
        ui.text(top.pad(4., 0.), crate::library::without_date(name.trim_end_matches(".replay")), Style::Strong, theme.text);
        let tabs = r.take_top(38.);
        let panels = [
            (Panel::Clip, tr("Клип", "Clip")),
            (Panel::Audio, tr("Звук", "Audio")),
            (Panel::Zoom, tr("Камера", "Camera")),
            (Panel::Layers, tr("Слои", "Layers")),
        ];
        ui.c.hair(tabs.x, tabs.bottom() - 1., tabs.w, 0., theme.line);
        for (n, (panel, label)) in panels.iter().enumerate() {
            let w = (tabs.w - 20.) / 4.;
            let cell = rect(tabs.x + 10. + w * n as f32, tabs.y, w, tabs.h);
            let selected = self.panel == *panel;
            if ui.button_on(id("inspector", n), cell.pad(1., 2.), label, None, Kind::Ghost, true) {
                if *panel == Panel::Audio {
                    self.selected_cue = None;
                }
                self.panel = *panel;
                ui.s.again = true;
            }
            if selected {
                ui.c.fill(rect(cell.x + 10., cell.bottom() - 2., w - 20., 2.), 1., theme.accent);
            }
        }

        let mut bottom = r.take_bottom(104.).pad(16., 10.);
        ui.c.hair(r.x, r.bottom(), r.w, 0., theme.line);
        let settings = bottom.take_top(34.);
        bottom.take_top(8.);
        let more = bottom.take_right(38.);
        bottom.take_right(6.);
        let save = bottom;
        let active = self.panel as usize;
        let scroll_id = if self.cue_index().is_some() { id("audio clip scroll", 0) } else { id("inspector scroll", active) };
        let scroll = ui.begin_scroll(scroll_id, r, self.heights[active]);
        let mut col = Column { x: r.x + 18., y: r.y + 13. - scroll, width: r.w - 36. };
        if ui.i.pressed && r.has(ui.i.mouse) {
            self.gesture = Some(self.snapshot());
        }
        let keyboard = (ui.is_editing() || ui.has_key_focus()) && (!ui.i.text.is_empty() || !ui.i.keys.is_empty());
        let before = (keyboard || ui.i.released || ui.i.pressed || ui.i.down || ui.s.has_popup() || ui.s.has_choice()).then(|| self.snapshot());
        match self.panel {
            Panel::Clip => self.clip_panel(ui, &mut col, time),
            Panel::Audio => self.audio_panel(ui, s, &mut col, time),
            Panel::Zoom => self.zoom_panel(ui, &mut col, time),
            Panel::Layers => self.layer_panel(ui, s, &mut col, time),
            Panel::Output => self.output_panel(ui, &mut col),
        }
        self.heights[active] = col.y + 12. + scroll - r.y;
        ui.end_scroll();
        if let Some(old) = before
            && old != self.snapshot()
        {
            if self.gesture.is_none() {
                self.record_change(old);
            }
            self.rebuild_layers();
            self.player.tell(Cmd::Gains(self.mix()));
            ui.s.again = true;
        }
        if !ui.i.down
            && let Some(before) = self.gesture.take()
            && before != self.snapshot()
        {
            self.record_change(before);
        }

        let ((w, h), fps) = self.output();
        let ext = if self.product == Product::Gif { "GIF".into() } else { replay_av::extension(self.container).to_uppercase() };
        let info = if self.bounded && self.product == Product::Movie {
            format!("{} {} {}", tr("до", "up to"), self.limit, tr("МБ", "MB"))
        } else {
            format!("{fps:.0} FPS")
        };
        let text = format!("{ext}  ·  {w}×{h}  ·  {info}");
        let t = ui.touch(id("export settings", 0), settings);
        let ink = if self.panel == Panel::Output || t.hot { theme.accent_text } else { theme.muted };
        ui.c.icon(rect(settings.x, settings.y, 24., settings.h), '\u{E9E9}', Style::IconSmall, ink);
        ui.text(rect(settings.x + 31., settings.y, settings.w - 54., settings.h), &text, Style::SmallStrong, ink);
        ui.c.icon(
            rect(settings.right() - 20., settings.y, 20., settings.h),
            if self.panel == Panel::Output { '\u{E70D}' } else { '\u{E70E}' },
            Style::IconSmall,
            ink,
        );
        ui.tip(id("export settings", 0), t, settings, tr("Настроить экспорт", "Export settings"));
        if t.clicked {
            self.panel = if self.panel == Panel::Output { Panel::Clip } else { Panel::Output };
            ui.s.again = true;
        }
        let name = if self.product == Product::Gif {
            tr("Экспортировать GIF", "Export GIF")
        } else {
            tr("Экспортировать", "Export video")
        };
        if ui.button(id("export", 0), save, name, Some('\u{E74E}'), Kind::Primary) {
            self.export(s);
        }
        let menu = id("export menu", 0);
        if ui.button(id("more exports", 0), more, "", Some('\u{e70d}'), Kind::Plain) {
            ui.open_menu(
                menu,
                more,
                vec![
                    tr("Экспортировать как…   Ctrl+Shift+E", "Export as…   Ctrl+Shift+E").into(),
                    tr("Сохранить проект как…   Ctrl+Shift+S", "Save project as…   Ctrl+Shift+S").into(),
                ],
                usize::MAX,
            );
        }
        if let Some(n) = ui.chosen(menu) {
            self.choose_destination(s, n == 1);
        }
    }

    fn clip_panel(&mut self, ui: &mut Ui, c: &mut Column, time: f64) {
        let current = locate(&self.parts, time).map(|(n, _)| n);
        if let Some(i) = current
            && let Some(at) = self.parts[i].hold
        {
            let mut row = c.row(34.);
            let area = row.take_right(100.);
            ui.text(row, tr("Стоп-кадр", "Freeze frame"), Style::Strong, ui.t.text);
            self.hold_menu_with_id(ui, area, i, id("hold settings", i));
            c.note(
                ui,
                &format!(
                    "{} {}. {}",
                    tr("Кадр из видео", "Video frame at"),
                    precise(at),
                    tr(
                        "Потяните за край на шкале, чтобы задать длительность. Озвучка продолжится.",
                        "Drag either edge to adjust duration. Voiceover keeps playing."
                    )
                ),
            );
            c.gap(ui);
        }
        c.label(ui, tr("Формат кадра", "Aspect ratio"));
        let frames = [Frame::Same, Frame::Wide, Frame::Tall, Frame::Square, Frame::Portrait];
        if let Some(n) = ui.segments(
            id("shape", 0),
            c.row(35.),
            &[tr("Исх.", "Auto"), "16:9", "9:16", "1:1", "4:5"],
            frames.iter().position(|f| *f == self.frame).unwrap_or(0),
        ) {
            self.frame = frames[n];
        }
        if self.frame != Frame::Same {
            c.y += 7.;
            if let Some(n) = ui.segments(id("fill", 0), c.row(34.), &[tr("Обрезать", "Crop"), tr("Размыть фон", "Blur background")], self.blur as usize)
            {
                self.blur = n == 1;
            }
            if !self.blur {
                c.y += 6.;
                let mut automatic = false;
                if let Some(p) = self.parts.get(self.chosen)
                    && let Some(g) = self.effects.guides.get_mut(&p.path)
                    && !g.track.is_empty()
                {
                    c.toggle(ui, "pointer framing", tr("Держать курсор в кадре", "Keep pointer in frame"), &mut g.style.auto_frame);
                    automatic = g.style.auto_frame;
                }
                if !automatic {
                    let vertical = self.shape(&self.first()) > self.first().width as f32 / self.first().height.max(1) as f32;
                    c.percent(
                        ui,
                        "place",
                        if vertical {
                            tr("Сдвиг по вертикали", "Vertical position")
                        } else {
                            tr("Сдвиг по горизонтали", "Horizontal position")
                        },
                        &mut self.place,
                        0.,
                        1.,
                    );
                }
            }
        }
        c.gap(ui);
        let mut row = c.row(30.);
        if ui.icon_button(id("reset grade", 0), row.take_right(30.), '\u{E72C}', tr("Сбросить цвет", "Reset colour")) {
            self.effects.grade = Grade::default();
        }
        ui.text(row, tr("Цвет", "Colour"), Style::Strong, ui.t.text);
        let g = &mut self.effects.grade;
        if c.percent(ui, "brightness", tr("Яркость", "Brightness"), &mut g.brightness, -0.5, 0.5) && g.brightness.abs() < 0.03 {
            g.brightness = 0.;
        }
        if c.percent(ui, "contrast", tr("Контраст", "Contrast"), &mut g.contrast, 0., 2.) && (g.contrast - 1.).abs() < 0.05 {
            g.contrast = 1.;
        }
        if c.percent(ui, "saturation", tr("Насыщенность", "Saturation"), &mut g.saturation, 0., 2.) && (g.saturation - 1.).abs() < 0.05 {
            g.saturation = 1.;
        }
        c.gap(ui);
        c.seconds(ui, id("video fade", 0), tr("Появление и затухание", "Fade in and out"), &mut self.effects.fade, 3.);
        if self.parts.len() > 1 {
            c.seconds(ui, id("transition", 0), tr("Затемнение на стыках", "Fade through black"), &mut self.transition, 2.);
            if self.transition > 0. {
                c.note(
                    ui,
                    tr(
                        "Картинка и звук затихают к каждому разрезу. Длина ролика остаётся прежней.",
                        "Picture and sound fade at each cut. The duration stays the same.",
                    ),
                );
            }
        }
        if current.is_some_and(|i| self.parts[i].hold.is_none()) {
            if ui.button(id("freeze", 0), c.row(34.), tr("Вставить стоп-кадр · F", "Insert freeze frame · F"), Some('\u{E722}'), Kind::Plain)
            {
                self.freeze(time);
            }
            c.y += 7.;
        }
        if ui.button(id("duplicate", 0), c.row(34.), tr("Дублировать фрагмент", "Duplicate segment"), Some('\u{E8C8}'), Kind::Plain) {
            self.duplicate();
        }
        c.y += 7.;
        c.note(
            ui,
            tr(
                "Перетащите края фрагмента для обрезки. Клавиша S разрезает в позиции указателя.",
                "Drag a clip edge to trim. Press S to split at the playhead.",
            ),
        );
    }

    fn audio_panel(&mut self, ui: &mut Ui, s: &Shared, c: &mut Column, time: f64) {
        if let Some(i) = self.cue_index() {
            self.cue_panel(ui, s, c, time, i);
            return;
        }
        let Some((n, _)) = locate(&self.parts, time) else { return };
        let part = &self.parts[n];
        let info = self.infos[&part.path].clone();
        if self.product == Product::Gif {
            c.note(ui, tr("У GIF нет звука. Для звуковых дорожек выберите видео.", "GIF has no audio. Choose video to include sound."));
        }
        c.pick(
            ui,
            "sound export",
            tr("Звук при экспорте", "Export audio"),
            &[
                (AudioMode::Mix, tr("Общий звук", "Stereo mix")),
                (AudioMode::Separate, tr("Общий и отдельные дорожки", "Mix and separate tracks")),
                (AudioMode::Silent, tr("Без звука", "No audio")),
            ],
            &mut self.effects.audio,
        );
        if self.effects.audio == AudioMode::Silent {
            c.note(
                ui,
                tr(
                    "Файл сохранится без звуковых дорожек. Настройки громкости останутся в проекте.",
                    "The video will have no audio streams. The project keeps your volume settings.",
                ),
            );
            return;
        }
        let mut row = c.row(32.);
        let add = row.take_right(32.);
        self.add_sound_menu(ui, s, add, time);
        let levels = self.volumes.entry(part.path.clone()).or_insert_with(|| default_mixer(&info).0);
        let routes = self.included.entry(part.path.clone()).or_insert_with(|| default_mixer(&info).1);
        if ui.icon_button(id("reset audio", 0), row.take_right(32.), '\u{E72C}', tr("Вернуть исходный звук", "Restore original sound")) {
            (*levels, *routes) = default_mixer(&info);
        }
        ui.text(row, tr("Дорожки источника", "Source tracks"), Style::Strong, ui.t.text);
        if levels.is_empty() {
            c.note(ui, tr("В этом видео нет звука.", "This video is silent."));
        }
        if self.infos.len() > 1 {
            c.note(ui, &part.path.file_name().unwrap_or_default().to_string_lossy());
        }
        let offset = usize::from(mixed(&info));
        for (n, v) in levels.iter_mut().enumerate() {
            c.y += 8.;
            let name = info
                .sound
                .get(n + offset)
                .map(|a| match a.title.as_str() {
                    "Microphone" | "Микрофон" => tr("Микрофон", "Microphone").to_owned(),
                    "System" | "Система" => tr("Система", "System").to_owned(),
                    "Game" | "Игра" => tr("Игра", "Game").to_owned(),
                    "Chat" | "Чат" | "Voice chat" | "Голосовой чат" => tr("Чат", "Chat").to_owned(),
                    "Window app" | "Приложение окна" => tr("Приложение", "Window app").to_owned(),
                    _ => a.title.clone(),
                })
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| format!("{} {}", tr("Дорожка", "Track"), n + 1));
            let mut head = c.row(28.);
            ui.c.text(head.take_right(48.), &format!("{:.0} %", *v * 100.), Style::SmallStrong, ui.t.muted, Align::Right);
            if let Some(route) = routes.get_mut(n) {
                let label = if *route {
                    tr("В миксе", "In mix")
                } else if self.effects.audio == AudioMode::Separate {
                    tr("Отдельно", "Separate")
                } else {
                    tr("Вне микса", "Excluded")
                };
                if ui.button(id("in mix", n), head.take_right(94.), label, None, if *route { Kind::Plain } else { Kind::Ghost }) {
                    *route = !*route;
                }
            }
            if ui.icon_button(
                id("mute track", n),
                head.take_left(28.),
                if *v == 0. { '\u{E74F}' } else { '\u{E767}' },
                tr("Вкл. / выкл. звук", "Mute or unmute"),
            ) {
                *v = if *v == 0. { 1. } else { 0. };
            }
            ui.text(head.pad(5., 0.), &name, Style::Body, if *v > 0. { ui.t.text } else { ui.t.muted });
            if ui.slider(id("gain", n), c.row(24.).pad(-6., 0.), v, 0., 2.) {
                *v = if (*v - 1.).abs() < 0.05 { 1. } else { (*v * 20.).round() / 20. };
            }
        }
        if info.sound.iter().skip(offset).any(|s| matches!(s.title.as_str(), "System" | "Система"))
            && info.sound.iter().skip(offset).any(|s| !matches!(s.title.as_str(), "System" | "Система" | "Микрофон" | "Microphone"))
        {
            c.note(
                ui,
                tr(
                    "Система уже содержит звуки приложений. Чтобы оставить только игру, исключите систему из микса и включите игру.",
                    "System audio includes the apps. Exclude System from the mix and include Game to hear the game alone.",
                ),
            );
        }
        self.added_sounds(ui, s, c, time);
        c.gap(ui);
        c.seconds(ui, id("sound fade", 0), tr("Плавный вход и выход", "Audio fade in and out"), &mut self.fade, 3.);
        c.note(
            ui,
            match self.effects.audio {
                AudioMode::Separate => tr(
                    "«Отдельно» сохраняет дорожку вне общего микса. Нулевая громкость убирает саму дорожку из файла.",
                    "Separate keeps the track outside the mix. Set volume to zero to remove the track from the file.",
                ),
                _ => tr("В файле останется только то, что слышно при просмотре.", "Only the sound you hear in the preview goes into the file."),
            },
        );
    }

    fn zoom_panel(&mut self, ui: &mut Ui, c: &mut Column, time: f64) {
        let Some((n, at)) = locate(&self.parts, time) else { return };
        let part = &self.parts[n];
        if let Some(at) = part.hold {
            c.label(ui, tr("Стоп-кадр", "Freeze frame"));
            c.note(
                ui,
                &format!(
                    "{} {}. {}",
                    tr("Исходный кадр", "Source frame"),
                    precise(at),
                    tr(
                        "Камера и курсор остановлены. Чтобы изменить приближение, выберите соседний фрагмент.",
                        "The camera and pointer are paused. Select an adjacent clip to adjust its zoom."
                    )
                ),
            );
            return;
        }
        let seconds = self.infos[&part.path].seconds;
        let start = length(&self.parts[..n]);
        let global = |t: f64| start + ((t - part.from) / part.speed).clamp(0., part.seconds());
        let g = self.effects.guides.entry(part.path.clone()).or_insert_with(|| Guide { track: Default::default(), style: Default::default() });
        let style = &mut g.style;
        let clicks = g.track.clicks();
        let hits = clicks.partition_point(|c| c.time < part.to) - clicks.partition_point(|c| c.time < part.from);
        if !g.track.is_empty() {
            c.label(ui, tr("Курсор в видео", "Recorded pointer"));
            c.toggle(ui, "use pointer", tr("Показать курсор", "Show pointer"), &mut style.show);
            c.toggle(ui, "use rings", tr("Подсвечивать клики", "Highlight clicks"), &mut style.rings);
            if style.show {
                c.percent(ui, "smoothing", tr("Сглаживание движения", "Smooth movement"), &mut style.smooth, 0., 1.);
                c.percent(ui, "pointer size", tr("Размер курсора", "Pointer size"), &mut style.scale, 0.5, 3.);
            }
            c.gap(ui);
        }
        if hits > 0 {
            let mut heading = c.row(24.);
            let name = format!("{} · {hits}", tr("Кликов", "Clicks"));
            ui.c.text(heading.take_right(96.), &name, Style::Small, ui.t.muted, Align::Right);
            ui.text(heading, tr("Приближения", "Zooms"), Style::Strong, ui.t.text);
            let mut choices = c.row(36.);
            let view = choices.take_right((choices.w * 0.43).min(123.));
            choices.take_right(6.);
            let new = style.zooms.iter().all(|z| z.from >= part.to || z.to <= part.from);
            let text = if new { tr("Добавить все", "Add all") } else { tr("Пересобрать", "Regenerate") };
            let add = ui.button(id("suggest zooms", 0), choices, text, Some('\u{E945}'), Kind::Plain);
            let preview = ui.button(id("review zooms", 0), view, tr("Просмотр", "Preview"), Some('\u{e890}'), Kind::Plain);
            if preview || (add && !new) {
                self.review_zooms(n, time);
                ui.s.again = true;
                return;
            }
            if add {
                let proposed = style.proposals(&g.track, part.from, part.to);
                if let Some(z) = proposed.first() {
                    self.player.seek(global((z.from + 0.42).min((z.from + z.to) * 0.5)));
                    style.accept(part.from, part.to, proposed);
                } else {
                    self.warning = Some(tr("Фрагмент слишком короткий для приближения", "Clip too short for zoom").into());
                }
            }
            c.y += 8.;
        } else {
            c.label(ui, tr("Приближения", "Zooms"));
        }
        let mut row = c.row(34.);
        if !style.zooms.is_empty() {
            if ui.icon_button(id("zoom clear", 0), row.take_right(34.), '\u{E74D}', tr("Снять все приближения", "Clear zooms")) {
                style.zooms.clear();
            }
            row.take_right(4.);
        }
        if ui.button(id("zoom add", 0), row, tr("Приблизить здесь", "Zoom here"), Some('\u{E710}'), Kind::Plain) {
            let point = g.track.raw(at).unwrap_or([0.5, 0.5]);
            let mut z = Zoom::new(at, point, seconds, style.power);
            z.follow = !g.track.is_empty();
            style.insert(z);
            self.pause_at(global((z.from + 0.42).min((z.from + z.to) / 2.)));
            return;
        }
        c.y += 7.;
        let selected = style.selected(at);
        let mut power = selected.map_or(style.power, |i| style.zooms[i].power);
        let label = format!("{}×", decimal(power));
        if c.slide(ui, id("zoom power", 0), tr("Масштаб", "Magnification"), &label, &mut power, 1.1, 4.) {
            style.power = (power * 10.).round() / 10.;
            if let Some(i) = selected {
                style.zooms[i].power = style.power;
                style.zooms[i].automatic = false;
            }
        }
        if let Some(i) = selected {
            let next = style.zooms.get(i + 1).map_or(seconds, |z| z.from);
            let z = &mut style.zooms[i];
            let before = *z;
            if !g.track.is_empty() {
                let mut mode = if z.clicks_only {
                    1
                } else if z.follow {
                    0
                } else {
                    2
                };
                c.pick(
                    ui,
                    "camera follow",
                    tr("Центр", "Focus"),
                    &[(0, tr("За курсором", "Follow pointer")), (1, tr("По кликам", "Clicks only")), (2, tr("Вручную", "Manual"))],
                    &mut mode,
                );
                z.clicks_only = mode == 1;
                z.follow = mode < 2;
                if z.follow {
                    z.pan_to = None;
                }
            }
            let mut duration = z.to - z.from;
            let max = (next - z.from).min(12.);
            let label = format!("{} {}", decimal(duration as f32), tr("с", "s"));
            let mut f = duration as f32;
            if max > 0.6 && c.slide(ui, id("zoom duration", i), tr("Длительность", "Duration"), &label, &mut f, 0.6, max as f32) {
                duration = ((f * 10.).round() / 10.) as f64;
                z.to = (z.from + duration).min(next);
            }
            let ramp = format!("{} {}", decimal(z.ramp), tr("с", "s"));
            if c.slide(ui, id("zoom ramp", i), tr("Время входа", "Ease in"), &ramp, &mut z.ramp, 0.08, 1.2) {
                z.ramp = (z.ramp * 100.).round() / 100.;
            }
            let mut on = !z.disabled;
            if c.toggle(ui, "zoom active", tr("Применять приближение", "Enable zoom"), &mut on) {
                z.disabled = !on;
            }
            if !z.follow
                && z.pan_to.is_some()
                && ui.button(id("remove pan", i), c.row(32.), tr("Убрать движение камеры", "Remove camera motion"), None, Kind::Plain)
            {
                z.pan_to = None;
            }
            if before != *z {
                z.automatic = false;
            }
            if ui.button(id("zoom remove", i), c.row(33.), tr("Убрать это приближение", "Remove this zoom"), None, Kind::Ghost) {
                style.zooms.remove(i);
            }
        }
        c.note(
            ui,
            tr(
                "На паузе нажмите на кадр, чтобы задать центр. Shift + щелчок задаёт конечную точку движения.",
                "Pause and click the picture to set the focus. Shift + click sets a second point for a smooth pan.",
            ),
        );
        if g.track.is_empty() {
            c.note(
                ui,
                tr(
                    "Для автоматических приближений выберите «Курсор мыши → Для гайдов» в настройках видео перед записью.",
                    "For automatic zooms choose Mouse pointer → Tutorials in video settings before recording.",
                ),
            );
        }
        if !g.track.is_empty() && style.show {
            c.gap(ui);
            c.label(ui, tr("Видимость курсора", "Pointer visibility"));
            c.toggle(ui, "pointer halo", tr("Светлый круг у курсора", "Pointer spotlight"), &mut style.halo);
            c.toggle(ui, "hide pointer", tr("Скрывать при простое", "Hide when idle"), &mut style.hide_idle);
        }
        let visible: Vec<_> = style.zooms.iter().enumerate().filter(|(_, z)| z.to > part.from && z.from < part.to).collect();
        if !visible.is_empty() {
            c.gap(ui);
            c.label(ui, &format!("{}  ·  {}", tr("На фрагменте", "This segment"), visible.len()));
            for (i, z) in visible {
                let item = c.row(32.);
                if item.bottom() < 0. || item.y > ui.c.size.1 as f32 / ui.c.scale {
                    continue;
                }
                let label = format!("{}   –   {}      {}×", fine(global(z.from)), fine(global(z.to)), decimal(z.power));
                if ui.button(id("zoom choose", i), item, &label, None, if Some(i) == selected { Kind::Plain } else { Kind::Ghost }) {
                    self.player.seek(global((z.from + 0.45).min((z.from + z.to) / 2.)));
                }
            }
        }
    }

    pub(super) fn pause_at(&self, seconds: f64) {
        self.pause();
        self.player.seek(seconds);
    }

    pub(super) fn duplicate_layer(&mut self) {
        let i = self.selected_layer;
        let mut copy = self.graphics[i].clone();
        if copy.video.is_some() && !movies::active(&self.graphics, usize::MAX, &copy) {
            self.warning = Some(inset::limit().into());
            return;
        }
        let offset = if copy.pose(copy.from).centre[1] > 0.5 { -0.14 } else { 0.14 };
        copy.centre[1] = (copy.centre[1] + offset).clamp(0., 1.);
        copy.path = copy.path.map(|mut k| {
            k.centre[1] = (k.centre[1] + offset).clamp(0., 1.);
            k
        });
        self.graphics.insert(i + 1, copy);
        self.selected_layer = i + 1;
    }

    fn layer_panel(&mut self, ui: &mut Ui, s: &mut Shared, c: &mut Column, time: f64) {
        use GraphicKind::*;
        let total = length(&self.parts);
        let mut add_layer = c.row(27.);
        if ui.button_on(
            id("add inset", 0),
            add_layer.take_right(111.),
            tr("Видео / GIF", "Video / GIF"),
            Some('\u{E710}'),
            Kind::Ghost,
            self.graphics.len() < assets::MAX_LAYERS,
        ) {
            self.pick_inset(s, time, None);
        }
        if ui.button_on(id("add effect", 0), add_layer, tr("Эффекты", "Effects"), Some('\u{E945}'), Kind::Ghost, self.graphics.len() < assets::MAX_LAYERS)
        {
            ui.open_menu(
                id("region effect", 0),
                add_layer,
                vec![tr("Подсветить область", "Spotlight an area").into(), tr("Мозаика на видео", "Pixelate a region").into()],
                usize::MAX,
            );
        }
        if let Some(n) = ui.chosen(id("region effect", 0))
            && self.graphics.len() < assets::MAX_LAYERS
        {
            let from = time.min((total - 0.3).max(0.));
            self.graphics.push(Graphic::new(if n == 0 { Focus } else { Mosaic }, from, total));
            self.selected_layer = self.graphics.len() - 1;
            self.pause_at(from + (total - from).min(0.2));
        }
        let choices = [
            (Title, tr("Текст", "Text"), '\u{E8D2}'),
            (Mask, tr("Скрыть", "Cover"), '\u{E72E}'),
            (Box, tr("Рамка", "Outline"), '\u{E739}'),
            (Arrow, tr("Стрелка", "Arrow"), '\u{E72A}'),
        ];
        for i in 0..2 {
            let mut row = c.row(34.);
            let w = (row.w - 7.) / 2.;
            for j in 0..2 {
                let n = i * 2 + j;
                let (kind, name, icon) = choices[n];
                if ui.button_on(id("insert graphic", n), row.take_left(w), name, Some(icon), Kind::Plain, self.graphics.len() < 128) {
                    let from = time.min((total - 0.3).max(0.));
                    self.graphics.push(Graphic::new(kind, from, total));
                    self.selected_layer = self.graphics.len() - 1;
                    self.pause_at(from + (total - from).min(0.2));
                }
                row.take_left(7.);
            }
            c.y += 7.;
        }
        let mut add = c.row(34.);
        let width = (add.w - 7.) / 2.;
        if ui.button_on(
            id("add picture", 0),
            add.take_left(width),
            tr("Картинка", "Image"),
            Some('\u{EB9F}'),
            Kind::Plain,
            self.graphics.len() < assets::MAX_LAYERS,
        ) {
            self.pick_asset(s, false, time, None);
        }
        add.take_left(7.);
        if ui.button(id("subtitles", 0), add, tr("Субтитры", "Captions"), Some('\u{E7F0}'), Kind::Plain) {
            ui.open_menu(
                id("subtitle options", 0),
                add,
                vec![tr("Открыть SRT…", "Import SRT…").into(), tr("Сохранить текст в SRT", "Save titles as SRT").into()],
                usize::MAX,
            );
        }
        if let Some(n) = ui.chosen(id("subtitle options", 0)) {
            if n == 0 {
                self.pick_asset(s, true, time, None);
            } else {
                self.save_captions(s);
            }
        }
        if self.graphics.is_empty() {
            c.y += 9.;
            c.note(
                ui,
                tr(
                    "Перетащите видео, GIF, картинку или субтитры SRT на кадр. Перемещайте слои и меняйте длительность на шкале.",
                    "Drop a video, GIF, image or SRT file onto the preview. Move layers on the picture and trim them on the timeline.",
                ),
            );
            return;
        }
        c.gap(ui);
        let names: Vec<_> = self.graphics.iter().enumerate().map(|(n, g)| format!("{}  ·  {}", n + 1, g.label())).collect();
        let mut row = c.row(34.);
        if ui.icon_button(id("remove graphic", 0), row.take_right(34.), '\u{E74D}', tr("Удалить слой", "Delete layer")) {
            self.graphics.remove(self.selected_layer);
            self.selected_layer = self.selected_layer.min(self.graphics.len().saturating_sub(1));
            return;
        }
        row.take_right(5.);
        if let Some(n) = ui.dropdown(id("layer list", 0), row, &names, self.selected_layer) {
            self.selected_layer = n;
            let g = &self.graphics[n];
            self.pause_at(g.from + (g.to - g.from).min(0.35));
        }
        let i = self.selected_layer;
        let last = self.graphics.len() - 1;
        let mut tools = c.row(34.);
        if ui.icon_button(id("duplicate layer", 0), tools.take_right(32.), '\u{E8C8}', tr("Дублировать слой", "Duplicate layer")) {
            if self.graphics.len() >= assets::MAX_LAYERS {
                s.complain(assets::limit());
            } else {
                self.duplicate_layer();
            }
            return;
        }
        let affects_video = matches!(self.graphics[i].kind, Mosaic | Focus);
        if i < last && !affects_video && ui.icon_button(id("raise layer", 0), tools.take_right(32.), '\u{E74A}', tr("Переместить выше", "Bring forward"))
        {
            self.graphics.swap(i, i + 1);
            self.selected_layer += 1;
            return;
        }
        if i > 0 && !affects_video && ui.icon_button(id("lower layer", 0), tools.take_right(32.), '\u{E74B}', tr("Переместить ниже", "Send backward"))
        {
            self.graphics.swap(i, i - 1);
            self.selected_layer -= 1;
            return;
        }
        if self.graphics[i].video.is_some() {
            ui.text(tools, &format!("{}  –  {}", fine(self.graphics[i].from), fine(self.graphics[i].to)), Style::Small, ui.t.muted);
            self.video_panel(ui, s, c, time, i, total);
            return;
        }
        let (size, _) = self.output();
        let source_side = size.0.min(size.1);
        let g = &mut self.graphics[i];
        ui.text(tools, &format!("{}  –  {}", fine(g.from), fine(g.to)), Style::Small, ui.t.muted);
        c.y += 9.;
        if g.kind == Title {
            if ui.field(id("layer text", i), c.row(36.), &mut g.text, tr("Текст заголовка", "Title")) && g.text.chars().count() > 120 {
                g.text = g.text.chars().take(120).collect();
            }
            c.y += 6.;
        }
        if g.kind == Mosaic {
            let mut strength = g.block as f32;
            let size = (strength * source_side as f32 / 1000.) as u32;
            let label = format!("{} px", (size + 1).max(4) & !1);
            if c.slide(ui, id("mosaic size", i), tr("Размер блока", "Block size"), &label, &mut strength, 8., 100.) {
                g.block = strength.round() as u8;
            }
            c.note(
                ui,
                tr(
                    "Только на исходном видео. Для паролей и личных данных используйте «Скрыть».",
                    "Affects the main video. Use Cover for passwords and personal details.",
                ),
            );
        } else if g.kind == Focus {
            c.percent(ui, "focus strength", tr("Затемнение фона", "Dim background"), &mut g.opacity, 0.02, 1.);
            c.note(ui, tr("Добавьте ещё одну подсветку, чтобы выделить сразу несколько мест.", "Add more spotlights to highlight several areas together."));
        } else if g.kind != Picture {
            let mut palette = c.row(35.);
            if let Some(custom) = ui.colour_button(id("layer custom", i), palette.take_right(32.), g.rgb(), g.custom.is_some()) {
                g.custom = Some(custom);
            }
            palette.take_right(5.);
            for (n, hex_code) in preview::COLOURS.into_iter().enumerate() {
                let x = palette.x + 14. + n as f32 * (palette.w - 28.) / 5.;
                let circle = (x, palette.y + 17.);
                let hit = ui.touch(id("ink", n), rect(x - 14., palette.y, 28., 34.));
                if hit.clicked {
                    g.colour = n as u8;
                    g.custom = None;
                }
                if (g.custom.is_none() && g.colour == n as u8) || hit.hot {
                    ui.c.disc(circle, 13., ui.t.accent);
                }
                ui.c.disc(circle, 11., ui.t.raised);
                ui.c.disc(circle, 9., hex(hex_code));
            }
            c.y += 7.;
        }
        g.key_controls(ui, c.row(33.), time, &self.player);
        c.y += 6.;
        if !g.path.is_empty() {
            c.note(
                ui,
                tr(
                    "Выберите другое время и передвиньте слой на кадре. Ромб на шкале отмечает точку.",
                    "Seek, then move the layer on the picture. A diamond marks each key.",
                ),
            );
        }
        let old = g.pose(time);
        let mut pose = old;
        if !matches!(g.kind, Title | Picture) {
            c.percent(ui, "layer w", tr("Ширина", "Width"), &mut pose.size[0], 0.02, 1.);
        }
        c.percent(
            ui,
            "layer h",
            if g.kind == Title { tr("Размер текста", "Text size") } else { tr("Высота", "Height") },
            &mut pose.size[1],
            0.02,
            if g.kind == Title { 0.36 } else { 1. },
        );
        if pose != old {
            self.player.tell(Cmd::Play(false));
            if !g.set_pose(pose) {
                self.warning = Some(keyframes::limit().into());
            }
        }
        if g.kind == Title {
            c.pick(
                ui,
                "lettering",
                tr("Оформление", "Text style"),
                &[(Lettering::Card, tr("Подложка", "Card")), (Lettering::Outline, tr("Обводка", "Outline")), (Lettering::Plain, tr("Без фона", "Plain"))],
                &mut g.lettering,
            );
        }
        if !matches!(g.kind, Mask | Mosaic) {
            if g.kind != Focus {
                c.percent(ui, "opacity", tr("Непрозрачность", "Opacity"), &mut g.opacity, 0.02, 1.);
            }
            let mut animation = g.motion();
            c.pick(
                ui,
                "intro",
                tr("Появление и уход", "Entrance and exit"),
                &[
                    (Animation::Still, tr("Без анимации", "None")),
                    (Animation::Fade, tr("Плавно", "Fade")),
                    (Animation::Rise, tr("Подъём", "Rise")),
                    (Animation::Pop, tr("Масштаб", "Pop")),
                ],
                &mut animation,
            );
            if animation != g.motion() {
                g.animation = Some(animation);
            }
        }
        if g.kind == Picture {
            c.note(
                ui,
                tr(
                    "Картинка хранится рядом с исходниками. При переносе проекта перенесите и её.",
                    "The project links to the original picture. Keep it with your project when moving files.",
                ),
            );
        }
        let mut row = c.row(33.);
        let half = (row.w - 7.) / 2.;
        if ui.button(id("layer in", 0), row.take_left(half), &format!("{} {}", tr("С", "In"), fine(g.from)), None, Kind::Plain) {
            g.from = time.min((g.to - 0.1).max(0.));
        }
        row.take_left(7.);
        if ui.button(id("layer out", 0), row, &format!("{} {}", tr("До", "Out"), fine(g.to)), None, Kind::Plain) {
            g.to = time.max(g.from + 0.1).min(total);
        }
        c.note(
            ui,
            tr(
                "Передвигайте слой на кадре. Потяните за край полосы на шкале, чтобы изменить длительность.",
                "Move the layer on the preview. Drag the edges of the bar on the timeline to change its length.",
            ),
        );
        if ui.button(id("layer full", 0), c.row(32.), tr("На весь ролик", "Show for entire video"), None, Kind::Ghost) {
            g.from = 0.;
            g.to = total;
        }
    }

    fn output_panel(&mut self, ui: &mut Ui, c: &mut Column) {
        c.label(ui, tr("Формат файла", "File format"));
        let formats = [Container::Mp4, Container::Mkv, Container::Mov];
        let current = if self.product == Product::Gif { 3 } else { formats.iter().position(|f| *f == self.container).unwrap_or(0) };
        if let Some(n) = ui.segments(id("format", 0), c.row(35.), &["MP4", "MKV", "MOV", "GIF"], current) {
            if n == 3 {
                self.product = Product::Gif;
            } else {
                self.product = Product::Movie;
                self.container = formats[n];
            }
        }
        c.y += 10.;
        if self.product == Product::Gif {
            c.note(
                ui,
                tr("Анимация без звука до 60 секунд. Для длинного видео лучше подходит MP4.", "Silent animation up to 60 seconds. For longer clips use MP4."),
            );
            c.pick(
                ui,
                "gif width",
                tr("Ширина", "Width"),
                &[(320, "320 px"), (480, "480 px"), (640, "640 px"), (800, "800 px"), (960, "960 px")],
                &mut self.gif_width,
            );
            c.pick(
                ui,
                "gif fps",
                tr("Частота кадров", "Frame rate"),
                &[(5, "5 FPS"), (10, "10 FPS"), (12, "12 FPS"), (15, "15 FPS"), (20, "20 FPS"), (24, "24 FPS"), (30, "30 FPS")],
                &mut self.gif_fps,
            );
            return;
        }
        c.toggle(ui, "limit size", tr("Ограничить размер", "Limit file size"), &mut self.bounded);
        if self.bounded {
            let limits = [5, 8, 10, 25, 50, 100, 200, 500];
            let mut values = limits.to_vec();
            if !values.contains(&self.limit) {
                values.push(self.limit);
                values.sort_unstable();
            }
            let names: Vec<_> = values.iter().map(|v| format!("{v} {}", tr("МБ", "MB"))).collect();
            if let Some(i) = ui.dropdown(id("limit", 0), c.row(34.), &names, values.iter().position(|v| *v == self.limit).unwrap_or(2)) {
                self.limit = values[i];
            }
            c.y += 7.;
            c.note(
                ui,
                tr(
                    "RePlay подберёт разрешение и битрейт. Если файл окажется больше, попробует ещё раз.",
                    "RePlay picks resolution and bitrate and retries if the result is too large.",
                ),
            );
        } else {
            c.pick(
                ui,
                "resolution",
                tr("Разрешение", "Resolution"),
                &[(0, tr("Исходное", "Original")), (2160, "2160p"), (1440, "1440p"), (1080, "1080p"), (720, "720p"), (480, "480p")],
                &mut self.height,
            );
            c.pick(
                ui,
                "frame rate",
                tr("Частота кадров", "Frame rate"),
                &[(0, tr("Исходная", "Original")), (24, "24 FPS"), (30, "30 FPS"), (60, "60 FPS"), (120, "120 FPS"), (240, "240 FPS")],
                &mut self.fps,
            );
            c.pick(
                ui,
                "edit codec",
                tr("Видеокодек", "Video codec"),
                &[(CodecWish::Auto, tr("Автоматически", "Automatic")), (CodecWish::H264, "H.264"), (CodecWish::Hevc, "HEVC"), (CodecWish::Av1, "AV1")],
                &mut self.codec,
            );
            c.pick(
                ui,
                "edit quality",
                tr("Качество", "Quality"),
                &[
                    (Quality::High, tr("Высокое", "High")),
                    (Quality::Max, tr("Максимальное", "Maximum")),
                    (Quality::Balanced, tr("Сбалансированное", "Balanced")),
                    (Quality::Light, tr("Меньше файл", "Smaller file")),
                ],
                &mut self.quality,
            );
            c.note(
                ui,
                tr(
                    "Если монтаж позволяет, RePlay сохранит исходные кадры без перекодирования.",
                    "RePlay copies the original video stream when the edits allow it.",
                ),
            );
        }
        c.gap(ui);
        c.note(
            ui,
            tr(
                "По умолчанию файл сохраняется рядом с исходником. Выбрать имя и папку можно по Ctrl+Shift+E.",
                "Exports go next to the first source. Use Ctrl+Shift+E to choose a name and folder.",
            ),
        );
    }

    pub(super) fn export_name(&self) -> String {
        let first = self.first();
        let stem = first.path.file_stem().unwrap_or_default().to_string_lossy();
        files::clean(&format!("{} - {}", stem.chars().take(60).collect::<String>(), tr("монтаж", "edit")))
    }
    pub(crate) fn export(&mut self, s: &mut Shared) {
        self.export_to(s, None);
    }
    pub(super) fn export_to(&mut self, s: &mut Shared, chosen: Option<PathBuf>) {
        self.pause();
        if self.parts.is_empty() {
            return;
        }
        self.rebuild_layers();
        if self.graphics.len() != self.effects.layers.len() {
            s.complain(tr("Не удалось подготовить слой. Экспорт остановлен.", "Could not draw a layer. Export stopped."));
            return;
        }
        let first = self.first();
        let folder = first.path.parent().map(Path::to_path_buf).unwrap_or_else(|| s.c.output.folder.clone());
        let name = self.export_name();
        let parts = self.parts.clone();
        let seconds = length(&parts);
        let (size, fps) = self.output();
        let shape = self.composition();
        let gif = self.product == Product::Gif;
        if gif && (seconds > 60. || u64::from(size.0) * u64::from(size.1) > 8_847_360) {
            s.complain(tr("Для GIF оставьте до 60 секунд или уменьшите размер кадра.", "Trim the GIF to 60 seconds or reduce its dimensions."));
            return;
        }
        let (library, clips) = (s.library.clips.clone(), s.c.output.folder.clone());
        let most = if self.bounded { self.limit as u64 * 1_000_000 } else { 0 };
        let kbps = if self.bounded && seconds > 180. {
            64
        } else if self.bounded {
            96
        } else {
            192
        };
        let mut effects = self.effects.clone();
        effects.guides.retain(|p, _| parts.iter().any(|part| &part.path == p));
        let mix = self.mix();
        effects.mixes = mix.levels.clone();
        if effects.audio == AudioMode::Separate {
            for part in &parts {
                if effects.stems.contains_key(&part.path) {
                    continue;
                }
                if let Some(levels) = self.volumes.get(&part.path) {
                    let mut gains = levels.clone();
                    if mixed(&self.infos[&part.path]) {
                        gains.insert(0, 0.);
                    }
                    effects.stems.insert(part.path.clone(), gains);
                }
            }
        }
        let copy_tracks = match effects.audio {
            AudioMode::Silent => Some(Vec::new()),
            AudioMode::Mix => Some(if first.sound.is_empty() { Vec::new() } else { vec![0] }),
            AudioMode::Separate => {
                // Only identical mappings can be copied across source files.
                let tracks = |path: &Path| {
                    let info = &self.infos[path];
                    if !mixed(info) {
                        return None;
                    }
                    let stems = effects.stems.get(path)?;
                    if stems.iter().any(|g| *g != 0. && *g != 1.) {
                        return None;
                    }
                    let mut list = vec![0];
                    list.extend(stems.iter().enumerate().filter_map(|(i, g)| (*g > 0.).then_some(i)));
                    Some(list)
                };
                tracks(&first.path).filter(|v| parts.iter().all(|part| tracks(&part.path).as_ref() == Some(v) && self.infos[&part.path].sound == first.sound))
            }
        };
        let codec = if self.bounded { CodecWish::H264 } else { self.codec };
        let (container, quality, fade) = (self.container, self.quality, self.fade);
        let copy = !gif
            && most == 0
            && effects.is_empty()
            // A packet that crosses the end of a cut contains audible samples
            // outside the edit. Remix trimmed sound at exact sample boundaries.
            && copy_tracks.as_ref().is_some_and(|tracks| {
                tracks.is_empty() || (parts.len()==1 && parts[0].from==0. && (parts[0].to-first.seconds).abs()<0.0001)
            })
            && (effects.audio == AudioMode::Silent || (effects.mixes.is_empty() && effects.cues.is_empty() && fade == 0.))
            && shape == Shape::Bars
            && (first.width, first.height) == size
            && (first.rate() - fps).abs() < 0.01
            && codec == CodecWish::Auto
            && quality == Quality::High;
        s.jobs.add(tr("Экспорт", "Exporting"), move |p| {
            let extension = if gif { "gif" } else { replay_av::extension(container) };
            let to = chosen.unwrap_or_else(|| files::free(&folder, &name, extension));
            let text = |e: replay_av::Error| e.to_string();
            if gif {
                replay_av::gif_edited(&parts, &to, size, fps as u32, shape, &effects, p).map_err(text)?;
            } else if copy && replay_av::can_copy(&parts, container).map_err(text)? {
                replay_av::cut_tracks(&parts, &to, container, copy_tracks.as_deref(), p).map_err(text)?;
            } else {
                let r = Render {
                    parts,
                    to: to.clone(),
                    container,
                    size,
                    fps: rate(fps),
                    shape,
                    codec,
                    quality,
                    most_bytes: most,
                    gains: vec![],
                    kbps,
                    fade,
                    vendor: vendor(),
                    effects,
                };
                replay_engine::gpu::editing::render(&r, p).map_err(text)?;
            }
            let updated = Arc::new(crate::library::scan(&clips));
            *library.lock().unwrap() = updated;
            let bytes = to.metadata().map_or(0, |m| m.len());
            Ok(Outcome { text: format!("{}  ·  {}", tr("Готово", "Done"), i18n::bytes(bytes)), path: Some(to) })
        });
    }
}
