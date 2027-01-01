//! Changing a capture source creates a new replay history. This dialog
//! can wait for every part of the old one to be safely written first.
use super::*;
use config::Target;

const CHANGE: &str = "switch source";

struct Reveal(Waker);
impl Drop for Reveal {
    fn drop(&mut self) {
        self.0.reveal();
    }
}

impl Shared {
    fn recording(&mut self) -> bool {
        let running = self.status.as_ref().is_some_and(|s| s.recording);
        if running {
            self.complain(tr("Чтобы выбрать другой источник, завершите запись.", "Finish recording before switching sources."));
        }
        running
    }

    pub(crate) fn pick_source(&mut self) {
        if self.recording() || self.waker.handle().is_invalid() || std::env::var_os("REPLAY_TEST_HIDDEN").is_some() {
            return;
        }
        let c = self.c.clone();
        let owner = self.waker;
        unsafe {
            use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, ShowWindow};
            let _ = ShowWindow(owner.handle(), SW_HIDE);
        }
        let reveal = Reveal(owner);
        let result = self.try_aside(
            move || {
                let _restore = reveal;
                crate::region::choose(c)
            },
            |s, choice| match choice {
                Err(why) => s.complain(why),
                Ok(Some(next)) => s.switch_source(next),
                Ok(None) => {}
            },
        );
        if let Err(e) = result {
            self.complain(e.to_string());
        }
    }

    pub(crate) fn switch_source(&mut self, next: Target) {
        if next == self.c.video.target || self.recording() {
            return;
        }
        if self.status.as_ref().is_some_and(|s| s.held_secs > 0. || s.capture_in_ms > 0) {
            self.dialog = Some(Dialog::Source { next, saving: None, error: None });
        } else {
            self.c.video.target = next;
        }
    }

    pub(crate) fn source_name(&self, next: &Target) -> String {
        match next {
            Target::Game => tr("Только окно игры", "Game window only").into(),
            Target::Auto => tr("Весь экран · авто", "Full screen · auto").into(),
            Target::Screens(ids) => format!("{} · {}", tr("Отдельные экраны", "Separate displays"), ids.len()),
            Target::Screen(id) => self
                .link
                .seen
                .lock()
                .unwrap()
                .devices
                .as_ref()
                .and_then(|d| d.screens.iter().find(|s| s.id == *id))
                .map(|s| format!("{} · {} × {}", s.name, s.width, s.height))
                .unwrap_or_else(|| tr("Весь экран", "Full screen").into()),
            Target::Region { crop, .. } => format!("{} · {} × {}", tr("Область", "Region"), crop.area.2, crop.area.3),
            Target::Window(_) => tr("Выбранное окно", "Selected window").into(),
        }
    }

    pub(super) fn source_dialog(&mut self, ui: &mut Ui, inner: Rect, line: Rect, next: &Target, saving: &mut Option<i64>, error: &mut Option<String>) -> bool {
        let t = ui.t;
        let Some(st) = self.status.as_ref() else {
            self.complain(tr("Нет связи с рекордером. Источник прежний.", "Recorder disconnected. Source unchanged."));
            return false;
        };
        if st.recording {
            self.recording();
            return false;
        }
        if let Some(ticket) = *saving
            && let Some((n, why)) = &st.checkpoint
            && ticket == *n
        {
            if why.is_none() {
                self.c.video.target = next.clone();
                self.say(tr("Повтор сохранён. Источник изменён.", "Replay saved. Source changed."));
                return false;
            }
            *error = why.clone();
            *saving = None;
        }
        let title = format!("{}    ·    {}", tr("Сменить источник?", "Switch source?"), self.source_name(next));
        ui.text(rect(inner.x, inner.y, inner.w, 27.), &title, Style::Heading, t.text);
        let y = inner.y + 37.;
        let description = if saving.is_some() {
            tr(
                "Сохраняем повтор. Источник изменится после сохранения всех частей. Можно оставить прежний источник, пока идёт сохранение.",
                "Saving the replay. RePlay will switch after all parts are saved. You can keep the current source while the save finishes.",
            )
        } else if error.is_some() {
            tr(
                "Не удалось сохранить повтор. Прежний источник и его буфер доступны.",
                "Could not save replay. Your current source and its buffer are still available.",
            )
        } else {
            tr(
                "Буфер повтора начнётся заново. Сохранённые клипы останутся в библиотеке. Таймер снимка и запомненная область сбросятся.",
                "The replay buffer will start over. Saved clips stay in the library. The screenshot timer and previous selection will be reset.",
            )
        };
        ui.c.paragraph(inner.x, y, inner.w, description, Style::Body, t.muted);
        let info = format!("{}   ·   {}   ·   {}", tr("Сейчас в буфере", "In the buffer"), i18n::clock(st.held_secs), i18n::bytes(st.held_bytes));
        ui.text(rect(inner.x, line.y - 42., inner.w, 24.), error.as_deref().unwrap_or(&info), Style::Strong, if error.is_some() { t.red } else { t.text });
        let mut row = line;
        if saving.is_none() {
            if st.held_secs > 0. {
                let label = tr("Сохранить и сменить", "Save and switch");
                let width = ui.button_width(label, None);
                if ui.button(id(CHANGE, 1), row.take_right(width), label, None, Kind::Primary) {
                    let ticket = replay_core::files::unix_ms();
                    self.link.tell(Command::KeepBeforeSwitch { ticket });
                    *saving = Some(ticket);
                    *error = None;
                    ui.s.again = true;
                }
                row.take_right(8.);
            }
            let label = if st.held_secs > 0. { tr("Без сохранения", "Switch without saving") } else { tr("Сменить", "Switch") };
            if ui.button(id(CHANGE, 2), row.take_right(ui.button_width(label, None)), label, None, Kind::Plain) {
                self.c.video.target = next.clone();
                return false;
            }
        }
        let label = if saving.is_some() { tr("Оставить источник", "Keep source") } else { tr("Отмена", "Cancel") };
        !ui.button(id(CHANGE, 0), row.take_left(ui.button_width(label, None)), label, None, Kind::Ghost)
    }
}
