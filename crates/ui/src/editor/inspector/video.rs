use super::*;
use inset::Frame as Border;

impl Editor {
    pub(super) fn video_panel(&mut self, ui: &mut Ui, s: &mut Shared, c: &mut Column, time: f64, i: usize, total: f64) {
        let mut proposed = self.graphics[i].clone();
        let g = &mut proposed;
        let Some(video) = g.video.as_mut() else { return };
        let mut row = c.row(34.);
        let flip = row.take_right(36.);
        let looped = row.take_right(36.);
        let styles = [
            (Border::Original, tr("Прямоугольник", "Rectangle")),
            (Border::Rounded, tr("Скругление", "Rounded corners")),
            (Border::Circle, tr("Круг", "Circle")),
        ];
        let current = styles.iter().position(|(v, _)| *v == video.frame).unwrap_or(0);
        let options = styles.iter().map(|(_, text)| text.to_string()).collect::<Vec<_>>();
        if let Some(n) = ui.dropdown(id("video shape", i), row, &options, current) {
            video.frame = styles[n].0;
        }
        if ui.icon_button(id("flip inset", i), flip, '\u{E8AB}', tr("Отразить по горизонтали", "Mirror horizontally")) {
            video.mirror = !video.mirror;
        }
        if ui.icon_button(id("loop inset", i), looped, '\u{E8EE}', tr("Повторять до конца слоя", "Loop to end of layer")) {
            video.repeat = !video.repeat;
            if !video.repeat {
                g.to = g.to.min(g.from + video.seconds());
            }
        }
        for (spot, on) in [(flip, video.mirror), (looped, video.repeat)] {
            if on {
                ui.c.fill(rect(spot.x + 9., spot.bottom() - 2., spot.w - 18., 2.), 1., ui.t.accent);
            }
        }
        c.y += 6.;
        let mut row = c.row(32.);
        let width = (row.w - 18.) * 0.25;
        let mut corner = None;
        for (n, name) in ["↖", "↗", "↙", "↘"].iter().enumerate() {
            if ui.button(id("inset corner", n), row.take_left(width), name, None, Kind::Plain) {
                corner = Some(n);
            }
            row.take_left(6.);
        }
        c.y += 6.;
        let aspect = video.aspect();
        let animated = inset::animated(&video.path);
        let old = g.pose(time);
        let mut pose = old;
        c.percent(ui, "inset size", tr("Размер", "Size"), &mut pose.size[1], 0.04, 1.);
        if let Some(corner) = corner {
            let (w, h) = self.output().0;
            let wide = aspect * h as f32 / w.max(1) as f32;
            let height = pose.size[1].min(0.96 / wide);
            let dx = (height * wide * 0.5 + 0.025).min(0.5);
            let dy = (height * 0.5 + 0.035).min(0.5);
            pose.centre = [if corner % 2 == 0 { dx } else { 1. - dx }, if corner < 2 { dy } else { 1. - dy }];
        }
        if pose != old && !g.set_pose(pose) {
            s.complain(keyframes::limit());
            return;
        }
        g.key_controls(ui, c.row(33.), time, &self.player);
        c.y += 9.;
        let video = g.video.as_mut().unwrap();
        if !animated {
            c.note(
                ui,
                tr("Звук этой вставки выключен. Его можно вынести на отдельную дорожку.", "Overlay audio is muted. You can add it to a separate track."),
            );
            if ui.button_on(
                id("inset voice", i),
                c.row(32.),
                tr("Добавить звук вставки", "Add overlay audio"),
                Some('\u{E8D6}'),
                Kind::Plain,
                video.speed == 1.,
            ) {
                self.take_audio(s, g);
                return;
            }
        }
        c.gap(ui);
        let options = [0.25, 0.5, 0.75, 1., 1.25, 1.5, 2., 3., 4.];
        let mut speeds = options.iter().map(|v| (*v, if i18n::is_russian() { format!("{v}×").replace('.', ",") } else { format!("{v}×") })).collect::<Vec<_>>();
        speeds.insert(0, (0., tr("Стоп-кадр", "Still").into()));
        if video.speed != 0. && !options.contains(&video.speed) {
            speeds.push((video.speed, format!("{:.2}×", video.speed)));
        }
        let before = video.speed;
        let values = speeds.iter().map(|(v, label)| (*v, label.as_str())).collect::<Vec<_>>();
        c.pick(ui, "inset rate", tr("Скорость вставки", "Overlay speed"), &values, &mut video.speed);
        if video.speed != before {
            if video.speed == 0. {
                let frame = video.start + (time - g.from).clamp(0., g.to - g.from) * before;
                video.start = if video.repeat { frame.rem_euclid(video.duration) } else { frame.min((video.duration - 0.00001).max(0.)) };
            } else if before == 0. {
                if !video.repeat {
                    g.to = g.to.min(g.from + video.seconds());
                }
            } else {
                let span = (g.to - g.from) * before / video.speed;
                g.to = (g.from + span).min(total);
            }
        }
        let mut start = video.start as f32;
        let label = precise(video.start);
        let max = (video.duration - 0.01).max(0.);
        if max > 0. && c.slide(ui, id("inset offset", i), tr("Начало в файле", "Source in point"), &label, &mut start, 0., max as f32) {
            video.start = (start as f64).min(max);
            if !video.repeat {
                g.to = g.to.min(g.from + video.seconds());
            }
        }
        c.percent(ui, "opacity", tr("Непрозрачность", "Opacity"), &mut g.opacity, 0.02, 1.);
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
        if ui.button(id("full inset", i), c.row(33.), tr("Повторять на весь ролик", "Loop for entire movie"), None, Kind::Plain) {
            g.from = 0.;
            g.to = total;
            g.video.as_mut().unwrap().repeat = true;
        }
        c.note(
            ui,
            tr(
                "Перемещайте вставку на кадре. Потяните за края полосы, чтобы обрезать. Клавиша S разделит вставку.",
                "Move the overlay on the picture. Drag an edge to trim it or press S to split it.",
            ),
        );
        if proposed != self.graphics[i] {
            if !movies::active(&self.graphics, i, &proposed) {
                s.complain(inset::limit());
                return;
            }
            if proposed.video.as_ref().is_some_and(|v| v.valid(proposed.to - proposed.from)) {
                self.pause();
                self.graphics[i] = proposed;
            }
        }
    }
}
