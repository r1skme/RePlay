//! Interaction for layer keyframes. After adding the first point, moving the
//! layer in the preview at another time creates the next one.
use super::*;

impl Graphic {
    fn key_at(&self, time: f64) -> Option<usize> {
        self.path.near(self.fraction(time), 0.0004 / (self.to - self.from).max(0.001))
    }
    pub(super) fn toggle_key(&mut self, time: f64) -> bool {
        let key = self.pose(time);
        if let Some(i) = self.key_at(time) {
            self.path.remove(i);
            if self.path.is_empty() {
                self.centre = key.centre;
                self.size = key.size;
            }
            true
        } else {
            self.path.put(key, 0.0004 / (self.to - self.from).max(0.001))
        }
    }
    pub(super) fn limit_at(&self, time: f64) -> bool {
        self.path.keys().len() >= replay_av::motion::MAX_KEYS && self.key_at(time).is_none()
    }

    pub(super) fn key_controls(&mut self, ui: &mut Ui, mut r: Rect, time: f64, player: &Player) {
        let inside = time >= self.from && time < self.to;
        if !inside {
            if ui.button(id("show object", 0), r, tr("К началу слоя", "Go to layer"), None, Kind::Plain) {
                player.tell(Cmd::Play(false));
                player.seek(self.from);
            }
            return;
        }
        let empty = self.path.is_empty();
        let remove = self.key_at(time).is_some();
        let limited = self.limit_at(time);
        let label = if empty {
            tr("Задать движение · V", "Set motion · V")
        } else if limited {
            tr("До 256 точек", "256 point limit")
        } else if remove {
            tr("Снять точку", "Remove key")
        } else {
            tr("Точка · V", "Add key · V")
        };
        if !empty {
            let menu = id("path style", 0);
            let options = r.take_right(32.);
            if ui.icon_button(menu, options, '\u{e712}', tr("Движение и сброс", "Motion and reset")) {
                ui.open_menu(
                    menu,
                    options,
                    vec![
                        tr("Равномерно", "Linear").into(),
                        tr("Плавно", "Ease in and out").into(),
                        tr("Оставить на этом месте", "Hold here and clear motion").into(),
                    ],
                    usize::from(self.path.smooth),
                );
            }
            if let Some(n) = ui.chosen(menu) {
                if n == 2 {
                    let key = self.pose(time);
                    self.path = Default::default();
                    self.set_pose(key);
                } else {
                    self.path.smooth = n == 1;
                }
            }
            let previous = ui.icon_button(id("prev point", 0), r.take_left(31.), '\u{e76b}', tr("Предыдущая точка", "Previous key"));
            let next = ui.icon_button(id("next point", 0), r.take_right(31.), '\u{e76c}', tr("Следующая точка", "Next key"));
            if previous || next {
                let mut times = self.path.visible().map(|k| self.absolute(k.at));
                let t = if next {
                    times.find(|t| *t > time + 0.0004).unwrap_or(self.to - 0.0001)
                } else {
                    times.rfind(|t| *t < time - 0.0004).unwrap_or(self.from)
                };
                player.tell(Cmd::Play(false));
                player.seek(t.clamp(self.from, (self.to - 0.0001).max(self.from)));
            }
        }
        if ui.button_on(id("motion key", 0), r, label, None, Kind::Plain, !limited) {
            player.tell(Cmd::Play(false));
            self.toggle_key(time);
        }
        let x = r.x + 13.;
        let y = r.middle().1;
        if r.w > ui.c.measure(label, Style::Strong) + 44. {
            ui.c.shape(&[(x - 5., y), (x, y - 6.), (x + 5., y), (x, y + 6.)], if remove { ui.t.accent } else { ui.t.muted });
        }
    }
}

pub(super) fn limit() -> &'static str {
    tr("До 256 точек на слой. Удалите ненужную точку или разделите движение.", "Up to 256 keys per layer. Remove a key or split the motion.")
}
