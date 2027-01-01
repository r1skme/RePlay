//! Standard Windows menu. The frequent capture commands are one click
//! away. Extra options and per-display operations expand only on request.
use super::*;
use replay_core::ipc::DisplayAction;

#[derive(Clone, Debug, PartialEq)]
enum Task {
    Open(&'static str),
    Act(Command),
    Quit,
}
struct Menu(HMENU);
impl Drop for Menu {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyMenu(self.0);
        }
    }
}
impl Menu {
    fn new() -> Result<Self> {
        unsafe { CreatePopupMenu().map(Menu) }
    }
    fn separator(&self) -> Result<()> {
        unsafe { AppendMenuW(self.0, MF_SEPARATOR, 0, PCWSTR::null()) }
    }
    fn add(&self, actions: &mut Vec<Task>, label: &str, task: Task, enabled: bool) -> Result<()> {
        let flags = if enabled { MF_STRING } else { MF_STRING | MF_GRAYED };
        unsafe {
            AppendMenuW(self.0, flags, actions.len() + 1, &HSTRING::from(label))?;
        }
        actions.push(task);
        Ok(())
    }
    fn group(&self, label: &str, child: Self) -> Result<()> {
        unsafe {
            AppendMenuW(self.0, MF_POPUP, child.0.0 as usize, &HSTRING::from(label))?;
        }
        // The parent now owns this submenu and destroys it recursively.
        std::mem::forget(child);
        Ok(())
    }
}
fn build(state: &Tray, keys: &[(Action, Key)]) -> Result<(Menu, Vec<Task>)> {
    let mut tasks = vec![];
    let key = |label: &str, action: Action| {
        if let Some((_, k)) = keys.iter().find(|(a, _)| *a == action) { format!("{label}\t{}", replay_core::config::key_name(*k)) } else { label.to_owned() }
    };
    let menu = Menu::new()?;
    menu.add(&mut tasks, &key(tr("Открыть RePlay", "Open RePlay"), Action::Open), Task::Open(""), true)?;
    menu.separator()?;
    let save = Command::Save { seconds: None, title: None };
    let save_label = replay_core::i18n::save_last(state.seconds);
    menu.add(&mut tasks, &key(&save_label, Action::Save), Task::Act(save), state.ready)?;
    let rec = if state.recording { tr("Остановить запись", "Stop recording") } else { tr("Начать запись", "Start recording") };
    menu.add(&mut tasks, &key(rec, Action::Record), Task::Act(Command::Record), state.recording || !state.blocked)?;
    if state.recording {
        let title = if state.paused { tr("Продолжить", "Resume") } else { tr("Пауза", "Pause") };
        menu.add(&mut tasks, &key(title, Action::Pause), Task::Act(Command::Pause), !state.blocked)?;
    }
    if let replay_core::config::Target::Screens(ids) = &state.target
        && ids.len() > 1
    {
        let displays = Menu::new()?;
        for (n, (id, d)) in ids.iter().zip(&state.displays).enumerate() {
            let send = |action| Task::Act(Command::Display { id: id.clone(), action });
            let mut name = crate::session::display_title(n, "");
            if d.size.0 > 0 {
                name += &format!("   ·   {} × {}", d.size.0, d.size.1);
            }
            let sub = Menu::new()?;
            if d.recording {
                if d.paused {
                    name += tr("   ·   пауза", "   ·   paused");
                    sub.add(&mut tasks, tr("Продолжить", "Resume"), send(DisplayAction::Resume), !state.blocked)?;
                } else {
                    name += tr("   ·   запись", "   ·   recording");
                    sub.add(&mut tasks, tr("Пауза", "Pause"), send(DisplayAction::Pause), !state.blocked)?;
                }
                sub.add(&mut tasks, tr("Остановить", "Stop"), send(DisplayAction::Finish), true)?;
            } else {
                sub.add(&mut tasks, tr("Записать", "Record"), send(DisplayAction::Start), !state.blocked)?;
            }
            if state.replay {
                sub.add(&mut tasks, &save_label, send(DisplayAction::Save), d.ready)?;
            }
            displays.group(&name, sub)?;
        }
        displays.separator()?;
        displays.add(&mut tasks, tr("Все экраны…", "All displays…"), Task::Open("--displays"), true)?;
        menu.group(tr("По экранам", "By display"), displays)?;
    }
    menu.add(&mut tasks, &key(tr("Снимок области", "Capture region"), Action::ShotRegion), Task::Act(Command::Shot { region: true }), !state.blocked)?;
    menu.separator()?;
    let more = Menu::new()?;
    let toggle = if state.replay { tr("Выключить повтор", "Turn replay off") } else { tr("Включить повтор", "Turn replay on") };
    more.add(&mut tasks, &key(toggle, Action::Replay), Task::Act(Command::Replay), true)?;
    if state.displays.is_empty() && !state.recording {
        more.add(&mut tasks, tr("Выбрать экраны…", "Select displays…"), Task::Open("--displays"), true)?;
    }
    more.add(&mut tasks, &key(tr("Мини-панель", "Mini controls"), Action::Mini), Task::Open("--mini"), true)?;
    more.add(&mut tasks, tr("Снимки и инструменты…", "Screenshots and tools…"), Task::Open("--tools"), true)?;
    more.add(&mut tasks, tr("Папка с клипами", "Clips folder"), Task::Open("--folder"), true)?;
    more.add(&mut tasks, tr("Настройки", "Settings"), Task::Open("--settings"), true)?;
    menu.group(tr("Ещё", "More"), more)?;
    menu.add(&mut tasks, tr("Выход", "Quit"), Task::Quit, true)?;
    unsafe {
        let _ = SetMenuDefaultItem(menu.0, 1, 0);
    }
    Ok((menu, tasks))
}

pub(super) fn open(window: HWND) {
    let Some((handle, launch, state, keys)) = STATE.with_borrow(|s| s.as_ref().map(|s| (s.handle.clone(), s.open, s.tray.clone(), s.shortcuts.clone()))) else {
        return;
    };
    let Ok((menu, mut tasks)) = build(&state, &keys) else { return };
    let chosen = unsafe {
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        let _ = SetForegroundWindow(window);
        let result = TrackPopupMenu(menu.0, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, p.x, p.y, None, window, None).0;
        // Finish the notification area menu even on dismissal.
        let _ = PostMessageW(Some(window), WM_NULL, WPARAM(0), LPARAM(0));
        result
    };
    if chosen < 1 || chosen as usize > tasks.len() {
        return;
    }
    match tasks.swap_remove(chosen as usize - 1) {
        Task::Open("") => launch(&[]),
        Task::Open(argument) => launch(&[argument.into()]),
        Task::Act(command) => handle.tell(Act::Tray(Box::new(state), command)),
        Task::Quit => handle.tell(Act::Quit),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::TrayDisplay;
    use replay_core::config::Target;
    #[test]
    fn manual_recording_does_not_imply_replay_and_stale_toggles_cannot_restart_it() {
        let runs = Tray { recording: true, ..Default::default() };
        let (menu, actions) = build(&runs, &[]).unwrap();
        assert!(actions.contains(&Task::Act(Command::Pause)));
        assert!(!runs.accepts(&runs, &Command::Save { seconds: None, title: None }));
        let stopped = Tray::default();
        for command in [Command::Pause, Command::Record] {
            assert!(runs.accepts(&runs, &command));
            assert!(!stopped.accepts(&runs, &command));
        }
        unsafe {
            let state = GetMenuState(menu.0, 2, MF_BYCOMMAND);
            assert_ne!(state, u32::MAX);
            assert_ne!(state & MF_GRAYED.0, 0);
            assert_eq!(GetMenuItemCount(Some(menu.0)), 9);
        }
        assert!(!stopped.accepts(&Tray { replay: true, ..Default::default() }, &Command::Replay));
    }
    #[test]
    fn native_submenus_address_the_intended_outputs_after_reordering() {
        let group = Tray {
            recording: true,
            replay: true,
            ready: true,
            target: Target::Screens(vec!["b".into(), "a".into()]),
            displays: vec![TrayDisplay { recording: true, paused: true, ready: true, size: (1440, 2560) }, TrayDisplay::default()],
            ..Default::default()
        };
        let cmd = |id: &str, action| Command::Display { id: id.to_owned(), action };
        for _ in 0..32 {
            let (menu, tasks) = build(&group, &[]).unwrap();
            unsafe {
                assert_eq!(GetMenuItemCount(Some(menu.0)), 10);
                let subs = GetSubMenu(menu.0, 5);
                assert_eq!(GetMenuItemCount(Some(subs)), 4);
                assert_eq!(GetMenuItemCount(Some(GetSubMenu(subs, 0))), 3);
                assert_eq!(GetMenuItemCount(Some(GetSubMenu(subs, 1))), 2);
            }
            assert!(tasks.contains(&Task::Act(cmd("b", DisplayAction::Resume))));
            assert!(tasks.contains(&Task::Act(cmd("a", DisplayAction::Start))));
            assert!(!tasks.contains(&Task::Act(cmd("a", DisplayAction::Finish))));
        }
        let mut changed = group.clone();
        changed.target = Target::Screens(vec!["a".into(), "b".into()]);
        assert!(!changed.accepts(&group, &cmd("b", DisplayAction::Resume)));
        assert!(!changed.accepts(&group, &Command::Record));
    }
}
