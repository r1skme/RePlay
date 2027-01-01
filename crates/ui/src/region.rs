//! Chooses a part of a screen for a screenshot. The picture was taken before this window came up, so nothing moves and
//! a menu that was open stays in it.

mod video;
use crate::canvas::*;
use crate::ui::*;
use crate::window::{self, App, Look, Waker};
use replay_core::config::Config;
use replay_core::ipc::{self, Command, Selection, ShotMode};
use replay_core::{i18n, log, tr};
use replay_engine::shot::{self, Shot};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
pub(crate) use video::choose;
use video::{Choice, Video};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::BOOL;

/// Left, top, width and height in pixels of the picture.
type Area = (u32, u32, u32, u32);

struct Chosen {
    shot: Shot,
    mode: ShotMode,
    selection: Selection,
}

pub struct Region {
    shot: Shot,
    c: Config,
    title: String,
    waker: Waker,
    picture: Option<(Image, u32)>,
    /// Windows from the front to the back.
    windows: Vec<Area>,
    video: Option<Video>,
    from: Option<(f32, f32)>,
    done: bool,
    mode: ShotMode,
    origin: (i32, i32),
    above: bool,
    selected: Rc<RefCell<Option<Chosen>>>,
    pub result: Option<std::io::Result<Option<PathBuf>>>,
}

impl Region {
    pub fn new(shot: Shot, windows: Vec<Area>, c: Config, title: String, waker: Waker) -> Self {
        Region {
            shot,
            mode: if c.shots.annotate { ShotMode::Markup } else { ShotMode::Area },
            origin: (0, 0),
            above: false,
            selected: Rc::default(),
            c,
            title,
            waker,
            picture: None,
            windows,
            video: None,
            from: None,
            done: false,
            result: None,
        }
    }

    fn under(&self, x: f32, y: f32) -> Option<usize> {
        let (x, y) = (x.max(0.0) as u32, y.max(0.0) as u32);
        self.windows.iter().position(|w| (w.0..w.0 + w.2).contains(&x) && (w.1..w.1 + w.3).contains(&y))
    }

    fn take(&mut self, a: Area) {
        self.done = true;
        unsafe {
            // Gone at once. Saving a large picture takes a moment.
            let _ = ShowWindow(self.waker.handle(), SW_HIDE);
        }
        let Some(mut part) = self.shot.part(a) else {
            self.waker.close();
            return;
        };
        let selection = Selection { origin: self.origin, size: (self.shot.width, self.shot.height), area: a };
        if !self.waker.handle().is_invalid() && std::env::var_os("REPLAY_TEST_HIDDEN").is_none() {
            let _ = ipc::ask(&Command::Remember { selection });
        }
        if self.mode != ShotMode::Area {
            *self.selected.borrow_mut() = Some(Chosen { mode: self.mode, shot: part, selection });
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
        if ui.i.key(VK_TAB) {
            self.above = !self.above;
        }
        if let Some(video) = &self.video {
            let next = if ui.i.key(VK_LEFT) {
                Some(Choice::Step(-1))
            } else if ui.i.key(VK_RIGHT) {
                Some(Choice::Step(1))
            } else if ui.i.key(VK_F) {
                Some(Choice::Full)
            } else {
                None
            };
            if let Some(choice) = next {
                video.choose(choice);
                self.done = true;
                self.waker.close();
                return;
            }
        }
        let actions = [
            (ShotMode::Area, VK_S, tr("S  Снимок", "S  Capture")),
            (ShotMode::Markup, VK_E, tr("E  Редактор", "E  Edit")),
            (ShotMode::Pin, VK_P, tr("P  Закрепить", "P  Pin")),
            (ShotMode::Text, VK_T, tr("T  Текст", "T  Text")),
            (ShotMode::Gif, VK_G, "G  GIF"),
            (ShotMode::Scroll, VK_W, tr("W  Прокрутка", "W  Scroll")),
        ];
        let w = 754.0f32.min(all.w - 12.);
        let b = rect((all.w - w) / 2., if self.above { 20. } else { all.h - 100. }, w, 78.);
        let toolbar = self.from.is_none() && all.h > 150. && all.w > 480.;
        let f = (w - 16.) / actions.len() as f32;
        let slot = |n: usize| rect(b.x + 8. + n as f32 * f, b.y + 36., f - 2., 33.);
        for (n, (mode, key, _)) in actions.iter().enumerate() {
            if self.video.is_some() {
                break;
            }
            let t = if toolbar { ui.touch(id("choose mode", n), slot(n)) } else { Touch::default() };
            if ui.i.key(*key) || t.clicked {
                self.mode = *mode;
            }
            if t.hot {
                ui.s.pointer = Pointer::Hand;
            }
        }
        if ui.i.pressed && !(toolbar && b.has(ui.i.mouse)) {
            self.from = Some(mouse);
        }
        let mut drawn = self
            .from
            .map(|f| (f.0.min(mouse.0) as u32, f.1.min(mouse.1) as u32, (f.0 - mouse.0).abs() as u32, (f.1 - mouse.1).abs() as u32))
            .filter(|a| a.2 >= 4 || a.3 >= 4)
            .map(|(x, y, w, h)| (x.min(self.shot.width - 1), y.min(self.shot.height - 1), w.max(1), h.max(1)));
        // A click without moving takes the window.
        let index = self.under(mouse.0, mouse.1);
        if self.video.is_some()
            && let Some(a) = &mut drawn
        {
            a.2 &= !1;
            a.3 &= !1;
        }
        let a = drawn.or_else(|| index.map(|n| self.windows[n])).unwrap_or((0, 0, self.shot.width, self.shot.height));
        if ui.i.key(VK_RETURN) || (ui.i.released && self.from.is_some()) {
            if let Some(video) = &mut self.video {
                self.from = None;
                if video.select(drawn, index, (self.shot.width, self.shot.height)) {
                    self.done = true;
                    self.waker.close();
                } else {
                    ui.s.again = true;
                }
            } else {
                self.take(a);
            }
            return;
        }
        let r = rect(a.0 as f32 / scale, a.1 as f32 / scale, a.2 as f32 / scale, a.3 as f32 / scale);
        let shade = hex(0x000000).fade(0.45);
        ui.c.fill(rect(0.0, 0.0, all.w, r.y), 0.0, shade);
        ui.c.fill(rect(0.0, r.bottom(), all.w, all.h - r.bottom()), 0.0, shade);
        ui.c.fill(rect(0.0, r.y, r.x, r.h), 0.0, shade);
        ui.c.fill(rect(r.right(), r.y, all.w - r.right(), r.h), 0.0, shade);
        ui.c.stroke(rect(r.x - 0.75, r.y - 0.75, r.w + 1.5, r.h + 1.5), 0.0, 1.5, ui.t.accent);

        let text = if let Some(video) = &self.video { video.tag(drawn, index) } else { format!("{} × {}", a.2, a.3) };
        let tag_width = ui.c.measure(&text, Style::SmallStrong) + 16.0;
        let y = if r.y > 30.0 { r.y - 28.0 } else { r.y + 6.0 };
        let tag = rect(r.x.clamp(4.0, (all.w - tag_width - 4.0).max(4.0)) + if r.y > 30.0 { 0.0 } else { 6.0 }, y, tag_width, 22.0);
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
        if toolbar && self.from.is_none() {
            if let Some(video) = &self.video {
                video.help(ui, b);
                return;
            }
            let text = tr(
                "Выделите область или нажмите на окно  ·  Tab — перенести панель  ·  Esc — отмена",
                "Drag to select or click a window  ·  Tab moves the controls  ·  Esc cancels",
            );
            ui.c.fill(b, 10.0, hex(0x0B0C0D).fade(0.94));
            ui.c.text(rect(b.x + 12., b.y, w - 24., 34.), text, Style::Body, hex(0xFFFFFF), Align::Centre);
            for (n, (mode, _, label)) in actions.iter().enumerate() {
                let tag = slot(n);
                let on = *mode == self.mode;
                if on || tag.has(ui.i.mouse) {
                    ui.c.fill(tag, 6., if on { ui.t.accent } else { ui.t.raised });
                }
                ui.c.text(tag, label, Style::Strong, if on { ui.t.on_accent } else { ui.t.text }, Align::Centre);
            }
        }
    }

    fn theme(&self) -> Theme {
        DARK
    }
}

/// Windows that can be seen on this part of the desktop, with the corner of the picture as the origin.
fn windows_on(origin: (i32, i32), size: (u32, u32)) -> Vec<(Area, HWND)> {
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        let list = unsafe { &mut *(l.0 as *mut Vec<(RECT, HWND)>) };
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
                list.push((r, h));
            }
        }
        true.into()
    }
    let mut list: Vec<(RECT, HWND)> = Vec::new();
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&mut list as *mut _ as isize)) };
    list.into_iter()
        .filter_map(|(r, h)| {
            let (l, t) = ((r.left - origin.0).max(0), (r.top - origin.1).max(0));
            let (right, bottom) = ((r.right - origin.0).min(size.0 as i32), (r.bottom - origin.1).min(size.1 as i32));
            (right - l > 20 && bottom - t > 20).then(|| ((l as u32, t as u32, (right - l) as u32, (bottom - t) as u32), h))
        })
        .collect()
}

/// Choose a part of a frozen frame. The full image is dropped before the editor starts.
pub fn run(s: Shot, origin: (i32, i32), title: String, mode: ShotMode) -> Result<(), String> {
    let c = Config::load();
    i18n::set(c.lang);
    let (w, h) = (s.width, s.height);
    let list = windows_on(origin, (w, h)).into_iter().map(|(a, _)| a).collect();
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
        region.origin = origin;
        if mode != ShotMode::Area {
            region.mode = mode;
        }
        Box::new(region)
    })
    .map_err(|e| e.message())?;
    match result.take() {
        None => Ok(()),
        Some(Chosen { mode: ShotMode::Pin, shot, .. }) => crate::annotate::pin(shot),
        Some(Chosen { mode: ShotMode::Text, shot, .. }) => crate::annotate::recognize(shot, title),
        Some(Chosen { mode: ShotMode::Gif, selection, .. }) => crate::movie::run(selection, title),
        Some(Chosen { mode: ShotMode::Scroll, shot, selection }) => crate::scroll::run(shot, selection, title),
        Some(Chosen { shot, .. }) => crate::annotate::run(shot, title),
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
