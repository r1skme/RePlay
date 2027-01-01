//! Direct manipulation of graphic layers, in normalized output coordinates.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct Placement {
    index: usize,
    time: f64,
    bounds: [f32; 4],
    size: [f32; 2],
    handle: Option<usize>,
}

impl Placement {
    fn update(&self, g: &mut Graphic, d: [f32; 2], units: [f32; 2], snap: bool) -> [bool; 2] {
        let [x, y, w, h] = self.bounds;
        let mut centre = [x + 0.5 * w, y + 0.5 * h];
        let mut guides = [false; 2];
        let mut key = g.pose(self.time);
        if let Some(corner) = self.handle {
            let sign = [if corner & 1 == 0 { -1. } else { 1. }, if corner & 2 == 0 { -1. } else { 1. }];
            let anchor = [centre[0] - sign[0] * w / 2., centre[1] - sign[1] * h / 2.];
            let mut size = [w, h];
            let mut limit = [0.; 2];
            for i in 0..2 {
                limit[i] = if sign[i] > 0. { 1. - anchor[i] } else { anchor[i] };
                size[i] = (size[i] + d[i] * sign[i]).max(0.02).min(limit[i]);
            }
            if matches!(g.kind, GraphicKind::Title | GraphicKind::Picture) {
                let k = (size[0] * w + size[1] * h) / (w * w + h * h).max(1e-7);
                let max_height = if g.kind == GraphicKind::Title { 0.36 } else { 1. };
                let k = k.max(0.02 / self.size[1]).min(max_height / self.size[1]).min(limit[0] / w).min(limit[1] / h).min(0.96 / w);
                size = [w * k, h * k];
                key.size[1] = (self.size[1] * k).clamp(0.02, max_height);
            } else {
                key.size = size;
            }
            for i in 0..2 {
                centre[i] = anchor[i] + sign[i] * size[i] * 0.5;
            }
        } else {
            for i in 0..2 {
                let edge = [w, h][i] * 0.5;
                centre[i] = (centre[i] + d[i]).clamp(edge, 1. - edge);
                if snap && (centre[i] - 0.5).abs() * units[i] <= 5. {
                    guides[i] = true;
                    centre[i] = 0.5;
                }
            }
        }
        key.centre = centre;
        g.set_pose(key);
        guides
    }
}

impl Editor {
    pub(super) fn place_layer(&mut self, ui: &mut Ui, b: Rect, time: f64) -> bool {
        let mut grab = None;
        let mut hot = false;
        for (n, l) in self.effects.layers.iter().enumerate().rev() {
            if time < l.from || time >= l.to {
                continue;
            }
            let [x, y, w, h] = l.placement(time);
            let r = rect(b.x + x * b.w, b.y + y * b.h, w * b.w, h * b.h);
            let on = n == self.selected_layer;
            if on || (!hot && r.has(ui.i.mouse) && ui.i.inside) {
                ui.c.stroke(r.inset(-1.), 3., 1.5, ui.t.accent);
            }
            if on {
                for j in 0..4 {
                    let x = if j & 1 == 0 { r.x } else { r.right() };
                    let y = if j & 2 == 0 { r.y } else { r.bottom() };
                    let handle = ui.touch(id("layer corner", n * 4 + j), rect(x - 6., y - 6., 12., 12.));
                    if handle.hot || handle.held {
                        hot = true;
                        ui.s.pointer = if j == 0 || j == 3 { Pointer::Diagonal } else { Pointer::Opposite };
                    }
                    ui.c.fill(rect(x - 4., y - 4., 8., 8.), 2., ui.t.accent);
                    ui.c.fill(rect(x - 2., y - 2., 4., 4.), 1., ui.t.on_accent);
                    if handle.pressed {
                        grab = Some((n, Some(j), l.placement(time)));
                    }
                }
            }
            if !hot {
                let hit = ui.touch(id("edit layer", n), r);
                if hit.hot || hit.held {
                    ui.s.pointer = Pointer::Move;
                    hot = true;
                }
                if hit.pressed {
                    grab = Some((n, None, l.placement(time)));
                }
            }
        }
        if let Some((index, handle, bounds)) = grab {
            self.pause();
            if self.graphics[index].limit_at(time) {
                self.warning = Some(keyframes::limit().into());
                ui.s.again = true;
                return true;
            }
            self.gesture = Some(self.snapshot());
            self.selected_layer = index;
            self.moving_layer = Some(Placement { index, handle, bounds, time, size: self.graphics[index].pose(time).size });
            ui.s.again = true;
        }
        let Some(placement) = self.moving_layer else {
            return hot;
        };
        if ui.i.down {
            let (dx, dy) = ui.dragged();
            if let Some(g) = self.graphics.get_mut(placement.index)
                && (dx.abs() >= 0.5 || dy.abs() >= 0.5)
            {
                let guides = placement.update(g, [dx / b.w.max(1.), dy / b.h.max(1.)], [b.w, b.h], !ui.i.shift);
                if guides[0] {
                    ui.c.hair(b.x + b.w / 2., b.y, 0., b.h, ui.t.accent);
                }
                if guides[1] {
                    ui.c.hair(b.x, b.y + b.h / 2., b.w, 0., ui.t.accent);
                }
                self.rebuild_layers();
                ui.s.again = true;
            }
        } else {
            self.moving_layer = None;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resize_from_each_corner_and_snap_moves() {
        let bounds = [0.3, 0.4, 0.4, 0.2];
        let mut g = Graphic::new(GraphicKind::Mask, 0., 2.);
        for j in 0..4 {
            let placement = Placement { index: 0, time: 0., bounds, size: [0.4, 0.2], handle: Some(j) };
            let dx = if j & 1 == 0 { -0.1 } else { 0.1 };
            let dy = if j & 2 == 0 { -0.1 } else { 0.1 };
            placement.update(&mut g, [dx, dy], [1000., 500.], true);
            assert!((g.size[0] - 0.5).abs() < 0.0001 && (g.size[1] - 0.3).abs() < 0.0001);
            assert!((g.centre[0] - 0.5 - dx / 2.).abs() < 0.0001);
            assert!((g.centre[1] - 0.5 - dy / 2.).abs() < 0.0001);
        }
        let placement = Placement { index: 0, time: 0., bounds, size: [0.4, 0.2], handle: None };
        assert_eq!(placement.update(&mut g, [0.003, 0.1], [1000., 500.], true), [true, false]);
        assert_eq!(g.centre, [0.5, 0.6]);
        assert_eq!(placement.update(&mut g, [0.003, 0.1], [1000., 500.], false), [false, false]);
        assert!(g.centre[0] > 0.5);
    }
}
