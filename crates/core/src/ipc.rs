//! What the window and the recorder say to each other. They are two processes: the window takes its memory with it when
//! it closes, and a crash in the editor can't end a recording. One JSON line there, one back, over a named pipe.

use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;

/// Every user of a PC has a pipe of their own.
pub fn pipe_name() -> String {
    let user: String = std::env::var("USERNAME").unwrap_or_default().chars().filter(|c| c.is_alphanumeric()).collect();
    // Isolated workspaces must not send commands to one another during
    // concurrent test runs. The pipe ACL still enforces access control.
    let test = std::env::var_os("REPLAY_HOME")
        .map(|path| {
            use std::hash::{DefaultHasher, Hash, Hasher};
            let mut id = DefaultHasher::new();
            path.hash(&mut id);
            format!("-test-{:016x}", id.finish())
        })
        .unwrap_or_default();
    format!(r"\\.\pipe\RePlay-{user}{test}")
}

/// Only explicit screenshot commands can capture other displays or the focused window.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum ShotMode {
    Default,
    Screen,
    Window,
    All,
    Area,
    Again,
    Markup,
    Pin,
    Text,
    Scroll,
    Gif,
    Ruler,
    Colour,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub struct Selection {
    pub origin: (i32, i32),
    pub size: (u32, u32),
    pub area: (u32, u32, u32, u32),
}

impl Selection {
    pub fn valid(&self) -> bool {
        let (x, y, w, h) = self.area;
        w > 0 && h > 0 && x.checked_add(w).is_some_and(|r| r <= self.size.0) && y.checked_add(h).is_some_and(|b| b <= self.size.1)
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Command {
    Status,
    /// The last `seconds`, or as many as the settings say.
    Save {
        seconds: Option<u32>,
        title: Option<String>,
    },
    /// Asynchronously keep the whole current buffer before a UI source change.
    KeepBeforeSwitch {
        ticket: i64,
    },
    Record,
    Pause,
    /// The persistent id, never the enumeration index. Stale buttons must
    /// not control a different output if a display is reconnected.
    Display {
        id: String,
        action: DisplayAction,
    },
    Replay,
    Marker {
        text: Option<String>,
    },
    Shot {
        region: bool,
    },
    Capture {
        mode: ShotMode,
        delay_ms: u32,
    },
    CancelCapture,
    Remember {
        selection: Selection,
    },
    Mic,
    Share {
        path: Option<PathBuf>,
    },
    /// The settings changed.
    Reload,
    /// Hotkeys rest while the user presses a new one.
    Keys {
        on: bool,
    },
    Recover {
        keep: bool,
    },
    Devices,
    /// A screenshot was taken by the window that chooses a part of the screen.
    Taken {
        path: Option<PathBuf>,
        #[serde(default)]
        copied: bool,
    },
    /// Shows a message, for parts of the program that are gone before anybody could read it.
    Tell {
        title: String,
        text: String,
        bad: bool,
    },
    Quit,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum Answer {
    Done,
    Status(Box<Status>),
    Devices(Devices),
    Failed { why: String },
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(default)]
pub struct Status {
    pub displays: Vec<DisplayStatus>,
    pub replay: bool,
    /// Replay is on but waits for its source.
    pub waiting: bool,
    /// A requested target is unavailable, e.g. a disconnected monitor.
    pub unavailable: String,
    pub recording: bool,
    /// Changes to the stream layout wait until the current file is closed.
    pub pending_settings: bool,
    pub paused: bool,
    pub recorded_secs: f64,
    pub recorded_bytes: u64,
    pub held_secs: f64,
    pub held_bytes: u64,
    pub on_disk: bool,
    pub game: String,
    pub source: String,
    pub source_size: (u32, u32),
    pub encoder: String,
    pub hardware: bool,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// The configured frame rate before any live overload protection.
    pub requested_fps: u32,
    /// Repeated slots are normal for a static screen or a slower display.
    pub repeated: u64,
    /// New pictures in the last second.
    pub fresh: f32,
    /// Since the start: pictures that were lost because the PC was too slow.
    pub lost: u64,
    pub total: u64,
    pub mbps: f32,
    /// Percent of the whole CPU, and bytes of memory of the recorder.
    pub cpu: f32,
    pub memory: u64,
    pub disk_free: u64,
    pub mic_on: bool,
    pub mic_level: f32,
    pub sound_level: f32,
    /// In enabled track order. Empty when the sound worker is idle.
    pub inputs: Vec<InputReading>,
    pub markers: u32,
    /// Seconds that a crash left behind.
    pub recoverable: f64,
    /// Hotkeys that another program holds.
    pub busy_keys: Vec<crate::config::Action>,
    pub problem: String,
    pub integrations: Vec<(String, String)>,
    /// Changes when a new clip is there.
    pub clips: u32,
    /// Ticket and first error (if any) after every part has been committed.
    pub checkpoint: Option<(i64, Option<String>)>,
    pub can_repeat: bool,
    pub capture_in_ms: u32,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum DisplayAction {
    Start,
    Finish,
    Pause,
    Resume,
    Save,
}
#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Debug)]
#[serde(default)]
pub struct DisplayStatus {
    pub id: String,
    pub recording: bool,
    pub paused: bool,
    pub recorded_secs: f64,
    pub recorded_bytes: u64,
    pub held_secs: f64,
    pub held_bytes: u64,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub encoder: String,
    pub source: String,
    pub lost: u64,
    pub repeated: u64,
    pub total: u64,
    pub mbps: f32,
}

#[derive(Serialize, Deserialize, Clone, Copy, Default, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum InputState {
    #[default]
    Waiting,
    Opening,
    Listening,
    Muted,
    IncludedInSystem,
    Unavailable,
}

#[derive(Serialize, Deserialize, Clone, Copy, Default, PartialEq, Debug)]
#[serde(default)]
pub struct InputReading {
    pub state: InputState,
    pub peak: f32,
    pub in_mix: bool,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(default)]
pub struct Devices {
    pub screens: Vec<Screen>,
    pub microphones: Vec<(String, String)>,
    pub outputs: Vec<(String, String)>,
    /// Encoders that open on this PC, best first.
    pub encoders: Vec<Encoder>,
    /// True only after a user-initiated capability test.
    pub tested: bool,
    pub card: String,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(default)]
pub struct Screen {
    /// Physical desktop origin, which can be negative on either axis.
    pub origin: (i32, i32),
    pub id: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub hz: u32,
    pub main: bool,
    pub hdr: bool,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(default)]
pub struct Encoder {
    pub name: String,
    pub codec: crate::ring::Codec,
    pub hardware: bool,
    pub ten_bit: bool,
    /// Zero means the driver limit is unknown. Never infer it from a smaller successful probe.
    pub max_width: u32,
}

/// Asks the recorder. Fails when it does not run.
pub fn ask(command: &Command) -> std::io::Result<Answer> {
    let mut pipe = open()?;
    let mut line = serde_json::to_vec(command)?;
    line.push(b'\n');
    pipe.write_all(&line)?;
    let mut answer = String::new();
    BufReader::new(pipe).read_line(&mut answer)?;
    Ok(serde_json::from_str(&answer)?)
}

fn open() -> std::io::Result<std::fs::File> {
    const BUSY: i32 = 231;
    let name = pipe_name();
    for _ in 0..50 {
        match std::fs::OpenOptions::new().read(true).write(true).open(&name) {
            Err(e) if e.raw_os_error() == Some(BUSY) => std::thread::sleep(std::time::Duration::from_millis(10)),
            other => return other,
        }
    }
    Err(std::io::ErrorKind::TimedOut.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_readable_json() {
        let text = serde_json::to_string(&Command::Save { seconds: Some(30), title: None }).unwrap();
        assert_eq!(text, r#"{"do":"save","seconds":30,"title":null}"#);
        let s = Answer::Status(Box::new(Status { replay: true, ..Default::default() }));
        assert_eq!(serde_json::from_str::<Answer>(&serde_json::to_string(&s).unwrap()).unwrap(), s);
    }
}
