//! Settings. Every field has a default, so older and newer files always load.

use crate::paths;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Config {
    pub lang: Lang,
    pub theme: Theme,
    pub autostart: bool,
    pub first_run_done: bool,
    /// Look for a newer version once a day, when the window is opened.
    pub updates: bool,
    pub replay: Replay,
    pub video: Video,
    pub audio: Audio,
    pub keys: BTreeMap<Action, Option<Key>>,
    pub output: Output,
    pub shots: Shots,
    pub notices: Notices,
    pub integrations: Integrations,
    pub share: Share,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            lang: Lang::Auto,
            theme: Theme::System,
            autostart: false,
            first_run_done: false,
            updates: true,
            replay: Replay::default(),
            video: Video::default(),
            audio: Audio::default(),
            keys: Action::ALL.iter().map(|a| (*a, a.default_key())).collect(),
            output: Output::default(),
            shots: Shots::default(),
            notices: Notices::default(),
            integrations: Integrations::default(),
            share: Share::default(),
        }
    }
}

macro_rules! choices {
    ($(#[$m:meta])* $name:ident { $first:ident $(, $other:ident)* $(,)? }) => {
        $(#[$m])*
        #[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default, PartialOrd, Ord, Hash)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { #[default] $first $(, $other)* }
        impl $name { pub const ALL: &'static [$name] = &[$name::$first $(, $name::$other)*]; }
    };
}

choices!(Lang { Auto, Ru, En });
choices!(Theme { System, Dark, Light });
choices!(
    /// When the replay runs.
    Run { Always, InGame, Manual }
);
choices!(
    /// Where the replay is kept.
    Keep { Auto, Memory, Disk }
);
choices!(CodecWish { Auto, H264, Hevc, Av1 });
choices!(Quality { High, Light, Balanced, Max, Lossless, Custom });
choices!(Method { Auto, Wgc, Duplication });
choices!(Fit { Keep, Stretch });
choices!(Hdr { ToSdr, Hdr10 });
choices!(Container { Mp4, Mkv, Mov });
choices!(SoundCodec { Aac, Flac, Pcm });
choices!(ShotFormat { Png, Jpg });
choices!(
    /// What one sound track holds.
    Source { System, Game, Chat, Mic, App }
);
choices!(Corner { TopRight, TopLeft, BottomRight, BottomLeft });

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Replay {
    pub run: Run,
    pub seconds: u32,
    /// The second hotkey saves only this much.
    pub short_seconds: u32,
    pub keep: Keep,
    pub folder: Option<PathBuf>,
    /// For a replay on a disk. 0 for no limit.
    pub limit_gb: u32,
    /// A recording that is started by hand begins this much earlier.
    pub lead_in: u32,
}

impl Default for Replay {
    fn default() -> Self {
        Replay { run: Run::Always, seconds: 60, short_seconds: 30, keep: Keep::Auto, folder: None, limit_gb: 0, lead_in: 0 }
    }
}

/// The longest replay: a day.
pub const LONGEST_REPLAY: u32 = 24 * 3600;

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(rename_all = "snake_case")]
pub enum Target {
    /// The screen of the game, or the main one.
    #[default]
    Auto,
    /// Only the window of the game. Nothing else gets into the video, not even after Alt+Tab.
    Game,
    /// A certain screen, by its device path.
    Screen(String),
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug, Default)]
#[serde(rename_all = "snake_case")]
pub enum Size {
    #[default]
    Native,
    /// As high as this, as wide as the shape needs.
    Height(u32),
    Exact(u32, u32),
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Video {
    pub target: Target,
    pub size: Size,
    pub fit: Fit,
    pub fps: u32,
    /// Repeats pictures so that the file has the same number every second.
    pub constant: bool,
    pub codec: CodecWish,
    pub quality: Quality,
    /// For `Quality::Custom`.
    pub mbps: u32,
    pub ten_bit: bool,
    pub hdr: Hdr,
    pub cursor: bool,
    /// Keep an editable local mouse track instead of drawing the cursor.
    pub guide: bool,
    pub method: Method,
    /// Lets the recording go before the game on the graphics card.
    pub priority: bool,
    /// The name of an encoder for tests, such as `h264_mf`.
    pub encoder: String,
}

impl Default for Video {
    fn default() -> Self {
        Video {
            target: Target::Auto,
            size: Size::Native,
            fit: Fit::Keep,
            fps: 60,
            constant: true,
            codec: CodecWish::Auto,
            quality: Quality::High,
            mbps: 50,
            ten_bit: false,
            hdr: Hdr::ToSdr,
            cursor: true,
            guide: false,
            method: Method::Auto,
            priority: false,
            encoder: String::new(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Track {
    pub source: Source,
    pub on: bool,
    /// Percent.
    pub volume: u32,
    /// An endpoint id for a microphone or an output, empty for the default one.
    pub device: String,
    /// A file name such as `spotify.exe` for `Source::App`.
    pub app: String,
}

impl Default for Track {
    fn default() -> Self {
        Track { source: Source::System, on: true, volume: 100, device: String::new(), app: String::new() }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Audio {
    pub tracks: Vec<Track>,
    /// Puts every source on a track of its own after the mix.
    pub separate: bool,
    /// Writes the separate tracks as sound files next to the video as well.
    pub files: bool,
    pub codec: SoundCodec,
    pub kbps: u32,
    /// Leaves quiet noise out of the microphone.
    pub mic_gate: bool,
}

impl Default for Audio {
    fn default() -> Self {
        let track = |source, on| Track { source, on, ..Default::default() };
        Audio {
            tracks: vec![track(Source::System, true), track(Source::Mic, false), track(Source::Game, false), track(Source::Chat, false)],
            separate: true,
            files: false,
            codec: SoundCodec::Aac,
            kbps: 192,
            mic_gate: false,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Output {
    pub folder: PathBuf,
    pub container: Container,
    pub by_game: bool,
    /// Markers become chapters that players can jump to.
    pub chapters: bool,
}

impl Default for Output {
    fn default() -> Self {
        Output { folder: paths::videos().join("RePlay"), container: Container::Mp4, by_game: true, chapters: true }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Shots {
    /// Let the user review the capture before saving or copying anything.
    pub annotate: bool,
    /// Keep screenshots together directly under the library.
    pub subfolder: bool,
    pub format: ShotFormat,
    pub clipboard: bool,
    pub save: bool,
    pub cursor: bool,
}

impl Default for Shots {
    fn default() -> Self {
        Shots { annotate:false,subfolder:false, format: ShotFormat::Png, clipboard: false, save: true, cursor: false }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Notices {
    pub show: bool,
    pub corner: Corner,
    /// Percent, 0 for silence.
    pub sound: u32,
}

impl Default for Notices {
    fn default() -> Self {
        Notices { show: true, corner: Corner::TopRight, sound: 50 }
    }
}

/// What a saved moment from a game looks like.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Highlights {
    pub on: bool,
    /// Kills in one round or one streak that are worth a clip.
    pub kills: u32,
    /// Saves a clip for every moment. Otherwise it only sets markers.
    pub save: bool,
    pub before: u32,
    pub after: u32,
    /// Also saves one-off moments of the game, such as a knife kill or an ace.
    pub special: bool,
}

impl Default for Highlights {
    fn default() -> Self {
        Highlights { on: false, kills: 3, save: true, before: 8, after: 4, special: true }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(default)]
pub struct Integrations {
    pub cs2: Highlights,
    pub dota2: Highlights,
    pub lol: Highlights,
    /// A marker whenever the player shouts or laughs. Works in every game, because it only listens to the microphone.
    pub reactions: bool,
    pub api: Api,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Api {
    pub on: bool,
    pub port: u16,
    pub token: String,
}

impl Default for Api {
    fn default() -> Self {
        Api { on: false, port: 47823, token: String::new() }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Share {
    /// Copies for chats are made smaller than this.
    pub limit_mb: u32,
    /// A Discord webhook. Only used when the user sends a clip.
    pub discord: String,
}

impl Default for Share {
    fn default() -> Self {
        Share { limit_mb: 10, discord: String::new() }
    }
}

choices!(Action {
    Save,
    SaveShort,
    Record,
    Pause,
    Replay,
    Marker,
    Shot,
    ShotRegion,
    ShotWindow,
    ShotAll,
    ShotRepeat,
    ShotMarkup,
    ShotPin,
    ShotText,
    ShotScroll,
    ShotTimer,
    Mic,
    Share,
    Open,
});

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub struct Key {
    /// 1 Alt, 2 Ctrl, 4 Shift, 8 Win, as in `RegisterHotKey`.
    pub mods: u32,
    pub code: u32,
}

pub const ALT: u32 = 1;
pub const CTRL: u32 = 2;
pub const SHIFT: u32 = 4;
pub const WIN: u32 = 8;

impl Action {
    pub fn default_key(self) -> Option<Key> {
        let (mods, f) = match self {
            Action::Save => (CTRL, 10),
            Action::SaveShort => (CTRL | SHIFT, 10),
            Action::Record => (CTRL, 9),
            Action::Pause => (CTRL | SHIFT, 9),
            Action::Replay => (CTRL, 8),
            Action::Share => (CTRL, 7),
            Action::Mic => (CTRL, 6),
            Action::Marker => (CTRL, 11),
            Action::Shot => (CTRL, 12),
            Action::ShotRegion => (CTRL | SHIFT, 12),
            Action::Open|Action::ShotWindow|Action::ShotAll|Action::ShotRepeat|Action::ShotMarkup|Action::ShotPin|Action::ShotText|Action::ShotScroll|Action::ShotTimer => return None,
        };
        Some(Key { mods, code: 0x6F + f })
    }
}

impl Config {
    pub fn load() -> Self {
        let path = paths::config_file();
        match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<Config>(&text) {
                Ok(mut c) => {
                    c.repair();
                    c
                }
                Err(e) => {
                    crate::log!("Settings can't be read ({e}). Using new ones, the old file is kept as config.bad.json.");
                    let _ = std::fs::copy(&path, path.with_extension("bad.json"));
                    Config::default()
                }
            },
            Err(_) => Config::default(),
        }
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = paths::config_file();
        std::fs::create_dir_all(path.parent().unwrap())?;
        // A power cut in the middle must not cost the settings.
        let temporary = path.with_extension("new");
        std::fs::write(&temporary, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(temporary, path)
    }

    /// Numbers from a file edited by hand, and everything that a newer version added.
    pub fn repair(&mut self) {
        self.replay.seconds = self.replay.seconds.clamp(5, LONGEST_REPLAY);
        self.replay.short_seconds = self.replay.short_seconds.clamp(5, 3600);
        self.replay.lead_in = self.replay.lead_in.min(600);
        self.video.fps = self.video.fps.clamp(5, 500);
        self.video.mbps = self.video.mbps.clamp(1, 2000);
        self.video.size = match self.video.size {
            Size::Height(h) => Size::Height(h.clamp(144, 8640) & !1),
            Size::Exact(w, h) => Size::Exact(w.clamp(128, 16384) & !1, h.clamp(128, 16384) & !1),
            s => s,
        };
        self.audio.kbps = self.audio.kbps.clamp(64, 512);
        for t in &mut self.audio.tracks {
            t.volume = t.volume.min(400);
        }
        for s in [Source::System, Source::Mic, Source::Game, Source::Chat] {
            if !self.audio.tracks.iter().any(|t| t.source == s) {
                self.audio.tracks.push(Track { source: s, on: false, ..Default::default() });
            }
        }
        // Players and the chunk format can hold more, but nobody finds track 9.
        self.audio.tracks.truncate(8);
        for a in Action::ALL {
            self.keys.entry(*a).or_insert_with(|| a.default_key());
        }
        for h in [&mut self.integrations.cs2, &mut self.integrations.dota2, &mut self.integrations.lol] {
            h.kills = h.kills.clamp(1, 5);
            h.before = h.before.clamp(2, 60);
            h.after = h.after.clamp(1, 30);
        }
        self.share.limit_mb = self.share.limit_mb.clamp(4, 4000);
        self.notices.sound = self.notices.sound.min(100);
    }

    /// Seconds the buffer has to hold, which is more than the replay when a game integration needs it.
    pub fn buffer_seconds(&self) -> u32 {
        let games = [&self.integrations.cs2, &self.integrations.dota2, &self.integrations.lol];
        // A round with an ace can take two minutes from the first kill to the last.
        let needed = if games.iter().any(|h| h.on && h.save) { 150 } else { 0 };
        self.replay.seconds.max(needed).max(self.replay.lead_in)
    }
}

/// The name of a key for people, such as `Ctrl+Shift+F10`.
pub fn key_name(k: Key) -> String {
    let mut text = String::new();
    for (bit, name) in [(CTRL, "Ctrl+"), (SHIFT, "Shift+"), (ALT, "Alt+"), (WIN, "Win+")] {
        if k.mods & bit != 0 {
            text.push_str(name);
        }
    }
    text + &match k.code {
        c @ 0x70..=0x87 => format!("F{}", c - 0x6F),
        c @ (0x30..=0x39 | 0x41..=0x5A) => char::from_u32(c).unwrap().to_string(),
        c @ 0x60..=0x69 => format!("Num {}", c - 0x60),
        0x6A => "Num *".into(),
        0x6B => "Num +".into(),
        0x6D => "Num -".into(),
        0x6E => "Num .".into(),
        0x6F => "Num /".into(),
        0x08 => "Backspace".into(),
        0x09 => "Tab".into(),
        0x0D => "Enter".into(),
        0x13 => "Pause".into(),
        0x14 => "Caps Lock".into(),
        0x1B => "Esc".into(),
        0x20 => "Space".into(),
        0x21 => "Page Up".into(),
        0x22 => "Page Down".into(),
        0x23 => "End".into(),
        0x24 => "Home".into(),
        0x25 => "←".into(),
        0x26 => "↑".into(),
        0x27 => "→".into(),
        0x28 => "↓".into(),
        0x2C => "Print Screen".into(),
        0x2D => "Insert".into(),
        0x2E => "Delete".into(),
        0x91 => "Scroll Lock".into(),
        0xBA => ";".into(),
        0xBB => "=".into(),
        0xBC => ",".into(),
        0xBD => "-".into(),
        0xBE => ".".into(),
        0xBF => "/".into(),
        0xC0 => "~".into(),
        0xDB => "[".into(),
        0xDC => "\\".into(),
        0xDD => "]".into(),
        0xDE => "'".into(),
        c => format!("#{c:02X}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survives_a_round_trip() {
        let mut c = Config::default();
        c.video.target = Target::Screen("\\\\?\\DISPLAY#1".into());
        c.video.size = Size::Exact(2560, 1440);
        c.keys.insert(Action::Save, None);
        let back: Config = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert_eq!(c, back);
    }

    #[test]
    fn old_and_broken_numbers_are_repaired() {
        let mut c: Config = serde_json::from_str(r#"{"replay":{"seconds":999999},"video":{"fps":9000,"size":{"exact":[1921,99999]}},"audio":{"tracks":[]},"keys":{},"unknown":1}"#).unwrap();
        c.repair();
        assert_eq!((c.replay.seconds, c.video.fps, c.video.size), (LONGEST_REPLAY, 500, Size::Exact(1920, 16384)));
        assert_eq!(c.audio.tracks.len(), 4);
        assert_eq!(c.keys[&Action::Save], Action::Save.default_key());
    }

    #[test]
    fn default_keys_differ_and_have_names() {
        let keys: Vec<_> = Action::ALL.iter().filter_map(|a| a.default_key()).collect();
        for (n, k) in keys.iter().enumerate() {
            assert!(!keys[..n].contains(k));
        }
        assert_eq!(key_name(Action::SaveShort.default_key().unwrap()), "Ctrl+Shift+F10");
    }
}
