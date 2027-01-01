//! Installs and removes the program. The setup is the program itself with all files packed into a resource, so there is
//! no second program to trust, and a signature covers everything.
//!
//! Nothing here needs an administrator: RePlay lives in the folder of the user.

use replay_core::config::Config;
use replay_core::ipc::{self, Command};
use replay_core::{i18n, log, paths, tr};
use replay_ui::canvas::*;
use replay_ui::settings::choose;
use replay_ui::ui::*;
use replay_ui::window::{self, App, Look, Waker};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, LPARAM, WPARAM};
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW, WM_CLOSE};
use windows::core::{HSTRING, Interface, PCWSTR};

#[link(name = "cabinet")]
unsafe extern "system" {
    fn CreateCompressor(kind: u32, memory: *const c_void, out: *mut *mut c_void) -> i32;
    fn Compress(c: *mut c_void, data: *const u8, size: usize, out: *mut u8, room: usize, used: *mut usize) -> i32;
    fn CloseCompressor(c: *mut c_void) -> i32;
    fn CreateDecompressor(kind: u32, memory: *const c_void, out: *mut *mut c_void) -> i32;
    fn Decompress(c: *mut c_void, data: *const u8, size: usize, out: *mut u8, room: usize, used: *mut usize) -> i32;
    fn CloseDecompressor(c: *mut c_void) -> i32;
}

/// LZMS, the strongest one that Windows has.
const KIND: u32 = 5;
const DATA: PCWSTR = PCWSTR(10 as _);
const NUMBER: PCWSTR = PCWSTR(100 as _);
/// The names of all files that were installed.
const LIST: &str = "files.txt";

fn last() -> String {
    std::io::Error::last_os_error().to_string()
}

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn squeeze(data: &[u8]) -> Result<Vec<u8>, String> {
    unsafe {
        let mut c = std::ptr::null_mut();
        if CreateCompressor(KIND, std::ptr::null(), &mut c) == 0 {
            return Err(last());
        }
        let mut out = vec![0u8; data.len() + 65536];
        let mut used = 0;
        let ok = Compress(c, data.as_ptr(), data.len(), out.as_mut_ptr(), out.len(), &mut used);
        let error = last();
        CloseCompressor(c);
        if ok == 0 {
            return Err(error);
        }
        out.truncate(used);
        Ok(out)
    }
}

fn unsqueeze(data: &[u8], size: usize) -> Result<Vec<u8>, String> {
    unsafe {
        let mut c = std::ptr::null_mut();
        if CreateDecompressor(KIND, std::ptr::null(), &mut c) == 0 {
            return Err(last());
        }
        let mut out = vec![0u8; size];
        let mut used = 0;
        let ok = Decompress(c, data.as_ptr(), data.len(), out.as_mut_ptr(), out.len(), &mut used);
        let error = last();
        CloseDecompressor(c);
        if ok == 0 || used != size { Err(error) } else { Ok(out) }
    }
}

fn list_of(folder: &Path, below: &str, out: &mut Vec<(String, PathBuf)>) -> std::io::Result<()> {
    for e in std::fs::read_dir(folder)? {
        let e = e?;
        let name = format!("{below}{}", e.file_name().to_string_lossy());
        if e.file_type()?.is_dir() {
            list_of(&e.path(), &format!("{name}/"), out)?;
        } else {
            out.push((name, e.path()));
        }
    }
    Ok(())
}

fn join(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut raw = Vec::new();
    for (name, data) in files {
        raw.extend((name.len() as u32).to_le_bytes());
        raw.extend((data.len() as u64).to_le_bytes());
        raw.extend(name.as_bytes());
        raw.extend(data);
    }
    let mut out = (raw.len() as u64).to_le_bytes().to_vec();
    out.extend(squeeze(&raw).unwrap_or_default());
    out
}

fn split(packed: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    let broken = || tr("Установщик повреждён, скачайте его ещё раз", "The setup is damaged, please download it again").to_string();
    let size = packed.get(..8).map(|b| u64::from_le_bytes(b.try_into().unwrap())).filter(|s| *s < 1 << 30).ok_or_else(broken)?;
    let raw = unsqueeze(&packed[8..], size as usize).map_err(|_| broken())?;
    let mut files = Vec::new();
    let mut at = 0;
    while at < raw.len() {
        let head = raw.get(at..at + 12).ok_or_else(broken)?;
        let name = u32::from_le_bytes(head[..4].try_into().unwrap()) as usize;
        let size = u64::from_le_bytes(head[4..].try_into().unwrap()) as usize;
        at += 12;
        let end = at.checked_add(name).and_then(|n| n.checked_add(size)).ok_or_else(broken)?;
        let data = raw.get(at..end).ok_or_else(broken)?;
        let path = std::str::from_utf8(&data[..name]).map_err(|_| broken())?;
        if path == LIST || !is_harmless(path) || files.iter().any(|(n, _): &(String, Vec<u8>)| n.eq_ignore_ascii_case(path)) {
            return Err(broken());
        }
        files.push((path.to_owned(), data[name..].to_vec()));
        at = end;
    }
    if !files.iter().any(|(n, d)| n == "replay.exe" && !d.is_empty()) {
        return Err(broken());
    }
    Ok(files)
}

/// Compare the actual installer resource to a known staging folder.
/// Avoid launching, registering, or contacting another RePlay instance.
pub fn verify(folder: &Path) -> Result<(), String> {
    let files = split(payload().ok_or("Missing setup payload")?)?;
    let mut expected = Vec::new();
    list_of(folder, "", &mut expected).map_err(text)?;
    expected.sort();
    if files.len() != expected.len() {
        return Err("Wrong number of packaged files".into());
    }
    for ((name, data), (original, path)) in files.iter().zip(expected) {
        if *name != original || *data != std::fs::read(path).map_err(text)? {
            return Err(format!("Payload mismatch in {name}"));
        }
    }
    Ok(())
}

/// What the setup carries. The installed program has none.
pub fn payload() -> Option<&'static [u8]> {
    unsafe {
        let found = FindResourceW(None, NUMBER, DATA);
        if found.is_invalid() {
            return None;
        }
        let size = SizeofResource(None, found) as usize;
        let data = LockResource(LoadResource(None, found).ok()?) as *const u8;
        (!data.is_null() && size > 8).then(|| std::slice::from_raw_parts(data, size))
    }
}

/// Makes a setup out of this program and a folder with everything that belongs to it.
pub fn pack(folder: &Path, to: &Path) -> Result<(), String> {
    let mut found = Vec::new();
    list_of(folder, "", &mut found).map_err(text)?;
    found.sort();
    let files: Vec<(String, Vec<u8>)> = found.into_iter().map(|(n, p)| std::fs::read(p).map(|d| (n, d))).collect::<Result<_, _>>().map_err(text)?;
    if !files.iter().any(|f| f.0 == "replay.exe") {
        return Err("There is no replay.exe in this folder.".into());
    }
    let data = join(&files);
    if split(&data)? != files {
        return Err("The compressed files did not match the originals.".into());
    }
    std::fs::copy(std::env::current_exe().map_err(text)?, to).map_err(text)?;
    unsafe {
        let h = BeginUpdateResourceW(&HSTRING::from(to), false).map_err(|e| e.message())?;
        UpdateResourceW(h, DATA, NUMBER, 0, Some(data.as_ptr() as _), data.len() as u32).map_err(|e| e.message())?;
        EndUpdateResourceW(h, false).map_err(|e| e.message())
    }
}

/// Everything in Windows that an installed program has. Tests use other places.
struct Places {
    menu: PathBuf,
    desktop: PathBuf,
    key: String,
}

fn places() -> Places {
    let known = |id| unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let path = p.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(p.0 as _));
        path
    };
    Places {
        menu: known(&FOLDERID_Programs).unwrap_or_default(),
        desktop: known(&FOLDERID_Desktop).unwrap_or_default(),
        key: r"Software\Microsoft\Windows\CurrentVersion\Uninstall\RePlay".into(),
    }
}

fn previous_folder(at: &Places) -> Option<PathBuf> {
    let mut buf = vec![0u16; 32768];
    let mut bytes = std::mem::size_of_val(buf.as_slice()) as u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(&at.key),
            &HSTRING::from("InstallLocation"),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as _),
            Some(&mut bytes),
        )
    }
    .ok()
    .ok()?;
    let len = buf.iter().position(|&n| n == 0)?;
    let path = PathBuf::from(String::from_utf16(&buf[..len]).ok()?);
    (path.is_absolute() && path.join("replay.exe").is_file() && std::fs::read_to_string(path.join(LIST)).ok()?.lines().any(|n| n == "replay.exe"))
        .then_some(path)
}

fn usual_folder() -> PathBuf {
    previous_folder(&places()).unwrap_or_else(|| std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_default().join("Programs").join("RePlay"))
}

/// Asks the running RePlay to end, which also finishes a recording, and waits until its files are free.
fn end_running(exe: &Path) -> Result<(), String> {
    let _ = ipc::ask(&Command::Quit);
    if let Ok(h) = unsafe { FindWindowW(&HSTRING::from(replay_ui::app::CLASS), None) } {
        let _ = unsafe { PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0)) };
    }
    let begin = Instant::now();
    while exe.exists() && std::fs::OpenOptions::new().write(true).open(exe).is_err() {
        if begin.elapsed() > Duration::from_secs(20) {
            return Err(tr("RePlay ещё открыт. Закройте его и попробуйте снова", "RePlay is still open. Close it and try again").into());
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    Ok(())
}

fn is_harmless(name: &str) -> bool {
    if name == "replay.exe" || name == LIST {
        return true;
    }
    let Some((dir, file)) = name.split_once('/') else {
        return false;
    };
    let ext = match dir {
        "av" => ".dll",
        "licenses" => ".txt",
        _ => return false,
    };
    file.len() > ext.len() && file.ends_with(ext) && file.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) && !file.starts_with('.')
}

fn install(packed: &[u8], folder: &Path, at: &Places, desktop: bool) -> Result<(), String> {
    let files = split(packed)?;
    std::fs::create_dir_all(folder).map_err(text)?;
    let old = std::fs::read_to_string(folder.join(LIST)).unwrap_or_default();
    let mut list = String::new();
    for (name, data) in &files {
        if !is_harmless(name) {
            return Err(name.clone());
        }
        let path = folder.join(name);
        std::fs::create_dir_all(path.parent().unwrap_or(folder)).map_err(text)?;
        // A file is either the old one or the new one, never half of it.
        let fresh = folder.join(format!("{name}.new"));
        std::fs::write(&fresh, data).map_err(text)?;
        std::fs::rename(&fresh, &path).map_err(|e| format!("{}: {e}", path.display()))?;
        list += &format!("{name}\n");
    }
    drop_files(folder, old.lines().filter(|n| !files.iter().any(|f| f.0 == *n)));
    std::fs::write(folder.join(LIST), list).map_err(text)?;

    let exe = folder.join("replay.exe");
    link(&at.menu.join("RePlay.lnk"), &exe).map_err(|e| e.message())?;
    if desktop {
        link(&at.desktop.join("RePlay.lnk"), &exe).map_err(|e| e.message())?;
    }
    let size = files.iter().map(|f| f.1.len()).sum::<usize>() / 1024;
    let exe = exe.display();
    for (name, value) in [
        ("DisplayName", "RePlay".to_string()),
        ("DisplayVersion", replay_core::version().into()),
        ("Publisher", "RePlay".into()),
        ("DisplayIcon", format!("{exe},0")),
        ("InstallLocation", folder.display().to_string()),
        ("UninstallString", format!("\"{exe}\" --uninstall")),
    ] {
        let wide: Vec<u16> = value.encode_utf16().chain([0]).collect();
        unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(&at.key), &HSTRING::from(name), REG_SZ.0, Some(wide.as_ptr() as _), wide.len() as u32 * 2) }
            .ok()
            .map_err(|e| e.message())?;
    }
    for (name, value) in [("EstimatedSize", size as u32), ("NoModify", 1), ("NoRepair", 1)] {
        let _ = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(&at.key), &HSTRING::from(name), REG_DWORD.0, Some(&value as *const u32 as _), 4) };
    }
    Ok(())
}

fn link(at: &Path, exe: &Path) -> windows::core::Result<()> {
    unsafe {
        let _com = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        l.SetPath(&HSTRING::from(exe))?;
        l.SetWorkingDirectory(&HSTRING::from(exe.parent().unwrap_or(exe)))?;
        l.cast::<IPersistFile>()?.Save(&HSTRING::from(at), true)
    }
}

/// Deletes files of ours, and the folders that are empty without them.
fn drop_files<'a>(folder: &Path, names: impl Iterator<Item = &'a str>) {
    for name in names.filter(|n| is_harmless(n)) {
        let path = folder.join(name);
        if let Err(e) = std::fs::remove_file(&path) {
            log!("{}: {e}", path.display());
        }
        let mut up = path.parent();
        // `remove_dir` only works when nothing is left inside.
        while let Some(p) = up.filter(|p| *p != folder && std::fs::remove_dir(p).is_ok()) {
            up = p.parent();
        }
    }
}

/// Takes away what `install` put there, and nothing else: whatever somebody added to the folder stays.
fn uninstall(folder: &Path, at: &Places) {
    let list = std::fs::read_to_string(folder.join(LIST)).unwrap_or_default();
    drop_files(folder, list.lines().chain([LIST]));
    let _ = std::fs::remove_dir(folder);
    for l in [&at.menu, &at.desktop] {
        let _ = std::fs::remove_file(l.join("RePlay.lnk"));
    }
    let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(&at.key)) };
}

fn start(exe: &Path, words: &[&str]) -> Result<(), String> {
    std::process::Command::new(exe).args(words).spawn().map(|_| ()).map_err(text)
}

/// Installs into the usual folder without asking, for administrators and package managers.
pub fn silent() -> Result<(), String> {
    let data = payload().ok_or("This is not a setup.")?;
    let folder = usual_folder();
    end_running(&folder.join("replay.exe"))?;
    install(data, &folder, &places(), false)?;
    start(&folder.join("replay.exe"), &["--engine"])
}

enum Step {
    Ask,
    Busy,
    Failed(String),
    Done,
}

struct Setup {
    folder: PathBuf,
    desktop: bool,
    autostart: bool,
    /// Removes instead.
    remove: bool,
    settings: bool,
    step: Arc<Mutex<Step>>,
    picked: Arc<Mutex<Option<PathBuf>>>,
    waker: Waker,
}

impl Setup {
    fn work(&self) {
        *self.step.lock().unwrap() = Step::Busy;
        let (step, waker, folder) = (self.step.clone(), self.waker, self.folder.clone());
        let (desktop, autostart, remove, settings) = (self.desktop, self.autostart, self.remove, self.settings);
        std::thread::spawn(move || {
            let result = if remove { hand_over(&folder, settings) } else { put(&folder, desktop, autostart) };
            let failed = result.is_err();
            *step.lock().unwrap() = match result {
                Ok(()) => Step::Done,
                Err(e) => Step::Failed(e),
            };
            if failed { waker.wake() } else { waker.close() }
        });
    }
}

fn put(folder: &Path, desktop: bool, autostart: bool) -> Result<(), String> {
    let data = payload().ok_or("This is not a setup.")?;
    let exe = folder.join("replay.exe");
    end_running(&exe)?;
    install(data, folder, &places(), desktop)?;
    let mut c = Config::load();
    if c.autostart != autostart {
        c.autostart = autostart;
        c.save().map_err(text)?;
    }
    start(&exe, &[])
}

/// A program can't delete itself, so a copy of it does the rest.
fn hand_over(folder: &Path, settings: bool) -> Result<(), String> {
    let copy = std::env::temp_dir().join(format!("RePlay-uninstall-{}.exe", std::process::id()));
    std::fs::copy(std::env::current_exe().map_err(text)?, &copy).map_err(text)?;
    let me = std::process::id().to_string();
    start(&copy, &["--remove", &folder.to_string_lossy(), &me, if settings { "--settings" } else { "" }])
}

/// The copy's part of the work: `<folder> <process that has to end first> [--settings]`.
pub fn remove_from(words: &[String]) -> Result<(), String> {
    let [folder, process, rest @ ..] = words else { return Err("--remove needs a folder and a process".into()) };
    let folder = PathBuf::from(folder);
    if !folder.join(LIST).exists() {
        return Err(format!("RePlay is not installed in {}", folder.display()));
    }
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, process.parse().unwrap_or(0)) {
            WaitForSingleObject(h, 20_000);
            let _ = CloseHandle(h);
        }
    }
    end_running(&folder.join("replay.exe"))?;
    replay_integrations::leave_games();
    crate::autostart(false);
    uninstall(&folder, &places());
    if rest.iter().any(|w| w == "--settings") {
        forget_settings();
    }
    Ok(())
}

/// Deletes what RePlay itself wrote. Clips are somewhere else and stay.
fn forget_settings() {
    for folder in [paths::data(), paths::cache()] {
        for name in ["config.json", "config.bad.json", "config.new", "log.txt", "log.old.txt", "updates.json", "report.txt"] {
            let _ = std::fs::remove_file(folder.join(name));
        }
        for name in ["thumbs", "share", "buffer"] {
            let _ = std::fs::remove_dir_all(folder.join(name));
        }
        let _ = std::fs::remove_dir(folder);
    }
}

pub fn run() -> Result<(), String> {
    open_window(usual_folder(), false)
}

pub fn ask_to_remove() -> Result<(), String> {
    open_window(paths::program_folder(), true)
}

fn open_window(folder: PathBuf, remove: bool) -> Result<(), String> {
    let c = Config::load();
    i18n::set(c.lang);
    let title = if remove { tr("Удаление RePlay", "Remove RePlay") } else { tr("Установка RePlay", "Install RePlay") };
    let look = Look { class: "RePlaySetup", title: title.into(), size: (520.0, 372.0), smallest: (520.0, 372.0), resizable: false, cover: None };
    let updating = folder.join(LIST).is_file();
    let desktop = !updating || places().desktop.join("RePlay.lnk").is_file();
    window::run(look, move |waker| {
        Box::new(Setup {
            folder,
            desktop,
            autostart: c.autostart || (!updating && !c.first_run_done),
            remove,
            settings: false,
            step: Arc::new(Mutex::new(Step::Ask)),
            picked: Default::default(),
            waker,
        })
    })
    .map_err(|e| e.message())
}

impl App for Setup {
    fn frame(&mut self, ui: &mut Ui) {
        if let Some(p) = self.picked.lock().unwrap().take() {
            // The files always get a folder of their own.
            self.folder = if p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("RePlay")) { p } else { p.join("RePlay") };
        }
        let t = ui.t;
        let area = ui.c.area();
        let r = rect(28.0, 40.0, area.w - 56.0, area.h - 64.0);
        ui.c.logo((r.x + 26.0, r.y + 28.0), 26.0, t.text, t.accent);
        ui.text(
            rect(r.x + 72.0, r.y + 4.0, r.w - 72.0, 30.0),
            if self.remove { tr("Удалить RePlay?", "Remove RePlay?") } else { "RePlay" },
            Style::Title,
            t.text,
        );
        let updating = !self.remove && self.folder.join(LIST).is_file();
        let about = if self.remove {
            tr("Ваши клипы останутся на месте", "Your clips stay where they are")
        } else if updating {
            tr("Настройки и записи сохранятся", "Your settings and recordings will be kept")
        } else {
            tr("Запись экрана, повторы и монтаж", "Screen recording, instant replay and editing")
        };
        ui.text(rect(r.x + 72.0, r.y + 34.0, r.w - 72.0, 20.0), about, Style::Body, t.muted);
        let step = self.step.lock().unwrap();
        let (busy, failed) = match &*step {
            Step::Ask => (false, None),
            Step::Busy | Step::Done => (true, None),
            Step::Failed(e) => (false, Some(e.clone())),
        };
        drop(step);
        ui.enabled = ui.enabled && !busy;
        let mut form = replay_ui::settings::Form::new(ui, r.x, r.y + 84.0, r.w);
        if self.remove {
            form.toggle(
                id("settings", 0),
                tr("Удалить и настройки", "Remove the settings as well"),
                tr("Вместе с повтором, который ещё не сохранён", "Together with a replay that was not saved"),
                &mut self.settings,
            );
        } else {
            if form.button(id("folder", 0), tr("Папка", "Folder"), &self.folder.display().to_string(), tr("Изменить", "Change")) {
                let (waker, picked, now) = (self.waker, self.picked.clone(), self.folder.clone());
                std::thread::spawn(move || {
                    *picked.lock().unwrap() = choose(waker, &now);
                    waker.wake();
                });
            }
            form.toggle(id("desktop", 0), tr("Ярлык на рабочем столе", "Shortcut on the desktop"), "", &mut self.desktop);
            form.toggle(id("autostart", 0), tr("Запускать вместе с Windows", "Start with Windows"), "", &mut self.autostart);
        }
        let line = rect(r.x, area.h - 28.0 - 40.0, r.w, 40.0);
        if let Some(e) = &failed {
            ui.c.paragraph(r.x, line.y - 2.0, r.w - 170.0, e, Style::Small, t.red);
        }
        let label = match (busy, self.remove) {
            (true, _) => tr("Минутку…", "One moment…"),
            (_, true) => tr("Удалить", "Remove"),
            _ if updating => tr("Обновить", "Update"),
            _ => tr("Установить", "Install"),
        };
        let w = ui.button_width(label, None).max(150.0);
        if ui.button_on(id("go", 0), rect(line.right() - w, line.y, w, line.h), label, None, if self.remove { Kind::Danger } else { Kind::Primary }, !busy) {
            self.work();
            ui.s.again = true;
        }
    }

    fn theme(&self) -> Theme {
        if window::system_is_dark() { DARK } else { LIGHT }
    }

    fn closing(&mut self) -> bool {
        !matches!(*self.step.lock().unwrap(), Step::Busy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With `REPLAY_LOOKS` its pictures are kept in that folder.
    #[test]
    fn the_window_looks() {
        i18n::set(replay_core::config::Lang::Ru);
        for (n, remove) in [false, true].into_iter().enumerate() {
            let mut stage = window::Stage::new((520.0, 372.0), 1.0).unwrap();
            let step = Arc::new(Mutex::new(Step::Ask));
            let mut s = Setup {
                folder: r"C:\Users\Anna\AppData\Local\Programs\RePlay".into(),
                desktop: true,
                autostart: true,
                remove,
                settings: false,
                step: step.clone(),
                picked: Default::default(),
                waker: Waker::NONE,
            };
            stage.frame(&mut s);
            *step.lock().unwrap() =
                Step::Failed(tr("RePlay ещё открыт. Закройте его и попробуйте снова", "RePlay is still open. Close it and try again").into());
            stage.frame(&mut s);
            assert!(s.closing());
            *step.lock().unwrap() = Step::Busy;
            assert!(!s.closing());
            *step.lock().unwrap() = Step::Ask;
            stage.frame(&mut s);
            if let Some(to) = std::env::var_os("REPLAY_LOOKS") {
                let (w, h, mut pixels) = stage.read().unwrap();
                replay_engine::picture::save(&Path::new(&to).join(format!("setup-{n}.png")), w, h, &mut pixels).unwrap();
            }
        }
    }

    #[test]
    fn it_installs_updates_and_leaves_nothing() {
        let root = std::env::temp_dir().join(format!("replay-setup-{}", std::process::id()));
        let at = Places { menu: root.join("menu"), desktop: root.join("desktop"), key: format!(r"Software\RePlay-test-{}", std::process::id()) };
        let folder = root.join("program");
        for f in [&at.menu, &at.desktop] {
            std::fs::create_dir_all(f).unwrap();
        }
        let file = |n: &str, d: &[u8]| (n.to_string(), d.to_vec());
        let first = [file("replay.exe", &[1; 100_000]), file("av/old.dll", b"old"), file("licenses/a.txt", b"text")];
        for name in ["mine.txt", "av/../a.dll", "av/foo.dll ", "licenses/bad.txt\nmine.txt", "files.txt", "replay.exe"] {
            let malformed = join(&[file("replay.exe", b"test"), file(name, b"extra")]);
            assert!(split(&malformed).is_err(), "{name}");
        }
        let packed = join(&first);
        assert!(packed.len() < 1000, "{} bytes", packed.len());
        assert_eq!(split(&packed).unwrap(), first);
        assert!(split(&packed[..packed.len() - 9]).is_err());
        install(&packed, &folder, &at, true).unwrap();
        assert_eq!(previous_folder(&at), Some(folder.clone()));
        assert_eq!(std::fs::read(folder.join("av").join("old.dll")).unwrap(), b"old");
        assert!(at.menu.join("RePlay.lnk").exists() && at.desktop.join("RePlay.lnk").exists());

        // An update takes files away that are not needed any more, but not those of the user.
        std::fs::write(folder.join("mine.txt"), "mine").unwrap();
        install(&join(&[file("replay.exe", b"two"), file("av/new.dll", b"new")]), &folder, &at, false).unwrap();
        assert!(!folder.join("av").join("old.dll").exists() && folder.join("av").join("new.dll").exists());
        assert_eq!(std::fs::read(folder.join("replay.exe")).unwrap(), b"two");
        let mut text = [0u16; 300];
        let mut size = 600;
        let found = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(&at.key),
                &HSTRING::from("UninstallString"),
                RRF_RT_REG_SZ,
                None,
                Some(text.as_mut_ptr() as _),
                Some(&mut size),
            )
        };
        assert!(found.is_ok() && String::from_utf16_lossy(&text).contains("--uninstall"));

        uninstall(&folder, &at);
        let left: Vec<String> = std::fs::read_dir(&folder).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(left, ["mine.txt"]);
        assert_eq!(previous_folder(&at), None);
        assert!(!at.menu.join("RePlay.lnk").exists() && !at.desktop.join("RePlay.lnk").exists());
        assert!(
            unsafe { RegGetValueW(HKEY_CURRENT_USER, &HSTRING::from(&at.key), &HSTRING::from("UninstallString"), RRF_RT_REG_SZ, None, None, None) }.is_err()
        );
        assert!(["../a", "a/../../b", "C:/x", "a\\b", ""].iter().all(|n| !is_harmless(n)) && is_harmless("av/new.dll"));
        std::fs::remove_dir_all(root).unwrap();
    }
}
