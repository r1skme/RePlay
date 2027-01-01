//! One program with several roles, chosen by its first word. The recorder stays in memory and is small; the window, the
//! editor and everything else are processes of their own that take their memory with them when they close.
//!
//! - nothing, `--clip <files>`, `--clips`, `--settings`, `--tools`, `--displays`: the window
//! - `--mini`: a floating controller for the existing recorder
//! - `--engine`: the recorder in the tray
//! - --region, --markup and --pin receive a capture through stdin
//! - --annotate <path> opens an existing screenshot in the editor.
//! - `--share <clip>`: a copy for chats, without a window
//! - `--folder`: opens the folder with the clips
//! - `--report <file>`: writes the diagnostics report
//! - `--uninstall`, `--silent`, `--pack`: see `setup`

#![windows_subsystem = "windows"]

mod setup;

use replay_core::config::Config;
use replay_core::ipc::{self, Answer, Command};
use replay_core::moment::Moment;
use replay_core::{i18n, log, paths, tr};
use replay_engine::control::{self, Act, Control, Handle, Outside};
use replay_engine::pipe::Server;
use replay_engine::{picture, shell};
use replay_integrations::{Hub, Recorder};
use replay_ui::{app, clips, region, window};
use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONWARNING, MB_OK, MB_SETFOREGROUND, MessageBoxW};
use windows::core::{HSTRING, w};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() {
    log::catch_panics();
    replay_engine::keep_com();
    let words: Vec<String> = std::env::args_os().skip(1).map(|w| w.to_string_lossy().into_owned()).collect();
    let word = |n: usize| words.get(n).cloned().unwrap_or_default();
    let done = match word(0).as_str() {
        "--display-frame" => replay_engine::shot::separate::serve(),
        "--mini" => is_complete().and_then(|_| replay_ui::mini::run(open)),
        "--engine" => is_complete().and_then(|_| engine(word(1) == "--again")),
        "--region" | "--region-edit" | "--region-text" | "--region-pin" | "--region-scroll" | "--region-gif" | "--colour" | "--ruler" | "--markup"
        | "--pin" => replay_engine::shot::receive(std::io::stdin().lock()).map_err(|e| e.to_string()).and_then(|(s, origin)| match word(0).as_str() {
            "--region" => region::run(s, origin, word(1), ipc::ShotMode::Area),
            "--region-edit" => region::run(s, origin, word(1), ipc::ShotMode::Markup),
            "--region-text" => region::run(s, origin, word(1), ipc::ShotMode::Text),
            "--region-pin" => region::run(s, origin, word(1), ipc::ShotMode::Pin),
            "--region-gif" => region::run(s, origin, word(1), ipc::ShotMode::Gif),
            "--region-scroll" => region::run(s, origin, word(1), ipc::ShotMode::Scroll),
            "--pin" => replay_ui::annotate::pin(s),
            "--colour" | "--ruler" => replay_ui::inspect::open(s, origin, word(0) == "--colour"),
            _ => replay_ui::annotate::run(s, word(1)),
        }),
        "--qr" => replay_ui::annotate::new_qr(),
        "--annotate" => replay_ui::annotate::from_path(Path::new(&word(1))),
        "--share" => share(Path::new(&word(1))),
        "--folder" => {
            let folder = Config::load().output.folder;
            let _ = std::fs::create_dir_all(&folder);
            clips::launch(&folder);
            Ok(())
        }
        "--report" => std::fs::write(word(1), replay_engine::diag::report(&Config::load(), |_| {})).map_err(|e| e.to_string()),
        "--pack" => setup::pack(Path::new(&word(1)), Path::new(&word(2))),
        "--verify-package" => setup::verify(Path::new(&word(1))),
        "--uninstall" => setup::ask_to_remove(),
        "--remove" => setup::remove_from(&words[1..]),
        "--silent" => setup::silent(),
        "" if setup::payload().is_some() => setup::run(),
        _ => is_complete().and_then(|_| show(words)),
    };
    if let Err(e) = done {
        log!("{e}");
        std::process::exit(1);
    }
}

/// Nothing can be recorded without the libraries next to the program. Says so at once instead of failing later.
fn is_complete() -> Result<(), String> {
    let missing = replay_av::missing();
    if missing.is_empty() {
        return Ok(());
    }
    i18n::set(Config::load().lang);
    let text = tr(
        "Рядом с replay.exe нет папки «av» с библиотеками, без них запись не работает.\n\nЕсли вы открыли программу прямо из архива, распакуйте его целиком. Если скопировали только replay.exe, скопируйте и папку «av» или поставьте RePlay-Setup.",
        "The folder \"av\" with the libraries is not next to replay.exe. Nothing can be recorded without them.\n\nIf you opened the program inside of an archive, extract all of it first. If you only copied replay.exe, copy the folder \"av\" too, or use RePlay-Setup.",
    );
    unsafe { MessageBoxW(None, &HSTRING::from(text), w!("RePlay"), MB_OK | MB_ICONWARNING | MB_SETFOREGROUND) };
    Err(format!("Missing libraries: {}", missing.join(", ")))
}

/// Starts another part of the program.
fn open(words: &[String]) {
    let started = std::env::current_exe().and_then(|exe| std::process::Command::new(exe).args(words).spawn());
    if let Err(e) = started {
        log!("{words:?} did not start: {e}");
    }
}

fn show(mut words: Vec<String>) -> Result<(), String> {
    // Files from "Open with".
    if words.first().is_some_and(|w| !w.starts_with("--")) {
        words.insert(0, "--clip".into());
    }
    if std::env::var_os("REPLAY_HOME").is_some() && std::env::var_os("REPLAY_TEST_HIDDEN").is_some() && std::env::var_os("REPLAY_TEST_SILENT").is_some() {
        // Never activate a pre-existing window or register real hotkeys when
        // running a hidden native integration test.
        return app::run(words, |_| {}).map_err(|e| e.message());
    }
    if window::pass_on(app::CLASS, &words) {
        return Ok(());
    }
    if ipc::ask(&Command::Status).is_err() {
        open(&["--engine".into()]);
    }
    app::run(words, open).map_err(|e| e.message())
}

/// Gives the integrations their way into the recorder.
struct Bridge(Handle);

impl Recorder for Bridge {
    fn moment(&self, m: Moment) {
        self.0.tell(Act::Moment(m));
    }

    fn ask(&self, c: Command) -> Answer {
        self.0.ask(c)
    }

    fn states(&self, s: Vec<(String, String)>) {
        self.0.tell(Act::Integrations(s));
    }
}

fn engine(again: bool) -> Result<(), String> {
    let begin = Instant::now();
    let server = loop {
        match Server::new() {
            Ok(s) => break s,
            // The one that crashed is not quite gone yet.
            Err(_) if again && begin.elapsed() < Duration::from_secs(5) => std::thread::sleep(Duration::from_millis(100)),
            // Somebody else records already.
            Err(_) => return Ok(()),
        }
    };
    let c = Config::load();
    i18n::set(c.lang);
    log!("RePlay {VERSION} starts.");
    let (handle, acts) = control::handle();
    let shell = shell::create(handle.clone(), open).map_err(|e| e.message())?;
    shell.keys(Some(&c));

    // Looking for games and opening a port may take a moment, so it does not happen where the recording is decided.
    let (settings, changed) = channel::<Config>();
    let _ = settings.send(c.clone());
    let bridge = handle.clone();
    let _ = std::thread::Builder::new().name("integrations".into()).stack_size(1 << 19).spawn(move || {
        let mut hub = Hub::new(Box::new(Bridge(bridge)));
        loop {
            let c = if hub.watching() {
                match changed.recv_timeout(Duration::from_secs(8)) {
                    Ok(c) => c,
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        hub.expire();
                        continue;
                    }
                    Err(_) => break,
                }
            } else if let Ok(c) = changed.recv() {
                c
            } else {
                break;
            };
            let c = changed.try_iter().last().unwrap_or(c);
            autostart(c.autostart);
            hub.apply(&c);
        }
    });
    let answering = handle.clone();
    let _ = std::thread::Builder::new().name("pipe".into()).stack_size(1 << 19).spawn(move || server.run(move |c| answering.ask(c)));
    let outside = Outside {
        capture_exe: std::env::current_exe().ok(),
        frame: replay_engine::shot::forward,
        open,
        light: Box::new(move |l, tray| shell.light(l, tray)),
        keys: Box::new(move |c| shell.keys(c)),
        settings: Box::new(move |c| drop(settings.send(c.clone()))),
        quit: Box::new(move || shell.quit()),
    };
    let control = std::thread::Builder::new().name("control".into()).spawn(move || {
        let run = std::panic::AssertUnwindSafe(|| Control::new(c, handle, outside).suspended(shell.initially_suspended).run(acts));
        if std::panic::catch_unwind(run).is_err() {
            // A replay on the disk survives this, and the next one offers to save it.
            if begin.elapsed() > Duration::from_secs(60) {
                open(&["--engine".into(), "--again".into()]);
            }
            std::process::exit(1);
        }
    });
    shell::run();
    if let Ok(c) = control {
        let _ = c.join();
    }
    log!("RePlay ends.");
    Ok(())
}

/// Starts the recorder together with Windows, or not.
pub fn autostart(on: bool) {
    // Tests and programs on a stick leave no traces in Windows.
    if std::env::var_os("REPLAY_HOME").is_some() || paths::is_portable() && !on {
        return;
    }
    let (key, name) = (w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"), w!("RePlay"));
    unsafe {
        if on {
            let exe = std::env::current_exe().unwrap_or_default();
            let text: Vec<u16> = format!("\"{}\" --engine", exe.display()).encode_utf16().chain([0]).collect();
            let _ = RegSetKeyValueW(HKEY_CURRENT_USER, key, name, REG_SZ.0, Some(text.as_ptr() as _), text.len() as u32 * 2);
        } else {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, key, name);
        }
    }
}

/// Makes a clip small enough for a chat and copies it, while the game goes on.
fn share(clip: &Path) -> Result<(), String> {
    // Pressing the key twice must not do the work twice.
    let _one = unsafe { CreateMutexW(None, false, &HSTRING::from("RePlayShare")) };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        return Ok(());
    }
    let c = Config::load();
    i18n::set(c.lang);
    replay_ui::gently();
    let title = clip.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let made: Result<PathBuf, String> = clips::make_small(clip, &title, c.share.limit_mb, &mut |_| true);
    let copied = made.and_then(|p| picture::copy_files(std::slice::from_ref(&p)).map(|_| p).map_err(|e| e.message()));
    let (title, text, bad) = match &copied {
        Ok(p) => {
            let size = std::fs::metadata(p).map_or(0, |m| m.len());
            (
                tr("Клип скопирован", "The clip was copied"),
                format!("{}, {}", i18n::bytes(size), tr("вставьте в чат: Ctrl+V", "paste it into a chat: Ctrl+V")),
                false,
            )
        }
        Err(e) => (tr("Клип не скопирован", "The clip was not copied"), e.clone(), true),
    };
    let _ = ipc::ask(&Command::Tell { title: title.into(), text, bad });
    copied.map(|_| ())
}
