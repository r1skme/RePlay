//! Finds the game that is being played. Only asks Windows about windows and files, never the game itself.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PWSTR, w};

/// Programs whose sound is "voice chat".
pub const CHATS: &[&str] = &[
    "discord.exe",
    "discordptb.exe",
    "discordcanary.exe",
    "vesktop.exe",
    "ts3client_win64.exe",
    "teamspeak.exe",
    "mumble.exe",
    "telegram.exe",
    "ayugram.exe",
    "zoom.exe",
    "skype.exe",
    "ms-teams.exe",
];

/// Programs that can cover the whole screen without being a game.
const NOT_GAMES: &[&str] = &[
    "acrobat",
    "adobe premiere pro",
    "afterfx",
    "applicationframehost",
    "arc",
    "ayugram",
    "blender",
    "brave",
    "browser",
    "capcut",
    "chatgpt",
    "chrome",
    "chromium",
    "claude",
    "code",
    "cursor",
    "devenv",
    "discord",
    "dwm",
    "epicgameslauncher",
    "excel",
    "explorer",
    "figma",
    "firefox",
    "flameshot",
    "foobar2000",
    "gamebar",
    "greenshot",
    "idea64",
    "jellyfinmediaplayer",
    "kodi",
    "librewolf",
    "lightshot",
    "lively",
    "lockapp",
    "logonui",
    "medal",
    "microsoft.media.player",
    "mpc-be64",
    "mpc-hc",
    "mpc-hc64",
    "mpv",
    "ms-teams",
    "msedge",
    "msedgewebview2",
    "mstsc",
    "notion",
    "nvidia app",
    "nvidia overlay",
    "obs64",
    "obsidian",
    "opera",
    "photos",
    "photoshop",
    "playnite.fullscreenapp",
    "plex",
    "potplayer",
    "potplayermini64",
    "powerpnt",
    "powershell",
    "replay",
    "resolve",
    "rustdesk",
    "anydesk",
    "parsecd",
    "screenclippinghost",
    "searchhost",
    "sharex",
    "shellexperiencehost",
    "slack",
    "smplayer",
    "snippingtool",
    "spotify",
    "startmenuexperiencehost",
    "steam",
    "steamwebhelper",
    "stremio",
    "teams",
    "telegram",
    "textinputhost",
    "thorium",
    "vivaldi",
    "vlc",
    "vmware",
    "vmware-view",
    "virtualboxvm",
    "wallpaper32",
    "wallpaper64",
    "waterfox",
    "whatsapp",
    "windowsterminal",
    "winword",
    "wmplayer",
    "yandex",
    "zen",
    "zoom",
];

/// Folders that only hold games.
const GAME_FOLDERS: &[&str] = &[
    "\\steamapps\\common\\",
    "\\epic games\\",
    "\\riot games\\",
    "\\gog galaxy\\games\\",
    "\\gog games\\",
    "\\xboxgames\\",
    "\\battle.net\\",
    "\\origin games\\",
    "\\ea games\\",
    "\\ubisoft game launcher\\games\\",
    "\\wargaming.net\\",
    "\\lesta\\",
];

#[derive(Clone, PartialEq, Debug)]
pub struct Game {
    pub window: HWND,
    pub process: u32,
    pub name: String,
    /// The file name in lowercase, such as `cs2`.
    pub program: String,
}

unsafe impl Send for Game {}

impl Game {
    pub fn is_running(&self) -> bool {
        unsafe {
            let mut process = 0;
            IsWindow(Some(self.window)).as_bool() && GetWindowThreadProcessId(self.window, Some(&mut process)) != 0 && process == self.process
        }
    }

    pub fn is_in_front(&self) -> bool {
        unsafe { GetForegroundWindow() == self.window }
    }
}

/// The game in front, if there is one.
pub fn in_front() -> Option<Game> {
    unsafe {
        let window = GetForegroundWindow();
        if window.is_invalid() {
            return None;
        }
        let mut process = 0;
        GetWindowThreadProcessId(window, Some(&mut process));
        if process == 0 || process == GetCurrentProcessId() {
            return None;
        }
        let path = path_of(process)?;
        let program = path.file_stem()?.to_string_lossy().to_lowercase();
        if NOT_GAMES.contains(&program.as_str()) {
            return None;
        }
        let folder = path.to_string_lossy().to_lowercase();
        let known = GAME_FOLDERS.iter().any(|f| folder.contains(f)) && !program.contains("launcher") && is_large(window);
        (known || covers_screen(window)).then(|| Game { window, process, name: name_of(&path, window), program })
    }
}

unsafe fn is_large(window: HWND) -> bool {
    let mut r = RECT::default();
    unsafe { GetClientRect(window, &mut r).is_ok() && r.right >= 800 && r.bottom >= 600 }
}

unsafe fn covers_screen(window: HWND) -> bool {
    unsafe {
        // A maximized program has a title bar.
        if GetWindowLongW(window, GWL_STYLE) as u32 & WS_CAPTION.0 == WS_CAPTION.0 {
            return false;
        }
        let (mut r, mut m) = (RECT::default(), MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() });
        if GetWindowRect(window, &mut r).is_err() || !GetMonitorInfoW(MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST), &mut m).as_bool() {
            return false;
        }
        let s = m.rcMonitor;
        r.left <= s.left && r.top <= s.top && r.right >= s.right && r.bottom >= s.bottom
    }
}

pub fn path_of(process: u32) -> Option<PathBuf> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process).ok()?;
        let (mut text, mut length) = ([0u16; 1024], 1024);
        let found = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, PWSTR(text.as_mut_ptr()), &mut length);
        let _ = CloseHandle(handle);
        found.ok()?;
        Some(String::from_utf16_lossy(&text[..length as usize]).into())
    }
}

/// A name for people: what Steam calls the game, what its file says, or the title of its window.
fn name_of(path: &Path, window: HWND) -> String {
    static KNOWN: Mutex<Option<HashMap<PathBuf, String>>> = Mutex::new(None);
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    let known = known.get_or_insert_with(HashMap::new);
    if let Some(name) = known.get(path) {
        return name.clone();
    }
    let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let good = |n: &String| n.trim().len() > 1 && !n.to_lowercase().contains("unreal") && !n.to_lowercase().contains("bootstrap");
    let name = steam_name(path)
        .or_else(|| description(path).filter(good))
        .or_else(|| {
            let mut text = [0u16; 256];
            let n = unsafe { GetWindowTextW(window, &mut text) };
            Some(String::from_utf16_lossy(&text[..n as usize])).filter(good)
        })
        .unwrap_or(stem);
    let name = replay_core::files::clean(&name.replace(['™', '®', '©'], ""));
    known.insert(path.into(), name.clone());
    name
}

/// Steam keeps a small text file for every game with its name and folder.
fn steam_name(path: &Path) -> Option<String> {
    let common = path.ancestors().find(|p| {
        p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("common"))
            && p.parent().is_some_and(|s| s.file_name().is_some_and(|n| n.eq_ignore_ascii_case("steamapps")))
    })?;
    let folder = path.strip_prefix(common).ok()?.components().next()?.as_os_str().to_string_lossy().to_lowercase();
    for e in std::fs::read_dir(common.parent()?).ok()?.flatten() {
        if !e.file_name().to_string_lossy().starts_with("appmanifest_") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(e.path()) else { continue };
        if value(&text, "installdir").is_some_and(|d| d.to_lowercase() == folder) {
            return value(&text, "name");
        }
    }
    None
}

/// `"key"   "value"` in Valve's text files.
pub fn value(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let mut parts = l.split('"').skip(1).step_by(2);
        (parts.next()?.eq_ignore_ascii_case(key)).then(|| parts.next().map(|v| v.replace("\\\\", "\\")))?
    })
}

fn description(path: &Path) -> Option<String> {
    unsafe {
        let file = HSTRING::from(path);
        let size = GetFileVersionInfoSizeW(&file, None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(&file, None, size, data.as_mut_ptr() as _).ok()?;
        let (mut p, mut n) = (std::ptr::null_mut(), 0);
        VerQueryValueW(data.as_ptr() as _, w!("\\VarFileInfo\\Translation"), &mut p, &mut n).ok().ok()?;
        if n < 4 {
            return None;
        }
        let (lang, page) = (*(p as *const u16), *(p as *const u16).add(1));
        for field in ["ProductName", "FileDescription"] {
            let key = HSTRING::from(format!("\\StringFileInfo\\{lang:04x}{page:04x}\\{field}"));
            if VerQueryValueW(data.as_ptr() as _, &key, &mut p, &mut n).as_bool() && n > 1 {
                let text = String::from_utf16_lossy(std::slice::from_raw_parts(p as *const u16, n as usize)).trim_matches(['\0', ' ']).to_string();
                if !text.is_empty() {
                    return Some(text);
                }
            }
        }
        None
    }
}

/// Every running program: id, parent, file name in lowercase.
pub fn programs() -> Vec<(u32, u32, String)> {
    let mut list = Vec::new();
    unsafe {
        let Ok(all) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return list };
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(all, &mut e).is_ok();
        while more {
            list.push((e.th32ProcessID, e.th32ParentProcessID, crate::gpu::text(&e.szExeFile).to_lowercase()));
            more = Process32NextW(all, &mut e).is_ok();
        }
        let _ = CloseHandle(all);
    }
    list
}

/// The first process of a program, above all its helpers. 0 when it does not run.
pub fn find_process(names: &[&str]) -> u32 {
    root_process(&programs(), names)
}

/// Share one process snapshot between simultaneous track refreshes.
pub(crate) fn root_process(all: &[(u32, u32, String)], names: &[&str]) -> u32 {
    for name in names.iter().filter(|n| !n.is_empty()) {
        let own: Vec<_> = all.iter().filter(|p| p.2 == *name).collect();
        if let Some(root) = own.iter().find(|p| !own.iter().any(|o| o.0 == p.1)) {
            return root.0;
        }
    }
    0
}

/// Other recorders that take time from the game when they run as well.
pub const RECORDERS: &[(&str, &[&str])] = &[
    ("Medal", &["medal.exe", "medalencoder.exe"]),
    ("OBS", &["obs64.exe", "obs32.exe"]),
    ("Overwolf", &["overwolf.exe", "overwolfbrowser.exe", "overwolfhelper.exe", "overwolfhelper64.exe"]),
    ("SteelSeries Moments", &["moments.exe"]),
    ("Action!", &["action.exe"]),
    ("Bandicam", &["bdcam.exe"]),
];

pub fn recorders() -> Vec<&'static str> {
    let all = programs();
    let mut list: Vec<&'static str> = RECORDERS.iter().filter(|(_, files)| all.iter().any(|p| files.contains(&p.2.as_str()))).map(|r| r.0).collect();
    if xbox::is_on() {
        list.push(xbox::NAME);
    }
    list
}

/// The overlay of NVIDIA has an instant replay of its own, but does not tell others whether it is on.
pub fn has_nvidia_overlay() -> bool {
    find_process(&["nvidia overlay.exe", "nvidia share.exe"]) != 0
}

/// Windows can record every game in the background as well, without a window or a program that could be closed.
mod xbox {
    use windows::Win32::System::Registry::*;
    use windows::core::{PCWSTR, w};

    pub const NAME: &str = "Xbox Game Bar";
    const KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\GameDVR");

    fn value(name: PCWSTR) -> Option<u32> {
        let (mut v, mut size) = (0u32, 4u32);
        unsafe { RegGetValueW(HKEY_CURRENT_USER, KEY, name, RRF_RT_REG_DWORD, None, Some(&mut v as *mut u32 as _), Some(&mut size)) }.is_ok().then_some(v)
    }

    pub fn is_on() -> bool {
        value(w!("HistoricalCaptureEnabled")) == Some(1) && value(w!("AppCaptureEnabled")) != Some(0)
    }
}

/// Asks them to close, as the X of their window does.
pub fn close_recorders(names: &[&str]) {
    unsafe extern "system" fn ask(window: HWND, ids: LPARAM) -> windows::core::BOOL {
        unsafe {
            let mut id = 0;
            GetWindowThreadProcessId(window, Some(&mut id));
            if (*(ids.0 as *const Vec<u32>)).contains(&id) && IsWindowVisible(window).as_bool() {
                let _ = PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        true.into()
    }
    let files: Vec<&str> = RECORDERS.iter().filter(|r| names.contains(&r.0)).flat_map(|r| r.1.iter().copied()).collect();
    let ids: Vec<u32> = programs().into_iter().filter(|p| files.contains(&p.2.as_str())).map(|p| p.0).collect();
    let _ = unsafe { EnumWindows(Some(ask), LPARAM(&ids as *const _ as isize)) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steam_files_are_read() {
        let root = std::env::temp_dir().join(format!("replay-steam-{}", std::process::id()));
        let game = root.join("steamapps").join("common").join("Counter-Strike Global Offensive").join("game").join("bin");
        std::fs::create_dir_all(&game).unwrap();
        std::fs::write(
            root.join("steamapps").join("appmanifest_730.acf"),
            "\"AppState\"\n{\n\t\"appid\"\t\t\"730\"\n\t\"name\"\t\t\"Counter-Strike 2\"\n\t\"installdir\"\t\t\"Counter-Strike Global Offensive\"\n}\n",
        )
        .unwrap();
        assert_eq!(steam_name(&game.join("cs2.exe")).as_deref(), Some("Counter-Strike 2"));
        assert_eq!(steam_name(Path::new("C:\\Windows\\notepad.exe")), None);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn files_describe_themselves() {
        let name = description(Path::new("C:\\Windows\\explorer.exe")).unwrap();
        assert!(name.contains("Windows"), "{name}");
        assert!(programs().iter().any(|p| p.0 == std::process::id()));
        assert_eq!(find_process(&["no-such-program.exe"]), 0);
    }
}
