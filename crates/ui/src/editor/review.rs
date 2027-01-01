//! Review click-based camera suggestions without modifying a cut, history,
//! draft or export until Apply is pressed.
use super::*;

pub(super) struct Review {
    index: usize,
    part: Part,
    origin: f64,
    before: f64,
    selected: usize,
    candidates: Vec<Zoom>,
    preview: Effects,
    power: f32,
    clicks_only: bool,
}

impl Review {
    fn global(&self, at: f64) -> f64 {
        self.origin + ((at - self.part.from) / self.part.speed).clamp(0., self.part.seconds())
    }
    fn focus(&self) -> f64 {
        let z = self.candidates[self.selected];
        self.global((z.from + 0.42).min((z.from + z.to) * 0.5))
    }
    fn rebuild(&mut self) {
        let style = &mut self.preview.guides.get_mut(&self.part.path).unwrap().style;
        style.power = self.power;
        for z in &mut self.candidates {
            z.power = self.power;
            z.clicks_only = self.clicks_only;
        }
        style.accept(self.part.from, self.part.to, self.candidates.iter().copied().filter(|z| !z.disabled));
    }
    fn included(&self) -> usize {
        self.candidates.iter().filter(|z| !z.disabled).count()
    }
    fn goto(&mut self, n: usize, player: &Player) {
        self.selected = n;
        player.tell(Cmd::Play(false));
        player.seek(self.focus());
    }
    fn run(&self, player: &Player) {
        let z = self.candidates[self.selected];
        player.seek(self.global(z.from));
        player.tell(Cmd::Play(true));
    }
    fn list(&mut self, ui: &mut Ui, mut r: Rect, player: &Player) {
        let mut title = r.take_top(36.);
        let count = self.included();
        let label = if count == self.candidates.len() { tr("Снять все", "None") } else { tr("Выбрать все", "Select all") };
        if ui.button(id("review all", 0), title.take_right(ui.button_width(label, None)), label, None, Kind::Ghost) {
            let disable = count == self.candidates.len();
            for z in &mut self.candidates {
                z.disabled = disable;
            }
            self.rebuild();
            ui.s.again = true;
        }
        ui.text(title, &format!("{}  ·  {count}/{}", tr("Моменты", "Moments"), self.candidates.len()), Style::Strong, ui.t.text);
        let height = 40.;
        let dy = ui.begin_scroll(id("review zooms", 0), r, self.candidates.len() as f32 * height);
        let first = (dy / height).floor().max(0.) as usize;
        let end = (first + (r.h / height).ceil() as usize + 1).min(self.candidates.len());
        for k in first..end {
            let z = self.candidates[k];
            let mut row = rect(r.x, r.y + k as f32 * height - dy, r.w - 9., height - 4.);
            let now = self.selected == k;
            let on = if now {
                ui.t.accent_text
            } else if z.disabled {
                ui.t.muted
            } else {
                ui.t.text
            };
            if now {
                ui.c.fill(row, 6., ui.t.accent.fade(0.1));
            }
            let toggle = row.take_left(34.);
            let click = ui.control(id("review include", k), toggle);
            let box_ = toggle.centred(17., 17.);
            if z.disabled {
                ui.c.stroke(box_, 4., 1.5, if click.hot { ui.t.text } else { ui.t.muted });
            } else {
                ui.c.fill(box_, 4., ui.t.accent);
                ui.c.icon(box_, '\u{e73e}', Style::IconSmall, ui.t.on_accent);
            }
            if click.focused {
                ui.c.stroke(toggle.inset(2.), 6., 1., ui.t.accent);
            }
            if click.clicked {
                self.candidates[k].disabled = !z.disabled;
                self.rebuild();
                ui.s.again = true;
            }
            let t = ui.control(id("review select", k), row);
            if t.hot || t.focused {
                ui.c.fill(row, 6., ui.t.hover.fade(0.48));
            }
            let name = format!("{}  –  {}", fine(self.global(z.from)), fine(self.global(z.to)));
            ui.text(row.pad(6., 0.), &name, Style::Body, on);
            ui.c.text(row.pad(9., 0.), &format!("{:.1}×", z.power), Style::SmallStrong, on, Align::Right);
            if t.clicked {
                self.goto(k, player);
                ui.s.again = true;
            }
        }
        ui.end_scroll();
    }
    fn transport(&mut self, ui: &mut Ui, mut r: Rect, player: &Player, time: f64, playing: bool) {
        ui.c.fill(r, 0., ui.t.panel);
        let line = r.take_top(48.).pad(14., 6.);
        let mut row = line;
        let prev = ui.icon_button(id("previous proposal", 0), row.take_left(36.), '\u{e892}', tr("Предыдущий · ←", "Previous · ←"));
        let play = ui.icon_button(
            id("play proposal", 0),
            row.take_left(36.),
            if playing { '\u{e769}' } else { '\u{e768}' },
            tr("Показать приближение · Пробел", "Preview zoom · Space"),
        );
        let next = ui.icon_button(id("next proposal", 0), row.take_left(36.), '\u{e893}', tr("Следующий · →", "Next · →"));
        row.take_left(10.);
        let keys = ui.enabled && !ui.has_key_focus();
        if prev || (keys && ui.i.key(VK_LEFT)) || next || (keys && ui.i.key(VK_RIGHT)) {
            let n = self.candidates.len();
            let index = if prev || ui.i.key(VK_LEFT) { (self.selected + n - 1) % n } else { (self.selected + 1) % n };
            self.goto(index, player);
            ui.scroll_to(id("review zooms", 0), (index as f32 - 2.).max(0.) * 40.);
            ui.s.again = true;
        } else if play || (keys && ui.i.key(VK_SPACE)) {
            if playing {
                player.tell(Cmd::Play(false))
            } else {
                self.run(player);
            }
        } else if playing && time >= self.global(self.candidates[self.selected].to) {
            self.goto(self.selected, player);
        }
        let suffix = if self.candidates[self.selected].disabled { tr("Без увеличения", "No zoom") } else { tr("Просмотр", "Preview") };
        ui.text(row, &format!("{}  ·  {suffix}  {}/{}", precise(time), self.selected + 1, self.candidates.len()), Style::Body, ui.t.muted);
        let track = r.pad(17., 9.);
        ui.c.fill(track, 4., ui.t.raised);
        let (first, span) = (self.part.from, self.part.to - self.part.from);
        let x = |at: f64| track.x + track.w * ((at - first) / span) as f32;
        let mut goto = None;
        for (n, z) in self.candidates.iter().enumerate() {
            let b = rect(x(z.from), track.y, (x(z.to) - x(z.from) - 1.).max(1.), track.h);
            let ink = if z.disabled {
                ui.t.muted.fade(0.35)
            } else if n == self.selected {
                ui.t.accent
            } else {
                ui.t.accent.fade(0.4)
            };
            ui.c.fill(b, 3., ink);
            if b.has(ui.i.mouse) && ui.i.inside && ui.enabled {
                ui.s.pointer = Pointer::Hand;
                if ui.i.pressed {
                    goto = Some(n);
                }
            }
        }
        if let Some(n) = goto {
            self.goto(n, player);
            ui.scroll_to(id("review zooms", 0), (n as f32 - 2.).max(0.) * 40.);
            ui.s.again = true;
        }
        let cursor = x(self.part.from + (time - self.origin) * self.part.speed).clamp(track.x, track.right());
        ui.c.fill(rect(cursor - 1., track.y - 5., 2., track.h + 9.), 1., ui.t.text);
    }
}

impl Editor {
    pub(super) fn review_zooms(&mut self, index: usize, at: f64) {
        let part = self.parts[index].clone();
        let Some(g) = self.effects.guides.get(&part.path) else { return };
        let candidates = g.style.proposals(&g.track, part.from, part.to);
        if candidates.is_empty() {
            self.warning = Some(tr("Нет свободных интервалов для новых приближений", "No free intervals for new zooms").into());
            self.waker.wake();
            return;
        }
        let mut review = Review {
            index,
            part,
            origin: length(&self.parts[..index]),
            before: at,
            selected: 0,
            candidates,
            preview: self.effects.clone(),
            power: g.style.power,
            clicks_only: false,
        };
        review.rebuild();
        self.pause_at(review.focus());
        self.review = Some(review);
    }

    pub(super) fn review_frame(&mut self, ui: &mut Ui, mut r: Rect, time: f64, playing: bool, message: &str) {
        let mut side = r.take_right((r.w * 0.31).clamp(284., 364.));
        let transport = r.take_bottom(82.);
        let enabled = ui.enabled;
        ui.enabled = false;
        self.screen(ui, r, time, message, playing);
        ui.enabled = enabled;
        let mut review = self.review.take().unwrap();
        review.transport(ui, transport, &self.player, time, playing);
        ui.c.fill(side, 0., ui.t.panel);
        ui.c.hair(side.x, side.y, 0., side.h, ui.t.line);
        side = side.inset(16.);
        let mut top = side.take_top(36.);
        let close = ui.icon_button(id("review close", 0), top.take_right(33.), '\u{e711}', tr("Отмена · Esc", "Cancel · Esc"));
        ui.text(top, tr("Приближения по кликам", "Zoom from clicks"), Style::Heading, ui.t.text);
        ui.text(side.take_top(26.), tr("Отметьте, что оставить в этом фрагменте", "Select what to keep in this clip"), Style::Small, ui.t.muted);
        side.take_top(6.);
        let modes = [tr("За курсором", "Follow pointer"), tr("По кликам", "Clicks only")];
        if let Some(chosen) = ui.segments(id("camera mode", 0), side.take_top(34.), &modes, usize::from(review.clicks_only)) {
            review.clicks_only = chosen == 1;
            review.rebuild();
            ui.s.again = true;
        }
        side.take_top(8.);
        let mut row = side.take_top(30.);
        let label = tr("Масштаб", "Zoom");
        ui.text(row.take_left(ui.c.measure(label, Style::SmallStrong) + 11.), label, Style::SmallStrong, ui.t.text);
        ui.c.text(row.take_right(43.), &format!("{:.1}×", review.power), Style::SmallStrong, ui.t.text, Align::Right);
        if ui.slider(id("camera amount", 0), row, &mut review.power, 1.1, 4.) {
            review.power = (review.power * 10.).round() / 10.;
            review.rebuild();
            ui.s.again = true;
        }
        side.take_top(10.);
        ui.c.hair(side.x, side.y, side.w, 0., ui.t.line);
        let mut actions = side.take_bottom(38.);
        let cancel = ui.button(id("cancel review", 0), actions.take_left(87.), tr("Отмена", "Cancel"), None, Kind::Ghost);
        actions.take_left(7.);
        let count = review.included();
        let apply = ui.button_on(id("apply review", 0), actions, &format!("{} · {count}", tr("Применить", "Apply")), None, Kind::Primary, count > 0);
        side.take_bottom(12.);
        review.list(ui, side, &self.player);
        if close || cancel || (ui.enabled && ui.i.key(VK_ESCAPE)) {
            self.pause_at(review.before);
            ui.s.again = true;
        } else if apply || (ui.enabled && ui.i.key(VK_RETURN) && !ui.has_key_focus() && count > 0) {
            self.remember();
            let at = review.focus();
            if let Some(g) = self.effects.guides.get_mut(&review.part.path) {
                g.style = std::mem::take(&mut review.preview.guides.get_mut(&review.part.path).unwrap().style);
            }
            self.pause_at(at);
            ui.s.again = true;
        } else {
            self.review = Some(review);
        }
    }
}
impl Review {
    pub(super) fn for_part(&self, parts: &[Part]) -> bool {
        parts.get(self.index) == Some(&self.part)
    }
    pub(super) fn scene(&self) -> &Effects {
        &self.preview
    }
}
