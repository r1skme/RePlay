//! Local-only favorites, notes and in-app renames. No writes to a movie,
//! screenshot, project or shared folder when the user labels a clip.
use super::Clip;
use replay_core::{files, tr};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    time::SystemTime,
};

const CAP: u64 = 8 * 1024 * 1024;

#[derive(Clone, Copy, Serialize, Deserialize, Default, PartialEq, Debug)]
struct Stamp {
    changed: i64,
    bytes: u64,
}

impl From<&Clip> for Stamp {
    fn from(c: &Clip) -> Self {
        Self { changed: c.changed, bytes: c.bytes }
    }
}

#[derive(Clone, Serialize, Deserialize, Default, PartialEq, Debug)]
pub struct Label {
    stamp: Stamp,
    pub favorite: bool,
    pub tags: Vec<String>,
    pub note: String,
}

impl Label {
    pub fn text(&self) -> String {
        self.tags.join(", ")
    }

    fn empty(&self) -> bool {
        !self.favorite && self.tags.is_empty() && self.note.is_empty()
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Alias {
    to: PathBuf,
    stamp: Stamp,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Data {
    labels: HashMap<PathBuf, Label>,
    aliases: HashMap<PathBuf, Alias>,
}

#[derive(Default)]
pub struct Catalog {
    data: Data,
    path: Option<PathBuf>,
    saved: Option<SystemTime>,
    unreadable: bool,
    pub revision: u64,
}

fn read(path: &Path) -> io::Result<Option<(Data, SystemTime)>> {
    let meta = match path.metadata() {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !meta.is_file() || meta.len() > CAP {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let data = serde_json::from_slice(&std::fs::read(path)?)?;
    Ok(Some((data, meta.modified()?)))
}

fn failed() -> String {
    tr("Не удалось сохранить пометки библиотеки. Проверьте папку данных RePlay.", "Could not save the library notes. Check the RePlay data folder.").into()
}

impl Catalog {
    pub fn open(path: PathBuf) -> Self {
        let mut this = Self::default();
        match read(&path) {
            Ok(Some((data, stamp))) => {
                this.data = data;
                this.saved = Some(stamp);
            }
            Ok(None) => {}
            Err(_) => {
                this.unreadable = true;
                replay_core::log!("Could not read the local media catalog, keeping the original intact");
            }
        }
        this.path = Some(path);
        this
    }

    pub fn has_labels(&self) -> bool {
        !self.data.labels.is_empty()
    }

    pub fn get(&self, c: &Clip) -> Option<&Label> {
        self.data.labels.get(&c.path).filter(|v| v.stamp == Stamp::from(c))
    }

    pub fn favorite(&self, c: &Clip) -> bool {
        self.get(c).is_some_and(|v| v.favorite)
    }

    fn change(&mut self, edit: impl FnOnce(&mut Data)) -> Result<(), String> {
        if self.unreadable {
            return Err(failed());
        }
        let mut data = self.data.clone();
        edit(&mut data);
        if let Some(path) = &self.path {
            // A second instance or a user's external edit wins.
            if path.metadata().and_then(|m| m.modified()).ok() != self.saved {
                return Err(
                    tr("Пометки изменились в другой программе. Откройте RePlay заново.", "The catalog changed outside this window. Reopen RePlay.").into()
                );
            }
            let bytes = serde_json::to_vec(&data).map_err(|_| failed())?;
            if bytes.len() as u64 > CAP {
                return Err(tr("Лимит пометок библиотеки исчерпан", "Library note storage is full").into());
            }
            if let Some(folder) = path.parent() {
                std::fs::create_dir_all(folder).map_err(|_| failed())?;
            }
            files::replace_document(path, &bytes).map_err(|_| failed())?;
            self.saved = path.metadata().and_then(|m| m.modified()).ok();
        }
        self.data = data;
        self.revision = self.revision.wrapping_add(1);
        Ok(())
    }

    fn update(&mut self, clips: &[&Clip], apply: impl Fn(&mut Label)) -> Result<(), String> {
        self.change(|data| {
            for c in clips.iter().copied() {
                let stamp = Stamp::from(c);
                let mut label = data.labels.remove(&c.path).filter(|v| v.stamp == stamp).unwrap_or(Label { stamp, ..Default::default() });
                apply(&mut label);
                if !label.empty() {
                    data.labels.insert(c.path.clone(), label);
                }
            }
        })
    }

    pub fn star(&mut self, clips: &[&Clip], value: bool) -> Result<(), String> {
        self.update(clips, |label| label.favorite = value)
    }

    pub fn label(&mut self, c: &Clip, tags: &str, note: &str) -> Result<(), String> {
        let mut unique = std::collections::HashSet::new();
        let tags: Vec<String> = tags
            .split([',', ';', '\n'])
            .map(|s| s.trim().trim_start_matches('#').trim())
            .filter(|s| !s.is_empty() && unique.insert(s.to_lowercase()))
            .map(String::from)
            .collect();
        let note = note.trim();
        if tags.len() > 12 || tags.iter().any(|s| s.chars().count() > 40) || note.chars().count() > 300 {
            return Err(tr("До 12 тегов по 40 знаков и 300 знаков в заметке.", "Up to 12 tags of 40 characters and 300 characters for the note.").into());
        }
        self.update(&[c], |label| {
            label.tags.clone_from(&tags);
            label.note = note.into();
        })
    }

    pub fn renamed(&mut self, c: &Clip, to: &Path) -> Result<(), String> {
        let stamp = Stamp::from(c);
        self.change(|data| {
            data.labels.remove(to);
            if let Some(label) = data.labels.remove(&c.path).filter(|v| v.stamp == stamp) {
                data.labels.insert(to.into(), label);
            }
            // Flatten repeated renames and avoid loops when an old name is reused.
            data.aliases.remove(to);
            for alias in data.aliases.values_mut().filter(|v| v.to == c.path && v.stamp == stamp) {
                alias.to = to.into();
            }
            data.aliases.insert(c.path.clone(), Alias { to: to.into(), stamp });
        })
    }

    /// Only follow an explicit rename within the same directory, for a
    /// missing source whose target still has the expected size and mtime.
    pub fn resolve(&self, path: &Path) -> PathBuf {
        if let Some(alias) = self.data.aliases.get(path)
            && alias.to.parent() == path.parent()
            && matches!(path.try_exists(), Ok(false))
            && let Some(c) = super::read_clip(&alias.to, "")
            && alias.stamp == Stamp::from(&c)
        {
            return alias.to.clone();
        }
        path.to_path_buf()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrupted_catalog_is_preserved_and_replaced_media_loses_old_notes() {
        let root = std::env::temp_dir().join(format!("replay-notes-{}-{}", std::process::id(), files::unix_ms()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("library.json");
        let video = root.join("video.mp4");
        std::fs::write(&video, b"sample").unwrap();
        let clip = super::super::read_clip(&video, "").unwrap();
        std::fs::write(&path, b"unreadable").unwrap();
        assert!(Catalog::open(path.clone()).star(&[&clip], true).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"unreadable");
        std::fs::remove_file(&path).unwrap();
        let mut catalog = Catalog::open(path.clone());
        catalog.star(&[&clip], true).unwrap();
        catalog.label(&clip, "#Тест, тест, один", "пример").unwrap();
        let loaded = Catalog::open(path.clone());
        assert!(loaded.favorite(&clip));
        assert_eq!(loaded.get(&clip).unwrap().tags, ["Тест", "один"]);
        assert!(catalog.label(&clip, "", &"Я".repeat(301)).is_err());
        std::fs::write(&video, b"different").unwrap();
        assert!(catalog.get(&super::super::read_clip(&video, "").unwrap()).is_none());
        std::fs::remove_file(video).unwrap();
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
}
