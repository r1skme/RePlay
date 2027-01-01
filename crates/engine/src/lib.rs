//! Everything that touches Windows: screens, graphics cards, sound, the recording itself.

pub mod capture;
pub mod control;
mod cursor;
pub mod diag;
pub mod game;
pub mod gpu;
pub mod notice;
pub mod picture;
pub mod pipe;
mod pressure;
pub mod session;
pub mod shell;
pub mod shot;
pub mod sound;
pub mod store;

use std::path::Path;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::{AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW};
use windows::core::HSTRING;

/// Keeps COM there for as long as the process lives, for threads that never asked for it as well.
/// Otherwise Windows takes it down with the last thread that did, under the feet of a capture that still uses it.
pub fn keep_com() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let _ = unsafe { windows::Win32::System::Com::CoIncrementMTAUsage() };
    });
}

/// Windows gives threads of a multimedia class their turn in time even when a game takes the whole CPU.
pub struct TaskClass(Option<HANDLE>);

pub fn task_class(name: &str) -> TaskClass {
    let mut index = 0;
    TaskClass(unsafe { AvSetMmThreadCharacteristicsW(&HSTRING::from(name), &mut index) }.ok())
}

impl Drop for TaskClass {
    fn drop(&mut self) {
        if let Some(h) = self.0 {
            let _ = unsafe { AvRevertMmThreadCharacteristics(h) };
        }
    }
}

/// Bytes that are free on the drive of a folder, which does not have to exist yet.
pub fn free_space(folder: &Path) -> Option<u64> {
    let there = folder.ancestors().find(|p| p.exists())?;
    let mut free = 0;
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(there), Some(&mut free), None, None) }.ok()?;
    Some(free)
}

pub fn total_memory() -> u64 {
    let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    match unsafe { GlobalMemoryStatusEx(&mut m) } {
        Ok(()) => m.ullTotalPhys,
        Err(_) => 8 << 30,
    }
}

/// Processor time of this process in 100 ns, and its own memory in bytes.
pub fn usage() -> (i64, u64) {
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    unsafe {
        let me = GetCurrentProcess();
        let mut t = [windows::Win32::Foundation::FILETIME::default(); 4];
        let [a, b, c, d] = &mut t;
        let _ = GetProcessTimes(me, a, b, c, d);
        let time = |f: windows::Win32::Foundation::FILETIME| (f.dwHighDateTime as i64) << 32 | f.dwLowDateTime as i64;
        let mut m = PROCESS_MEMORY_COUNTERS_EX { cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32, ..Default::default() };
        let _ = GetProcessMemoryInfo(me, &mut m as *mut _ as *mut PROCESS_MEMORY_COUNTERS, m.cb);
        (time(t[2]) + time(t[3]), m.PrivateUsage as u64)
    }
}

/// Windows 11 slows programs without a window down. That is right while RePlay waits, and wrong while it films.
pub fn full_speed(on: bool) {
    use windows::Win32::System::Threading::*;
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: if on { 0 } else { PROCESS_POWER_THROTTLING_EXECUTION_SPEED },
    };
    let _ = unsafe { SetProcessInformation(GetCurrentProcess(), ProcessPowerThrottling, &state as *const _ as _, size_of_val(&state) as u32) };
}
