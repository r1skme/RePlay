//! Chooses a part of a screen for a screenshot. The picture was taken before this window came up, so nothing moves and
//! a menu that was open stays in it.

use crate::canvas::*;
use crate::ui::*;
use crate::window::{self, App, Look, Waker};
use replay_core::config::Config;
use replay_core::ipc::{self, Command};
use replay_core::{i18n, log, tr};
use replay_engine::shot::{self, Shot};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::BOOL;

/// Left, top, width and height in pixels of the picture.
type Area = (u32, u32, u32, u32);

pub struct Region {
    shot: Shot,
    c: Config,
    title: String,
    waker: Waker,
    picture: Option<(Image, u32)>,
    /// Windows from the front to the back.
    windows: Vec<Area>,
    from: Option<(f32, f32)>,
    done: bool,
    mode: usize,
    selected: Rc<RefCell<Option<(usize, Shot)>>>,
    pub result: Option<std::io::Result<Option<PathBuf>>>,
}

impl Region {
    pub fn new(shot: Shot, windows: Vec<Area>, c: Config, title: String, waker: Waker) -> Self {
        Region {
            shot,
            mode: usize::from(c.shots.annotate),
            selected: Rc::default(),
            c,
            title,
            waker,
            picture: None,
            windows,
            from: None,
            done: false,
            result: None,
        }
    }

    /// The window under the mouse, or the whole screen.
    fn under(&self, x: f32, y: f32) -> Area {
        let (x, y) = (x.max(0.0) as u32, y.max(0.0) as u32);
        self.windows.iter().copied().find(|w| (w.0..w.0 + w.2).contains(&x) && (w.1..w.1 + w.3).contains(&y)).unwrap_or((
            0,
            0,
            self.shot.width,
            self.shot.height,
        ))
    }

    fn take(&mut self, a: Area) {
        self.done = true;
        unsafe {
            // Gone at once. Saving a large picture takes a moment.
            let _ = ShowWindow(self.waker.handle(), SW_HIDE);
        }
        let mut part = crop(&self.shot, a);
        if self.mode != 0 {
            *self.selected.borrow_mut() = Some((self.mode, part));
            self.waker.close();
            return;
        }
        let kept = shot::keep(&mut part, &self.c, &self.title);
        if self.waker.handle().0 as isize != 0 {
            let c = match &kept {
                Ok(path) => Command::Taken { path: path.clone(), copied: self.c.shots.clipboard },
                Err(e) => Command::Tell { title: tr("Скриншот не получился", "No screenshot").into(), text: e.to_string(), bad: true },
            };
            if let Err(e) = ipc::ask(&c) {
                log!("The recorder was not told about a screenshot: {e}");
            }
        }
        self.result = Some(kept);
        self.waker.close();
    }
}

fn crop(s: &Shot, (x, y, w, h): Area) -> Shot {
    let mut pixels = Vec::with_capacity(w as usize * h as usize * 4);
    for row in y..y + h {
        let at = (row * s.width + x) as usize * 4;
        pixels.extend_from_slice(&s.pixels[at..at + w as usize * 4]);
    }
    Shot { width: w, height: h, pixels }
}

impl App for Region {
    fn frame(&mut self, ui: &mut Ui) {
        if self.done {
            return;
        }
        let scale = ui.c.scale;
        if self.picture.as_ref().is_none_or(|p| p.1 != ui.c.serial) {
            self.picture = ui.c.load(self.shot.width, self.shot.height, &self.shot.pixels).ok().map(|i| (i, ui.c.serial));
        }
        let all = rect(0.0, 0.0, self.shot.width as f32 / scale, self.shot.height as f32 / scale);
        if let Some((i, _)) = &self.picture {
            ui.c.image(i, all, 0.0, 1.0);
        }
        ui.s.pointer = Pointer::Cross;
        if ui.i.key(VK_ESCAPE) || ui.i.right {
            self.done = true;
            self.waker.close();
            return;
        }
        // Whole pixels, as they will be in the file.
        let most = (self.shot.width as f32, self.shot.height as f32);
        let mouse = ((ui.i.mouse.0 * scale).round().clamp(0.0, most.0), (ui.i.mouse.1 * scale).round().clamp(0.0, most.1));
        if ui.i.key(VK_E) {
            self.mode = if self.mode == 1 { 0 } else { 1 };
        }
        if ui.i.key(VK_P) {
            self.mode = if self.mode == 2 { 0 } else { 2 };
        }
        if ui.i.key(VK_S) {
            self.mode = 0;
        }
        if ui.i.key(VK_T) {
            self.mode = 3;
        }
        if ui.i.pressed {
            self.from = Some(mouse);
        }
        let drawn = self
            .from
            .map(|f| (f.0.min(mouse.0) as u32, f.1.min(mouse.1) as u32, (f.0 - mouse.0).abs() as u32, (f.1 - mouse.1).abs() as u32))
            .filter(|a| a.2 >= 4 && a.3 >= 4);
        // A click without moving takes the window.
        let a = drawn.unwrap_or_else(|| self.under(mouse.0, mouse.1));
        if ui.i.key(VK_RETURN) || (ui.i.released && self.from.is_some()) {
            self.take(a);
            return;
        }
        let r = rect(a.0 as f32 / scale, a.1 as f32 / scale, a.2 as f32 / scale, a.3 as f32 / scale);
        let shade = hex(0x000000).fade(0.45);
        ui.c.fill(rect(0.0, 0.0, all.w, r.y), 0.0, shade);
        ui.c.fill(rect(0.0, r.bottom(), all.w, all.h - r.bottom()), 0.0, shade);
        ui.c.fill(rect(0.0, r.y, r.x, r.h), 0.0, shade);
        ui.c.fill(rect(r.right(), r.y, all.w - r.right(), r.h), 0.0, shade);
        ui.c.stroke(rect(r.x - 0.75, r.y - 0.75, r.w + 1.5, r.h + 1.5), 0.0, 1.5, ui.t.accent);

        let text = format!("{} × {}", a.2, a.3);
        let w = ui.c.measure(&text, Style::SmallStrong) + 16.0;
        let y = if r.y > 30.0 { r.y - 28.0 } else { r.y + 6.0 };
        let tag = rect(r.x.clamp(4.0, (all.w - w - 4.0).max(4.0)) + if r.y > 30.0 { 0.0 } else { 6.0 }, y, w, 22.0);
        ui.c.fill(tag, 4.0, hex(0x0B0C0D).fade(0.85));
        ui.c.text(tag, &text, Style::SmallStrong, hex(0xFFFFFF), Align::Centre);
        if all.w > 520.0 && all.h > 310.0 {
            let px = (mouse.0 as u32).min(self.shot.width - 1);
            let py = (mouse.1 as u32).min(self.shot.height - 1);
            let i = ((py * self.shot.width + px) * 4) as usize;
            let [b, g, r, _] = self.shot.pixels[i..i + 4] else { unreachable!() };
            let at = ui.i.mouse;
            let x = if at.0 + 152.0 > all.w { at.0 - 150.0 } else { at.0 + 24.0 };
            let y = if at.1 + 176.0 > all.h { at.1 - 174.0 } else { at.1 + 24.0 };
            let zoom = rect(x, y, 121.0, 121.0);
            ui.c.fill(rect(x - 3., y - 3., 127., 151.), 6., DARK.back);
            ui.c.clip(zoom);
            if let Some((image, _)) = &self.picture {
                ui.c.nearest(image, rect(px as f32 - 5., py as f32 - 5., 11., 11.), zoom);
            }
            ui.c.unclip();
            ui.c.stroke(zoom.inset(55.), 0., 3., hex(0));
            ui.c.stroke(zoom.inset(55.), 0., 1., hex(0xffffff));
            ui.c.text(rect(x, y + 121., 121., 26.), &format!("#{r:02X}{g:02X}{b:02X}"), Style::SmallStrong, DARK.text, Align::Centre);
        }
        if self.from.is_none() && all.h > 150.0 {
            let text = tr("Выделите область  ·  Щелчок — окно  ·  Esc — отмена", "Drag to select  ·  Click a window  ·  Esc to cancel");
            let w = 564.0f32.min(all.w - 12.0);
            let b = rect((all.w - w) / 2., if ui.i.mouse.1 > all.h - 118. { 20. } else { all.h - 100. }, w, 78.);
            ui.c.fill(b, 10.0, hex(0x0B0C0D).fade(0.94));
            ui.c.text(rect(b.x, b.y, w, 34.), text, Style::Body, hex(0xFFFFFF), Align::Centre);
            let actions = [tr("S  Снимок", "S  Capture"), tr("E  Редактор", "E  Edit"), tr("P  Закрепить", "P  Pin"), tr("T  Текст", "T  Text")];
            for (n, t) in actions.iter().enumerate() {
                let f = (w - 16.) / 4.;
                let tag = rect(b.x + 8. + n as f32 * f, b.y + 36., f - 2., 33.);
                if self.mode == n {
                    ui.c.fill(tag, 6., ui.t.accent);
                }
                ui.c.text(tag, t, Style::Strong, if self.mode == n { ui.t.on_accent } else { ui.t.text }, Align::Centre);
            }
        }
    }

    fn theme(&self) -> Theme {
        DARK
    }
}

/// Windows that can be seen on this part of the desktop, with the corner of the picture as the origin.
fn windows_on(origin: (i32, i32), size: (u32, u32)) -> Vec<Area> {
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        let list = unsafe { &mut *(l.0 as *mut Vec<RECT>) };
        unsafe {
            if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() {
                return true.into();
            }
            let mut cloaked = 0u32;
            let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut u32 as _, 4);
            let through = GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT.0 != 0;
            let mut r = RECT::default();
            // Without the invisible border that Windows draws shadows in.
            if cloaked == 0 && !through && DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut RECT as _, size_of::<RECT>() as u32).is_ok() {
                list.push(r);
            }
        }
        true.into()
    }
    let mut list: Vec<RECT> = Vec::new();
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&mut list as *mut _ as isize)) };
    list.into_iter()
        .filter_map(|r| {
            let (l, t) = ((r.left - origin.0).max(0), (r.top - origin.1).max(0));
            let (right, bottom) = ((r.right - origin.0).min(size.0 as i32), (r.bottom - origin.1).min(size.1 as i32));
            (right - l > 20 && bottom - t > 20).then(|| (l as u32, t as u32, (right - l) as u32, (bottom - t) as u32))
        })
        .collect()
}

/// Choose a part of a frozen frame. The full image is dropped before the editor starts.
pub fn run(s: Shot, origin: (i32, i32), title: String) -> Result<(), String> {
    let c = Config::load();
    i18n::set(c.lang);
    let (w, h) = (s.width, s.height);
    let list = windows_on(origin, (w, h));
    let look = Look {
        class: "RePlayRegion",
        title: "RePlay".into(),
        size: (0.0, 0.0),
        smallest: (0.0, 0.0),
        resizable: false,
        cover: Some((origin.0, origin.1, w as i32, h as i32)),
    };
    let result = Rc::new(RefCell::new(None));
    let selected = result.clone();
    let label = title.clone();
    window::run(look, move |waker| {
        let mut region = Region::new(s, list, c, label, waker);
        region.selected = selected;
        Box::new(region)
    })
    .map_err(|e| e.message())?;
    match result.take() {
        None => Ok(()),
        Some((2, shot)) => crate::annotate::pin(shot),
        Some((3, shot)) => crate::annotate::recognize(shot, title),
        Some((_, shot)) => crate::annotate::run(shot, title),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window::Stage;

    #[test]
    fn a_part_and_a_window_are_taken() {
        let home = std::env::temp_dir().join(format!("replay-region-{}", std::process::id()));
        let mut c = Config::default();
        c.output.folder = home.clone();
        c.shots.clipboard = false;
        // Every pixel knows where it is.
        let pixels: Vec<u8> = (0..300u32).flat_map(|y| (0..400u32).flat_map(move |x| [(x / 2) as u8, (y / 2) as u8, 90, 255])).collect();
        let make = || {
            Region::new(
                Shot { width: 400, height: 300, pixels: pixels.clone() },
                vec![(20, 30, 100, 80), (0, 0, 400, 200)],
                c.clone(),
                "Test".into(),
                Waker::NONE,
            )
        };
        let size = |r: &mut Region| {
            let path = r.result.take().unwrap().unwrap().unwrap();
            let (w, h, pixels) = replay_engine::picture::load(&path).unwrap();
            (w, h, pixels[0], pixels[1])
        };
        let mut stage = Stage::new((400.0, 300.0), 1.0).unwrap();
        stage.bare = true;
        let mut r = make();
        stage.press(&mut r, 100.0, 60.0);
        stage.input.mouse = (300.0, 210.0);
        stage.frame(&mut r);
        stage.release(&mut r);
        assert_eq!(size(&mut r), (200, 150, 50, 30));
        let mut r = make();
        stage.click(&mut r, 50.0, 60.0);
        assert_eq!(size(&mut r), (100, 80, 10, 15));
        let mut r = make();
        stage.click(&mut r, 10.0, 290.0);
        assert_eq!(size(&mut r), (400, 300, 0, 0));
        let mut r = make();
        stage.key(&mut r, VK_ESCAPE, false);
        assert!(r.done && r.result.is_none());
        std::fs::remove_dir_all(home).unwrap();
    }
}
