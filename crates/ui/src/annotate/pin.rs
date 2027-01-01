//! A floating reference image. It exists only for the lifetime of this window.
use super::*;
use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

struct Pinned {
    shot: Shot,
    scale: f32,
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
        if ui.i.inside {
            ui.c.stroke(r.inset(0.5), 0., 1., ui.t.accent);
            ui.s.pointer = Pointer::Hand;
            if r.w > 275. && r.h > 110. {
                let help = rect(6., r.h - 30., r.w - 12., 24.);
                ui.c.fill(help, 5., hex(0).fade(0.76));
                ui.c.text(help, tr("Колесо — масштаб  ·  Esc — закрыть", "Scroll to zoom  ·  Esc to close"), Style::SmallStrong, hex(0xffffff), Align::Centre);
            }
        }
        if ui.i.key(VK_ESCAPE) || ui.i.right || ui.i.double {
            self.waker.close();
        } else if ui.i.pressed {
            self.waker.drag_pin();
        } else if ui.i.wheel != 0. || ui.i.key(VK_0) {
            let max = 8192. / self.shot.width.max(self.shot.height) as f32;
            self.scale = if ui.i.key(VK_0) { 1. } else { self.scale * 1.15f32.powf(ui.i.wheel) }.clamp(0.05, max.min(16.));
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
    window::run(look, move |waker| Box::new(Pinned { shot, scale, waker, image: None })).map_err(|e| e.message())
}
