//! Reuses the frozen selector for recording. The only values it can
//! return are a device-relative area, a single live window, or a display.
use super::*;
use replay_core::config::{Crop, Target, WindowId};
use replay_engine::{
    capture::{Wanted, window as win},
    gpu,
};
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint};

#[derive(Default, Debug, PartialEq)]
pub(super) enum Choice {
    #[default]
    Cancel,
    Full,
    Step(isize),
    Window(WindowId),
    Crop(Crop),
}

pub(super) struct Video {
    /// Keep every visible surface in z order. A click on a blocked surface
    /// should never resolve to the app behind it.
    windows: Vec<Option<WindowId>>,
    out: Rc<RefCell<Choice>>,
    warning: Option<&'static str>,
    displays: usize,
}

impl Video {
    pub(super) fn choose(&self, choice: Choice) {
        *self.out.borrow_mut() = choice;
    }
    fn window(&self, n: Option<usize>) -> Option<WindowId> {
        self.windows.get(n?).copied().flatten()
    }
    pub(super) fn select(&mut self, a: Option<Area>, index: Option<usize>, size: (u32, u32)) -> bool {
        if let Some(a) = a {
            if let Some(crop) = Crop::select(size, a) {
                self.choose(Choice::Crop(crop));
                return true;
            }
            self.warning = Some(tr("Выделите область не меньше 32 × 32 пикселей", "Select an area at least 32 × 32 pixels in size"));
            return false;
        }
        if let Some(key) = self.window(index) {
            self.choose(Choice::Window(key));
            return true;
        }
        self.warning = Some(tr("Окно недоступно. Выделите область мышью.", "This window is unavailable. Drag to select an area."));
        false
    }

    pub(super) fn tag(&self, a: Option<Area>, index: Option<usize>) -> String {
        if let Some((_, _, w, h)) = a {
            if w < 32 || h < 32 {
                return tr("Минимум 32 × 32", "Minimum 32 × 32").into();
            }
            return format!("{w} × {h}");
        }
        if self.window(index).is_some() {
            tr("Только это окно", "Only this window").into()
        } else {
            tr("Выделите область", "Drag to select").into()
        }
    }
    pub(super) fn help(&self, ui: &mut Ui, b: Rect) {
        let short = b.w < 580.;
        let subtitle = if self.displays > 1 {
            if short {
                tr("← → Экран   ·   Tab Панель   ·   Esc Отмена", "← → Screen   ·   Tab Controls   ·   Esc Cancel")
            } else {
                tr(
                    "← → Сменить экран      F Весь экран      Tab Перенести панель      Esc Отмена",
                    "← → Change display      F Full screen      Tab Move controls      Esc Cancel",
                )
            }
        } else {
            tr("F Весь экран      Tab Перенести панель      Esc Отмена", "F Full screen      Tab Move controls      Esc Cancel")
        };
        let hint = tr("Обведите область для записи или нажмите на окно", "Drag to record an area or click a window");
        ui.c.fill(b, 10., hex(0x0B0C0D).fade(0.94));
        ui.c.text(
            rect(b.x + 10., b.y + 6., b.w - 20., 32.),
            self.warning.unwrap_or(hint),
            Style::Strong,
            if self.warning.is_some() { DARK.accent } else { DARK.text },
            Align::Centre,
        );
        ui.c.text(rect(b.x + 10., b.y + 36., b.w - 20., 32.), subtitle, Style::Body, DARK.muted, Align::Centre);
    }
}

fn changed() -> String {
    tr("Экран изменился. Повторите выбор.", "Display changed. Select the source again.").into()
}

pub(crate) fn choose(c: Config) -> Result<Option<Target>, String> {
    replay_engine::keep_com();
    let _pixels = gpu::physical_pixels();
    let displays = gpu::screens();
    let count = displays.len();
    let mut pointer = POINT::default();
    let current = unsafe {
        let _ = GetCursorPos(&mut pointer);
        MonitorFromPoint(pointer, MONITOR_DEFAULTTOPRIMARY)
    };
    let mut at = displays
        .iter()
        .position(|(_, s)| Some(s.id.as_str()) == c.video.target.screen())
        .or_else(|| displays.iter().position(|(m, _)| *m == current))
        .or_else(|| displays.iter().position(|(_, s)| s.main))
        .ok_or_else(changed)?;
    loop {
        let (monitor, screen) = &displays[at];
        if gpu::find_screen(&screen.id) != Some(*monitor) {
            return Err(changed());
        }
        let _ = unsafe { DwmFlush() };
        let (frame, origin) = shot::capture(ShotMode::Default, Some(Wanted::Screen(*monitor)), None, false)?;
        let size = (frame.width, frame.height);
        if size != (screen.width, screen.height) {
            return Err(changed());
        }
        let mut windows = Vec::new();
        let mut ids = Vec::new();
        for (area, h) in windows_on(origin, size) {
            windows.push(area);
            ids.push(if win::selectable(h) { win::identify(h) } else { None });
        }
        let look = Look {
            class: "RePlayVideoSource",
            title: tr("Источник видео", "Video source").into(),
            size: (0., 0.),
            smallest: (0., 0.),
            resizable: false,
            cover: Some((origin.0, origin.1, frame.width as i32, frame.height as i32)),
        };
        let out = Rc::new(RefCell::new(Choice::Cancel));
        let selection = Video { windows: ids, out: out.clone(), warning: None, displays: count };
        let config = c.clone();
        window::run(look, move |waker| {
            let mut region = Region::new(frame, windows, config, String::new(), waker);
            region.video = Some(selection);
            Box::new(region)
        })
        .map_err(|e| e.message())?;
        match out.take() {
            Choice::Cancel => return Ok(None),
            Choice::Step(n) => at = (at as isize + n).rem_euclid(count as isize) as usize,
            Choice::Window(id) => {
                if !win::resolve(id).is_some_and(win::selectable) {
                    return Err(tr("Окно больше не доступно. Повторите выбор.", "Window no longer available. Select it again.").into());
                }
                return Ok(Some(Target::Window(id)));
            }
            Choice::Full => return Ok(Some(Target::Screen(screen.id.clone()))),
            Choice::Crop(crop) => return Ok(Some(Target::Region { screen: screen.id.clone(), crop })),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window::Stage;

    #[test]
    fn selecting_a_source_never_runs_a_screenshot_action() {
        let mut stage = Stage::new((800., 480.), 1.5).unwrap();
        stage.bare = true;
        let key = WindowId { handle: 172, process: 33, thread: 2, created: 100, class: 32 };
        let make = || {
            let frame = Shot { width: 1200, height: 720, pixels: vec![128; 1200 * 720 * 4] };
            let mut r = Region::new(frame, vec![(60, 60, 100, 100), (30, 30, 450, 300)], Config::default(), String::new(), Waker::NONE);
            let result = Rc::new(RefCell::new(Choice::Cancel));
            r.video = Some(Video { windows: vec![None, Some(key)], out: result.clone(), warning: None, displays: 2 });
            (r, result)
        };
        let (mut r, result) = make();
        stage.click(&mut r, 45., 45.);
        assert!(!r.done && r.result.is_none());
        stage.click(&mut r, 700., 20.);
        assert!(!r.done);
        stage.key(&mut r, VK_E, false);
        stage.click(&mut r, 160., 140.);
        assert!(r.done && r.result.is_none() && r.selected.borrow().is_none());
        assert_eq!(result.take(), Choice::Window(key));

        let (mut r, result) = make();
        for (x, y) in [(110., 112.), (120., 101.)] {
            stage.press(&mut r, 100., 100.);
            stage.input.mouse = (x, y);
            stage.release(&mut r);
            assert!(!r.done);
        }
        stage.press(&mut r, 100., 100.);
        stage.input.mouse = (242., 202.);
        stage.release(&mut r);
        assert!(r.done && r.result.is_none());
        assert_eq!(result.take(), Choice::Crop(Crop { display: (1200, 720), area: (150, 150, 212, 152) }));
        for (k, choice) in [(VK_F, Choice::Full), (VK_LEFT, Choice::Step(-1)), (VK_RIGHT, Choice::Step(1)), (VK_ESCAPE, Choice::Cancel)] {
            let (mut r, result) = make();
            stage.key(&mut r, k, false);
            assert!(r.done && r.result.is_none());
            assert_eq!(result.take(), choice);
        }
    }
}
