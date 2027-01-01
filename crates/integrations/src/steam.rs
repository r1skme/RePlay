//! Finds games of Steam and puts the small file into them that makes them report what happens (Game State Integration,
//! an official interface by Valve). Nothing else of the game is touched.

use std::io;
use std::path::{Path, PathBuf};
use windows::Win32::System::Registry::*;
use windows::core::w;

fn steam() -> Option<PathBuf> {
    let (mut text, mut size) = ([0u16; 512], 1024u32);
    let found = unsafe { RegGetValueW(HKEY_CURRENT_USER, w!("Software\\Valve\\Steam"), w!("SteamPath"), RRF_RT_REG_SZ, None, Some(text.as_mut_ptr() as _), Some(&mut size)) };
    found.is_ok().then(|| String::from_utf16_lossy(&text[..text.iter().position(|c| *c == 0).unwrap_or(0)]).into())
}

/// Every folder with a library, from Steam's own list.
fn libraries(steam: &Path) -> Vec<PathBuf> {
    let text = std::fs::read_to_string(steam.join("steamapps").join("libraryfolders.vdf")).unwrap_or_default();
    let mut list = vec![steam.to_path_buf()];
    for l in text.lines() {
        let mut parts = l.split('"').skip(1).step_by(2);
        if parts.next() == Some("path")
            && let Some(p) = parts.next()
        {
            list.push(p.replace("\\\\", "\\").into());
        }
    }
    list
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Title {
    Cs2,
    Dota2,
}

impl Title {
    /// The part of the address the game writes to.
    pub fn key(self) -> &'static str {
        match self {
            Title::Cs2 => "cs2",
            Title::Dota2 => "dota2",
        }
    }

    fn folder(self) -> &'static str {
        match self {
            Title::Cs2 => "steamapps\\common\\Counter-Strike Global Offensive\\game\\csgo\\cfg",
            Title::Dota2 => "steamapps\\common\\dota 2 beta\\game\\dota\\cfg",
        }
    }

    fn file(self, cfg: &Path) -> PathBuf {
        match self {
            Title::Cs2 => cfg.join("gamestate_integration_replay.cfg"),
            Title::Dota2 => cfg.join("gamestate_integration").join("gamestate_integration_replay.cfg"),
        }
    }

    fn data(self) -> &'static [&'static str] {
        match self {
            Title::Cs2 => &["provider", "map", "round", "player_id", "player_state", "player_weapons", "player_match_stats"],
            Title::Dota2 => &["provider", "map", "player", "hero"],
        }
    }
}

pub fn text(title: Title, port: u16, token: &str) -> String {
    let data: String = title.data().iter().map(|d| format!("        \"{d}\" \"1\"\n")).collect();
    format!(
        "\"RePlay\"\n{{\n    \"uri\" \"http://127.0.0.1:{port}/gsi/{}\"\n    \"timeout\" \"2.0\"\n    \"buffer\" \"0.0\"\n    \"throttle\" \"0.1\"\n    \"heartbeat\" \"30.0\"\n    \"auth\"\n    {{\n        \"token\" \"{token}\"\n    }}\n    \"data\"\n    {{\n{data}    }}\n}}\n",
        title.key()
    )
}

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Put {
    NotFound,
    /// The game only reads it when it starts.
    Written,
    Already,
}

pub fn install(title: Title, port: u16, token: &str) -> io::Result<Put> {
    match steam() {
        Some(s) => install_in(&libraries(&s), title, port, token),
        None => Ok(Put::NotFound),
    }
}

fn install_in(libraries: &[PathBuf], title: Title, port: u16, token: &str) -> io::Result<Put> {
    let wanted = text(title, port, token);
    let mut result = Put::NotFound;
    for cfg in libraries.iter().map(|l| l.join(title.folder())).filter(|c| c.is_dir()) {
        let file = title.file(&cfg);
        if std::fs::read_to_string(&file).is_ok_and(|t| t == wanted) {
            if result == Put::NotFound {
                result = Put::Already;
            }
            continue;
        }
        std::fs::create_dir_all(file.parent().unwrap())?;
        std::fs::write(&file, &wanted)?;
        result = Put::Written;
    }
    Ok(result)
}

/// Leaves the game as it was.
pub fn remove(title: Title) {
    for l in steam().iter().flat_map(|s| libraries(s)) {
        let file = title.file(&l.join(title.folder()));
        if file.exists() {
            let _ = std::fs::remove_file(file);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_goes_into_every_library_that_has_the_game() {
        let root = std::env::temp_dir().join(format!("replay-gsi-{}", std::process::id()));
        let (main, other) = (root.join("Steam"), root.join("Games"));
        std::fs::create_dir_all(main.join("steamapps")).unwrap();
        std::fs::create_dir_all(other.join(Title::Cs2.folder())).unwrap();
        let escaped = other.to_string_lossy().replace('\\', "\\\\");
        std::fs::write(main.join("steamapps").join("libraryfolders.vdf"), format!("\"libraryfolders\"\n{{\n\t\"1\"\n\t{{\n\t\t\"path\"\t\t\"{escaped}\"\n\t\t\"apps\"\n\t\t{{\n\t\t\t\"730\"\t\t\"1\"\n\t\t}}\n\t}}\n}}\n")).unwrap();
        let list = libraries(&main);
        assert_eq!(list, [main.clone(), other.clone()]);
        assert_eq!(install_in(&list, Title::Cs2, 47823, "abc").unwrap(), Put::Written);
        assert_eq!(install_in(&list, Title::Cs2, 47823, "abc").unwrap(), Put::Already);
        assert_eq!(install_in(&list, Title::Dota2, 47823, "abc").unwrap(), Put::NotFound);
        let text = std::fs::read_to_string(Title::Cs2.file(&other.join(Title::Cs2.folder()))).unwrap();
        assert!(text.contains("http://127.0.0.1:47823/gsi/cs2") && text.matches('{').count() == text.matches('}').count());
        std::fs::remove_dir_all(root).unwrap();
    }
}
