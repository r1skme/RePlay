//! Insert a held source timestamp as an ordinary, editable timeline part.
//! The main picture and its guide stop. Independent narration and music
//! keep playing on their own timeline. No temporary still file is needed.
use super::*;

const DEFAULT_SECONDS: f64 = 2.;
const EPS: f64 = 0.000001;

/// Keep an animated cover on precisely the same pixels, including while
/// the playhead is held. Cutting the path into sections preserves the
/// curvature of both ends. A new key alone would change their easing.
fn pause_layers(layers: &[Graphic], at: f64, span: f64, at_end: bool) -> Option<Vec<Graphic>> {
    let mut output = Vec::new();
    for g in layers {
        if g.to < at - EPS || (!at_end && g.to <= at) {
            output.push(g.clone());
        } else if g.from > at {
            output.push(Graphic { from: g.from + span, to: g.to + span, ..g.clone() });
        } else if g.path.is_empty() && g.video.is_none() {
            output.push(Graphic { to: g.to + span, ..g.clone() });
        } else {
            let k = g.pose(at.min(g.to));
            let source = g.video.as_ref().map(|v| v.source_time(at - g.from));
            if g.from + EPS < at {
                let left = Graphic { to: at, path: g.path.section(0., k.at), ..g.clone() };
                output.push(left);
            }
            let mut held = Graphic {
                from: at,
                to: at + span,
                centre: k.centre,
                size: k.size,
                path: Default::default(),
                animation: Some(replay_av::effects::Animation::Still),
                ..g.clone()
            };
            if let (Some(v), Some(t)) = (&mut held.video, source) {
                v.start = t;
                v.speed = 0.;
            }
            output.push(held);
            if g.to - at > EPS {
                let mut right = Graphic { from: at + span, to: g.to + span, path: g.path.section(k.at, 1.), ..g.clone() };
                if let (Some(v), Some(t)) = (&mut right.video, source) {
                    v.start = t;
                }
                output.push(right);
            }
        }
    }
    if output.len() > assets::MAX_LAYERS || output.iter().any(|g| !g.path.valid() || g.video.as_ref().is_some_and(|v| !v.valid(g.to - g.from))) {
        return None;
    }
    Some(output)
}

impl Editor {
    pub(super) fn freeze(&mut self, time: f64) {
        let Some((n, t)) = locate(&self.parts, time) else { return };
        let p = self.parts[n].clone();
        self.pause();
        if p.hold.is_some() {
            self.chosen = n;
            self.panel = Panel::Clip;
            return;
        }
        let before = length(&self.parts[..n]);
        let rate = self.infos[&p.path].rate().clamp(1., 1000.);
        // Do not insert a fractional sliver right at a boundary.
        let limit = (0.5 / rate).min((p.to - p.from) / 3.);
        let split = if t - p.from < limit {
            p.from
        } else if p.to - t < limit {
            p.to
        } else {
            t
        };
        let held = split.min((p.to - 0.00051).max(p.from)).max(p.from);
        let at = before + (split - p.from) / p.speed;
        let mut insert = Vec::with_capacity(3);
        if split > p.from {
            insert.push(Part { to: split, ..p.clone() });
        }
        let chosen = n + insert.len();
        insert.push(Part { hold: Some(held), from: 0., to: DEFAULT_SECONDS, speed: 1., path: p.path.clone() });
        if split < p.to {
            insert.push(Part { from: split, ..p });
        }
        if self.parts.len() - 1 + insert.len() > 4096 {
            self.warning = Some(tr("Достигнут предел в 4096 фрагментов.", "Reached 4096 segments.").into());
            return;
        }
        let Some(layers) = pause_layers(&self.graphics, at, DEFAULT_SECONDS, (at - length(&self.parts)).abs() < EPS) else {
            self.warning =
                Some(tr("Для стоп-кадра нужно меньше слоёв или точек движения.", "Reduce layers or motion keys before inserting a freeze frame.").into());
            return;
        };
        self.remember();
        self.parts.splice(n..=n, insert);
        self.graphics = layers;
        self.chosen = chosen;
        self.selected_cue = None;
        self.panel = Panel::Clip;
        self.rebuild_layers();
        self.send(at + DEFAULT_SECONDS / 2.);
    }

    pub(super) fn change_hold(&mut self, n: usize, seconds: f64) {
        if !self.parts.get(n).is_some_and(|p| p.hold.is_some()) {
            return;
        }
        let seconds = seconds.clamp(0.05, 600.);
        if (self.parts[n].seconds() - seconds).abs() < EPS {
            return;
        }
        let start = length(&self.parts[..n]);
        self.remember();
        self.parts[n].from = 0.;
        self.parts[n].to = seconds;
        self.chosen = n;
        self.ripple(Edit::Same);
        self.send(start + seconds / 2.);
    }

    pub(super) fn hold_menu(&mut self, ui: &mut Ui, slot: Rect, n: usize) {
        self.hold_menu_with_id(ui, slot, n, id("freeze time", n));
    }
    pub(super) fn hold_menu_with_id(&mut self, ui: &mut Ui, slot: Rect, n: usize, menu: Id) {
        let mut options = vec![0.25, 0.5, 1., 1.5, 2., 3., 4., 5., 10., 15., 30., 60.];
        let current = self.parts[n].seconds();
        if !options.contains(&current) {
            options.push(current);
            options.sort_by(f64::total_cmp);
        }
        let selected = options.iter().position(|v| *v == current).unwrap_or(0);
        let labels: Vec<_> = options
            .iter()
            .map(|v| {
                let text = format!("{v:.2}");
                let text = text.trim_end_matches('0').trim_end_matches('.');
                if i18n::is_russian() { format!("{} с", text.replace('.', ",")) } else { format!("{text} s") }
            })
            .collect();
        if let Some(i) = ui.dropdown(menu, slot, &labels, selected)
            && let Some(&seconds) = options.get(i)
        {
            self.change_hold(n, seconds);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn moving_cover_still_has_the_same_curve_on_either_side() {
        let mut mask = Graphic::new(GraphicKind::Mask, 0., 10.);
        mask.path.smooth = true;
        for (at, x) in [(0., 0.1), (0.55, 0.8), (1., 0.65)] {
            mask.path.put(Keyframe { at, centre: [x, 0.5], size: [0.15, 0.1] }, 0.);
        }
        let mut title = Graphic::new(GraphicKind::Title, 2., 10.);
        title.to = 5.;
        let mut later = title.clone();
        (later.from, later.to) = (6., 7.);
        let layers = pause_layers(&[mask.clone(), title, later], 3., 2., false).unwrap();
        assert_eq!(layers.len(), 5);
        for i in 0..1200 {
            let t = i as f64 / 100.;
            let original = if t < 3. {
                t
            } else if t < 5. {
                3.
            } else {
                t - 2.
            };
            let active = layers[..3].iter().find(|g| (g.from..g.to).contains(&t)).unwrap();
            assert!((active.pose(t).centre[0] - mask.pose(original).centre[0]).abs() < 0.0001);
        }
        assert_eq!((layers[3].from, layers[3].to), (2., 7.));
        assert_eq!((layers[4].from, layers[4].to), (8., 9.));
        let tail = pause_layers(std::slice::from_ref(&mask), 10., 2., true).unwrap();
        assert_eq!(tail.len(), 2);
        assert_eq!((tail[1].from, tail[1].to), (10., 12.));
        assert_eq!(tail[1].centre, mask.pose(10.).centre);
        assert!(pause_layers(&vec![mask; assets::MAX_LAYERS], 3., 2., false).is_none());
    }
}
