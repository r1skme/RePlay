//! Keep annotations aligned with their original video when clips move,
//! change speed or lose a prefix. A layer that intentionally covered the
//! whole movie continues to do so, including an appended clip.
use super::*;

pub(super) enum Edit {
    Same,
    Remove(usize),
    Duplicate(usize),
    Move(usize, usize),
    Highlights(Vec<usize>),
}

#[derive(Clone, Copy)]
struct Link {
    old_start: f64,
    old_end: f64,
    new_start: f64,
    rate: f64,
}

fn links(before: &[Part], after: &[Part], edit: Edit) -> Vec<Link> {
    let mut indices: Vec<_> = (0..before.len()).collect();
    match edit {
        Edit::Same => {}
        Edit::Remove(i) => {
            indices.remove(i);
        }
        Edit::Duplicate(i) => {
            indices.insert(i + 1, i);
        }
        Edit::Move(i, j) => {
            indices.remove(i);
            indices.insert(j, i);
        }
        Edit::Highlights(v) => indices = v,
    }
    let mut start = 0.;
    let times: Vec<f64> = before
        .iter()
        .map(|p| {
            let at = start;
            start += p.seconds();
            at
        })
        .collect();
    let mut now = 0.;
    let mut slices = Vec::new();
    for (q, index) in after.iter().zip(indices) {
        let p = &before[index];
        let a = p.from.max(q.from);
        let b = p.to.min(q.to);
        if p.hold.is_some() && p.hold == q.hold && p.path == q.path {
            // Extending a freeze must extend the aligned cover, too.
            slices.push(Link { old_start: times[index], old_end: times[index] + p.seconds(), new_start: now, rate: q.seconds() / p.seconds() });
        } else if a < b && p.path == q.path && p.hold == q.hold {
            slices.push(Link {
                old_start: times[index] + (a - p.from) / p.speed,
                old_end: times[index] + (b - p.from) / p.speed,
                new_start: now + (a - q.from) / q.speed,
                rate: p.speed / q.speed,
            });
        }
        now += q.seconds();
    }
    slices
}

pub(super) fn ripple(before: &[Part], after: &[Part], graphics: &[Graphic], edit: Edit) -> Option<Vec<Graphic>> {
    if graphics.is_empty() || after.is_empty() {
        return Some(Vec::new());
    }
    let links = links(before, after, edit);
    let old_length = length(before);
    let duration = length(after);
    let mut adjusted = Vec::<Graphic>::new();
    for layer in graphics {
        if layer.video.is_none() && layer.path.is_empty() && layer.from <= 0.00001 && layer.to >= old_length - 0.00001 {
            adjusted.push(Graphic { from: 0., to: duration, ..layer.clone() });
            continue;
        }
        let initial = adjusted.len();
        let mut prior: Option<(f64, f64, f64)> = None;
        for link in &links {
            let a = link.old_start.max(layer.from);
            let b = link.old_end.min(layer.to);
            if b <= a {
                continue;
            }
            let from = (link.new_start + (a - link.old_start) * link.rate).max(0.);
            let to = (link.new_start + (b - link.old_start) * link.rate).min(duration);
            if to <= from {
                continue;
            }
            let motion = |a, b| layer.path.section(layer.fraction(a), layer.fraction(b));
            if adjusted.len() > initial
                && let Some(last) = adjusted.last_mut()
                && (last.to - from).abs() < 0.00001
                && let Some((start, end, rate)) = prior
                && ((layer.path.is_empty() && layer.video.is_none()) || ((end - a).abs() < 0.000001 && (rate - link.rate).abs() < 0.000001))
            {
                last.to = to;
                last.path = motion(start, b);
                prior = Some((start, b, rate));
            } else {
                prior = Some((a, b, link.rate));
                let mut segment = Graphic { from, to, path: motion(a, b), ..layer.clone() };
                if let Some(v) = &mut segment.video {
                    v.start = v.source_time(a - layer.from);
                    v.speed /= link.rate;
                    if !v.valid(to - from) {
                        return None;
                    }
                }
                adjusted.push(segment);
                if adjusted.len() > assets::MAX_LAYERS {
                    return None;
                }
            }
        }
    }
    (adjusted.len() <= assets::MAX_LAYERS).then_some(adjusted)
}

impl Editor {
    pub(super) fn ripple(&mut self, edit: Edit) {
        let Some(was) = self.past.last() else { return };
        let mapped = ripple(&was.parts, &self.parts, &was.graphics, edit);
        match mapped {
            Some(list) if self.parts.len() <= 4096 => self.graphics = list,
            _ => {
                // Reject the entire action rather than dropping privacy masks.
                self.parts = was.parts.clone();
                self.chosen = was.chosen;
                self.graphics = was.graphics.clone();
                self.warning = Some(tr("Слишком много фрагментов или слоёв. Правка отменена.", "Too many segments or layers. The edit was cancelled.").into());
            }
        }
        self.selected_layer = self.selected_layer.min(self.graphics.len().saturating_sub(1));
        self.rebuild_layers();
    }

    pub(super) fn highlights(&mut self) {
        let mut next = Vec::new();
        let mut mapping = Vec::new();
        for (i, p) in self.parts.iter().enumerate() {
            let Some(info) = self.infos.get(&p.path) else {
                continue;
            };
            if p.hold.is_some() {
                continue;
            }
            // Only visible markers. Never restore something already trimmed.
            let mut selected = Info { path: p.path.clone(), seconds: p.to, ..Default::default() };
            selected.chapters = info.chapters.iter().filter(|(t, _)| *t >= p.from && *t < p.to && *t > 0.01).cloned().collect();
            if selected.chapters.is_empty() {
                continue;
            }
            for mut q in around_markers(&selected) {
                q.from = q.from.max(p.from);
                q.speed = p.speed;
                if q.to - q.from < SHORTEST {
                    continue;
                }
                mapping.push(i);
                next.push(q);
            }
        }
        if next.is_empty() {
            return;
        }
        self.remember();
        self.parts = next;
        self.chosen = 0;
        self.ripple(Edit::Highlights(mapping));
        self.send(0.);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(path: &str, from: f64, to: f64, speed: f64) -> Part {
        Part { hold: None, path: path.into(), from, to, speed }
    }

    #[test]
    fn trims_reorder_and_duplicate_keep_masks_on_their_source() {
        let a = sample("a", 0., 5., 1.);
        let b = sample("b", 10., 20., 2.);
        let before = [a.clone(), b.clone()];
        let mut mask = Graphic::new(GraphicKind::Mask, 6., 10.);
        mask.to = 9.;
        let title = Graphic::new(GraphicKind::Title, 0., 10.);
        let logo = Graphic::new(GraphicKind::Picture, 0., 10.);
        let graphics = [title, mask, logo];
        let timed = |v: Vec<Graphic>| v.into_iter().map(|g| (g.from, g.to)).collect::<Vec<_>>();
        let trim = [sample("a", 2., 5., 1.), sample("b", 10., 20., 1.)];
        assert_eq!(timed(ripple(&before, &trim, &graphics, Edit::Same).unwrap()), [(0., 1.), (5., 11.), (0., 13.)]);
        assert_eq!(timed(ripple(&before, &before[1..], &graphics, Edit::Remove(0)).unwrap()), [(1., 4.), (0., 5.)]);
        assert_eq!(timed(ripple(&before, &[b.clone(), a.clone()], &graphics, Edit::Move(0, 1)).unwrap()), [(5., 8.), (1., 4.), (0., 10.)]);
        assert_eq!(timed(ripple(&before, &[a, b.clone(), b], &graphics, Edit::Duplicate(1)).unwrap()), [(0., 3.), (6., 9.), (11., 14.), (0., 15.)]);
    }

    #[test]
    fn trim_speed_and_duplicates_keep_moving_redactions_in_source_time() {
        let before = vec![sample("a", 0., 5., 1.), sample("a", 5., 10., 1.)];
        let mut mask = Graphic::new(GraphicKind::Mask, 0., 10.);
        mask.toggle_key(0.);
        mask.path.smooth = true;
        mask.set_pose(Keyframe { at: 1., centre: [0.87, 0.38], size: [0.3, 0.2] });
        let after = vec![sample("a", 2., 4., 0.5), sample("a", 7., 10., 2.)];
        let result = ripple(&before, &after, std::slice::from_ref(&mask), Edit::Same).unwrap();
        assert_eq!(result.len(), 2);
        for (i, start, speed) in [(0, 2., 0.5), (1, 7., 2.)] {
            let chunk = &result[i];
            for n in 0..100 {
                let t = chunk.absolute(n as f64 / 100.);
                let old = mask.pose(start + (t - chunk.from) * speed);
                let new = chunk.pose(t);
                assert!((old.centre[0] - new.centre[0]).abs() < 0.00001);
                assert!((old.size[0] - new.size[0]).abs() < 0.00001);
            }
        }
        let again = [before[0].clone(), before[1].clone(), before[1].clone()];
        let copies = ripple(&before, &again, std::slice::from_ref(&mask), Edit::Duplicate(1)).unwrap();
        assert_eq!(copies.len(), 2);
        assert_eq!(copies[1].pose(11.).centre, mask.pose(6.).centre);
    }
    #[test]
    fn splitting_then_trimming_a_crossing_layer_keeps_one_continuous_interval() {
        let before = [sample("a", 0., 5., 1.), sample("a", 5., 10., 1.)];
        let after = [sample("a", 2., 4., 1.), sample("a", 7., 10., 1.)];
        let mut cover = Graphic::new(GraphicKind::Mask, 3., 10.);
        cover.to = 9.;
        let result = ripple(&before, &after, &[cover], Edit::Same).unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!((result[0].from, result[0].to), (1., 4.));
    }
}
