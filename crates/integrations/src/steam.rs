//! Finds games of Steam and puts the small file into them that makes them report what happens (Game State Integration,
//! an official interface by Valve). Nothing else of the game is touched.

use std::io;
use std::path::{Path, PathBuf};
use windows::Win32::System::Registry::*;
use windows::core::w;

fn steam() -> Option<PathBuf> {
    // Unit tests exercise explicit temporary roots, never a real Steam install.
    if cfg!(test) {
        return None;
    }
    let (mut text, mut size) = ([0u16; 512], 1024u32);
    let found = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, w!("Software\\Valve\\Steam"), w!("SteamPath"), RRF_RT_REG_SZ, None, Some(text.as_mut_ptr() as _), Some(&mut size))
    };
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
            let library = PathBuf::from(p.replace("\\\\", "\\"));
            if library.is_absolute() && !list.iter().any(|e| e.as_os_str().eq_ignore_ascii_case(library.as_os_str())) {
                list.push(library);
            }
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

/// Recognise exactly the files emitted by this program, including the
/// earlier release. A user's additions belong to them, even with this name.
fn owned(title: Title, s: &str) -> Option<String> {
    let rest = s.split_once("\"uri\" \"http://127.0.0.1:")?.1;
    let port = rest.split_once('/')?.0.parse::<u16>().ok()?;
    let token = s.split_once("\"token\" \"")?.1.split_once('"')?.0;
    if token.len() != 32 || !token.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    (text(title, port, token) == s).then(|| token.to_owned())
}

fn existing(path: &Path, title: Title) -> io::Result<Option<(String, String)>> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let foreign = || {
        io::Error::new(
            io::ErrorKind::AlreadyExists,
            replay_core::tr(
                "Файл gamestate_integration_replay.cfg изменён вручную. Сохраните его под другим именем и повторите.",
                "Custom gamestate_integration_replay.cfg preserved. Rename it before retrying.",
            ),
        )
    };
    if !metadata.is_file() || metadata.len() > 8192 {
        return Err(foreign());
    }
    let raw = std::fs::read_to_string(path)?;
    let token = owned(title, &raw).ok_or_else(foreign)?;
    Ok(Some((raw, token)))
}

/// Game secrets are deliberately independent of the optional control API.
/// Preserve the game's own key across launches and migrate the old shared key.
pub fn install(title: Title, port: u16, api_token: &str) -> io::Result<(Put, String)> {
    match steam() {
        Some(s) => install_in(&libraries(&s), title, port, api_token),
        None => Ok((Put::NotFound, String::new())),
    }
}

fn install_in(libraries: &[PathBuf], title: Title, port: u16, api_token: &str) -> io::Result<(Put, String)> {
    use replay_core::files;
    let mut files = vec![];
    let mut game_key = None;
    for cfg in libraries.iter().map(|p| p.join(title.folder())).filter(|p| p.is_dir()) {
        let path = title.file(&cfg);
        let data = existing(&path, title)?;
        if let Some((_, key)) = &data
            && key != api_token
            && game_key.is_none()
        {
            game_key = Some(key.clone());
        }
        files.push((path, data));
    }
    if files.is_empty() {
        return Ok((Put::NotFound, String::new()));
    }
    let token = game_key.unwrap_or_else(crate::new_token);
    let wanted = text(title, port, &token);
    let mut result = Put::Already;
    for (path, previous) in files {
        if let Some((raw, _)) = &previous
            && *raw == wanted
        {
            continue;
        }
        std::fs::create_dir_all(path.parent().unwrap())?;
        if previous.is_some() {
            if existing(&path, title)? != previous {
                return Err(io::Error::from(io::ErrorKind::AlreadyExists));
            }
            files::replace_document(&path, wanted.as_bytes())?;
        } else {
            let stage = files::Pending::new(&path)?;
            std::fs::write(stage.path(), &wanted)?;
            stage.publish()?;
        }
        result = Put::Written;
    }
    Ok((result, token))
}

fn remove_in(libraries: &[PathBuf], title: Title) {
    for l in libraries {
        let file = title.file(&l.join(title.folder()));
        if matches!(existing(&file, title), Ok(Some(_))) {
            let _ = std::fs::remove_file(file);
        }
    }
}
/// Never delete a user's own configuration on disable or uninstall.
pub fn remove(title: Title) {
    if let Some(s) = steam() {
        remove_in(&libraries(&s), title);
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
        std::fs::write(
            main.join("steamapps").join("libraryfolders.vdf"),
            format!("\"libraryfolders\"\n{{\n\t\"1\"\n\t{{\n\t\t\"path\"\t\t\"{escaped}\"\n\t\t\"apps\"\n\t\t{{\n\t\t\t\"730\"\t\t\"1\"\n\t\t}}\n\t}}\n}}\n"),
        )
        .unwrap();
        let list = libraries(&main);
        assert_eq!(list, [main.clone(), other.clone()]);
        assert_eq!(install_in(&list, Title::Cs2, 47823, "abc").unwrap().0, Put::Written);
        assert_eq!(install_in(&list, Title::Cs2, 47823, "abc").unwrap().0, Put::Already);
        assert_eq!(install_in(&list, Title::Dota2, 47823, "abc").unwrap().0, Put::NotFound);
        let text = std::fs::read_to_string(Title::Cs2.file(&other.join(Title::Cs2.folder()))).unwrap();
        assert!(text.contains("http://127.0.0.1:47823/gsi/cs2") && text.matches('{').count() == text.matches('}').count());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn isolate_game_credentials_rotate_owned_files_and_keep_manual_edits() {
        let root = std::env::temp_dir().join(format!("replay-ownership-{}", std::process::id()));
        let folders = std::slice::from_ref(&root);
        let api = crate::new_token();
        for title in [Title::Cs2, Title::Dota2] {
            let folder = root.join(title.folder());
            let file = title.file(&folder);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            // The earlier release shared its API token with Steam.
            std::fs::write(&file, text(title, 47000, &api)).unwrap();
            let (state, key) = install_in(folders, title, 47000, &api).unwrap();
            assert_eq!(state, Put::Written);
            assert_ne!(key, api);
            assert_eq!(std::fs::read_to_string(&file).unwrap(), text(title, 47000, &key));
            let (state, key2) = install_in(folders, title, 47001, &api).unwrap();
            assert_eq!(state, Put::Written);
            assert_eq!(key2, key);
            assert_eq!(install_in(folders, title, 47001, "").unwrap().0, Put::Already);
            let personal = format!("{}// personal change\n", text(title, 47001, &key));
            std::fs::write(&file, &personal).unwrap();
            assert_eq!(install_in(folders, title, 47002, &api).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
            remove_in(folders, title);
            assert_eq!(std::fs::read_to_string(&file).unwrap(), personal);
            std::fs::write(&file, text(title, 47001, &key)).unwrap();
            remove_in(folders, title);
            assert!(!file.exists());
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
