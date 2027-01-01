//! Sleep, session locking and disconnection are separate. A power resume
//! must not resume audio or screen capture while Windows is still locked.
use windows::Win32::{Foundation::HWND, System::RemoteDesktop::*, UI::WindowsAndMessaging::*};

#[derive(Default)]
pub(super) struct Desktop {
    suspended: bool,
    locked: bool,
    disconnected: bool,
    registered: bool,
}

impl Desktop {
    pub fn watch(&mut self, window: HWND) {
        // Terminal Services may still be starting at logon. Retry via the
        // shell window, off the capture thread, until registration succeeds.
        if self.registered {
            return;
        }
        self.registered = unsafe { WTSRegisterSessionNotification(window, NOTIFY_FOR_THIS_SESSION) }.is_ok();
        self.refresh();
        if !self.registered {
            let _ = unsafe { SetTimer(Some(window), 1, 15_000, None) };
        } else {
            let _ = unsafe { KillTimer(Some(window), 1) };
        }
    }

    pub fn close(&mut self, window: HWND) {
        if std::mem::take(&mut self.registered) {
            let _ = unsafe { WTSUnRegisterSessionNotification(window) };
        } else {
            let _ = unsafe { KillTimer(Some(window), 1) };
        }
    }

    pub fn blocked(&self) -> bool {
        self.suspended || self.disconnected || self.locked
    }

    fn refresh(&mut self) {
        unsafe {
            let mut memory = windows::core::PWSTR::null();
            let mut size = 0;
            if WTSQuerySessionInformationW(None, WTS_CURRENT_SESSION, WTSSessionInfoEx, &mut memory, &mut size).is_err() || memory.is_null() {
                return;
            }
            if size as usize >= size_of::<WTSINFOEXW>() {
                let info = &*memory.0.cast::<WTSINFOEXW>();
                if info.Level == 1 {
                    let data = &info.Data.WTSInfoExLevel1;
                    self.disconnected = data.SessionState == WTSDisconnected;
                    match data.SessionFlags as u32 {
                        WTS_SESSIONSTATE_LOCK => self.locked = true,
                        WTS_SESSIONSTATE_UNLOCK => self.locked = false,
                        _ => {}
                    }
                }
            }
            WTSFreeMemory(memory.0.cast());
        }
    }

    pub fn session(&mut self, event: u32) {
        match event {
            WTS_SESSION_LOCK => self.locked = true,
            WTS_SESSION_UNLOCK => self.locked = false,
            WTS_REMOTE_DISCONNECT | WTS_CONSOLE_DISCONNECT => self.disconnected = true,
            WTS_REMOTE_CONNECT | WTS_CONSOLE_CONNECT => self.disconnected = false,
            _ => {}
        }
    }

    pub fn power(&mut self, event: u32) {
        match event {
            PBT_APMSUSPEND => self.suspended = true,
            PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND => {
                self.suspended = false;
                self.refresh();
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reconnect_resume_and_unlock_are_independent() {
        let mut d = Desktop::default();
        d.session(WTS_SESSION_LOCK);
        d.power(PBT_APMSUSPEND);
        d.session(WTS_REMOTE_DISCONNECT);
        d.session(WTS_CONSOLE_CONNECT);
        assert!(d.blocked());
        d.suspended = false;
        assert!(d.blocked(), "a power notification cannot unlock the session");
        d.session(WTS_SESSION_UNLOCK);
        assert!(!d.blocked());
        d.session(WTS_CONSOLE_DISCONNECT);
        d.session(WTS_SESSION_UNLOCK);
        assert!(d.blocked());
        d.session(WTS_REMOTE_CONNECT);
        assert!(!d.blocked());
    }
}
