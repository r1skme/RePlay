//! A floating reference image. It exists only for the lifetime of this window.
use super::*;
use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

use std::{cell::Cell, rc::Rc};

struct Pinned {
    shot: Rc<Shot>,
    scale: f32,
    opacity: f32,
    expanded: Option<f32>,
    edit: Rc<Cell<bool>>,
    waker: Waker,
    image: Option<(u32, Image)>,
}
impl App for Pinned {
    fn frame(&mut self, ui: &mut Ui) {
        if self.image.as_ref().is_none_or(|i| i.0 != ui.c.serial) {
            self.image = ui.c.load(self.shot.width, self.shot.height, &self.shot.pixels).ok().map(|i| (ui.c.serial, i));
        }
        let r = ui.c.area();
        if let Some((_, image)) = &self.image {
            ui.c.image(image, r, 0., 1.);
        }
        let mut over = false;
        let mut close = ui.i.key(VK_ESCAPE) || ui.i.right;
        let mut compact = ui.i.key(VK_SPACE) && !ui.has_key_focus();
        let mut edit = ui.i.key(VK_E);
        let mut reset = ui.i.key(VK_0);
        let mut opacity = self.opacity;
        if ui.i.inside {
            ui.c.stroke(r.inset(0.5), 0., 1., ui.t.accent);
            ui.s.pointer = Pointer::Hand;
            let full = r.w >= 244.;
            if r.w >= 108. && r.h >= 64. {
                let width = if full { 230. } else { 98. };
                let mut bar = rect((r.w - width) * 0.5, r.h - 40., width, 34.);
                over = bar.has(ui.i.mouse);
                ui.c.fill(bar, 8., ui.t.back.fade(0.94));
                bar = bar.inset(2.);
                if full {
                    let info = bar.take_left(66.);
                    let zoom = format!("{}%", (self.scale * 100.).round() as i32);
                    let alpha = format!("{}%", opacity.round() as i32);
                    if ui.button(id("pin", 1), info, &zoom, None, Kind::Ghost) {
                        reset = true;
                    }
                    ui.tip(
                        id("zoom", 1),
                        Touch { hot: info.has(ui.i.mouse), ..Default::default() },
                        info,
                        tr("Колесо — масштаб, 0 — сброс", "Wheel to zoom, 0 to reset"),
                    );
                    let info = bar.take_left(66.);
                    if ui.button(id("pin", 2), info, &alpha, Some('\u{e793}'), Kind::Ghost) {
                        opacity = if opacity > 40. { opacity - 20. } else { 100. };
                    }
                    ui.tip(
                        id("alpha", 2),
                        Touch { hot: info.has(ui.i.mouse), ..Default::default() },
                        info,
                        tr("Непрозрачность · Ctrl + колесо", "Opacity · Ctrl + wheel"),
                    );
                }
                compact |= ui.icon_button(
                    id("pin", 3),
                    bar.take_left(31.),
                    if self.expanded.is_some() { '\u{e740}' } else { '\u{e73f}' },
                    tr("Миниатюра · Пробел", "Thumbnail · Space"),
                );
                edit |= ui.icon_button(id("pin", 4), bar.take_left(31.), '\u{e70f}', tr("Редактировать · E", "Edit · E"));
                close |= ui.icon_button(id("pin", 5), bar, '\u{e711}', tr("Закрыть · Esc", "Close · Esc"));
            }
        }
        if close || (ui.i.double && !over) || edit {
            self.edit.set(edit);
            self.waker.close();
            return;
        }
        if ui.i.pressed && !over {
            self.waker.drag_pin();
        }
        let step = if ui.i.ctrl { ui.i.wheel } else { 0. } + i32::from(ui.i.key(VK_UP)) as f32 - i32::from(ui.i.key(VK_DOWN)) as f32;
        opacity = if reset { 100. } else { (opacity + step * 10.).clamp(20., 100.) };
        if opacity != self.opacity {
            self.opacity = opacity;
            self.waker.alpha_pin((opacity * 255. / 100.).round() as u8);
        }
        let wheel = if ui.i.ctrl { 0. } else { ui.i.wheel };
        let extent = self.shot.width.max(self.shot.height) as f32;
        if compact {
            self.scale = match self.expanded.take() {
                Some(value) => value,
                None => {
                    self.expanded = Some(self.scale);
                    (164. * ui.c.scale / extent).min(self.scale)
                }
            };
        } else if reset || wheel != 0. {
            self.expanded = None;
            self.scale = if reset { 1. } else { (self.scale * 1.15f32.powf(wheel)).clamp((64. / extent).min(0.5), (16384. / extent).min(32.)) };
        }
        if compact || reset || wheel != 0. {
            self.waker.size_pin((self.shot.width as f32 * self.scale).round() as u32, (self.shot.height as f32 * self.scale).round() as u32);
        }
    }
    fn theme(&self) -> Theme {
        DARK
    }
}

pub fn pin(shot: Shot) -> Result<(), String> {
    i18n::set(Config::load().lang);
    let mut p = POINT::default();
    let mut m = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        let _ = GetCursorPos(&mut p);
        let _ = GetMonitorInfoW(MonitorFromPoint(p, MONITOR_DEFAULTTOPRIMARY), &mut m);
    }
    let r = m.rcWork;
    let scale = 1f32.min((r.right - r.left).max(320) as f32 * 0.6 / shot.width as f32).min((r.bottom - r.top).max(200) as f32 * 0.6 / shot.height as f32);
    let (w, h) = ((shot.width as f32 * scale).round().max(1.) as i32, (shot.height as f32 * scale).round().max(1.) as i32);
    let x = (p.x - w / 2).max(r.left).min(r.right - w);
    let y = (p.y - h / 2).max(r.top).min(r.bottom - h);
    let look = Look { class: "RePlayPinned", title: "RePlay".into(), size: (0., 0.), smallest: (0., 0.), resizable: false, cover: Some((x, y, w, h)) };
    let edit = Rc::new(Cell::new(false));
    let shot = Rc::new(shot);
    window::run(look, |waker| Box::new(Pinned { shot: shot.clone(), scale, opacity: 100., expanded: None, edit: edit.clone(), waker, image: None }))
        .map_err(|e| e.message())?;
    if edit.get() {
        let source = Rc::into_inner(shot).ok_or_else(|| tr("Снимок всё ещё занят", "Image still in use").to_owned())?;
        super::run(source, tr("Снимок", "Screenshot").into())?;
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn use_original_when_opening_a_translucent_thumbnail() {
    let mut stage = window::Stage::new((700., 300.), 1.).unwrap();
    stage.bare = true;
    let shot = Rc::new(Shot { width: 700, height: 300, pixels: vec![235; 700 * 300 * 4] });
    let edit = Rc::new(Cell::new(false));
    let mut p = Pinned { shot: shot.clone(), scale: 1., opacity: 100., expanded: None, edit: edit.clone(), waker: Waker::NONE, image: None };
    stage.point(&mut p, 90., 120.);
    stage.input.ctrl = true;
    stage.input.wheel = -5.;
    stage.frame(&mut p);
    stage.input.ctrl = false;
    assert_eq!((p.opacity, p.scale), (50., 1.));
    stage.key(&mut p, VK_SPACE, false);
    assert_eq!(p.scale, 164. / 700.);
    stage.key(&mut p, VK_SPACE, false);
    assert_eq!(p.scale, 1.);
    stage.input.wheel = -2.;
    stage.frame(&mut p);
    assert!(p.scale < 1.);
    stage.key(&mut p, VK_E, false);
    assert!(edit.get());
    drop(p);
    let source = Rc::into_inner(shot).unwrap();
    assert_eq!((source.width, source.height), (700, 300));
    assert!(source.pixels.iter().all(|p| *p == 235));
}
