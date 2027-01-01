//! Crash recovery keeps only the edit list, not a copy of the recording.
//! The scratch document is independent of any project the user explicitly saved.
use super::*;
use crate::app::Dialog;
use project::Document;
use std::time::{Duration, Instant, SystemTime};

const WAIT: Duration = Duration::from_millis(1200);
const MAX_DOCUMENT: usize = 8 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Draft {
    baseline: Option<Snapshot>,
    persisted: Option<Snapshot>,
    pending: Option<Instant>,
    current: Option<(PathBuf, SystemTime)>,
    menu: Vec<PathBuf>,
}

fn folder() -> PathBuf {
    replay_core::paths::cache().join("drafts")
}

fn ours(path: &Path) -> bool {
    path.parent() == Some(folder().as_path()) && path.file_name().is_some_and(|name| name.to_string_lossy().starts_with("draft-")) && project::is_project(path)
}

fn stamp(path: &Path) -> Option<SystemTime> {
    path.metadata().ok()?.modified().ok()
}

fn recent() -> Vec<(PathBuf, SystemTime)> {
    let mut paths = Vec::new();
    for item in std::fs::read_dir(folder()).into_iter().flatten().flatten() {
        let path = item.path();
        if ours(&path)
            && item.file_type().is_ok_and(|f| f.is_file())
            && let Some(t) = stamp(&path)
        {
            paths.push((path, t));
        }
    }
    paths.sort_unstable_by_key(|p| std::cmp::Reverse(p.1));
    paths.truncate(12);
    paths
}

impl Draft {
    fn forget(&mut self) {
        if let Some((path, when)) = self.current.take()
            && ours(&path)
            && stamp(&path) == Some(when)
        {
            let _ = std::fs::remove_file(path);
        }
        self.persisted = None;
    }
    pub(super) fn new_assembly(&mut self) {
        self.baseline = None;
        self.changed();
    }
    pub(super) fn renamed(&mut self, map: impl Fn(&Path) -> PathBuf) {
        for state in self.baseline.iter_mut().chain(&mut self.persisted) {
            state.map_sources(&map);
        }
    }

    pub(super) fn changed(&mut self) {
        self.pending = Some(Instant::now() + WAIT);
    }
}

impl Editor {
    /// The latest successful recovery document for this timeline.
    pub fn recovery_path(&self) -> Option<&Path> {
        self.draft.current.as_ref().map(|p| p.0.as_path())
    }

    pub(super) fn begin_draft(&mut self, origin: Option<&Path>) {
        let state = self.snapshot();
        self.draft = Draft::default();
        if let Some(path) = origin.filter(|p| ours(p)) {
            self.draft.current = stamp(path).map(|t| (path.to_owned(), t));
            self.draft.persisted = Some(state);
            self.project = None;
            self.loaded_project = None;
        } else {
            self.draft.baseline = Some(state);
        }
    }

    pub(super) fn saved_document(&mut self) {
        self.draft.forget();
        self.begin_draft(None);
    }

    fn same_edits(&self, state: &Snapshot) -> bool {
        self.draft.baseline.as_ref().is_some_and(|original| original.same_edits(state))
    }

    fn flush_draft(&mut self, enabled: bool) -> Result<(), String> {
        self.draft.pending = None;
        if self.parts.is_empty() {
            return Ok(());
        }
        let state = self.snapshot();
        if self.same_edits(&state) {
            self.draft.forget();
            return Ok(());
        }
        let previous = self.draft.current.as_ref().filter(|(p, t)| ours(p) && stamp(p) == Some(*t)).map(|p| p.0.clone());
        if previous.is_some() && self.draft.persisted.as_ref().is_some_and(|last| last.same_edits(&state)) {
            return Ok(());
        }
        if !enabled {
            return Err(String::new());
        }
        let doc = Document { version: 1, montage: state.clone(), position: self.time() };
        let write = || -> std::io::Result<PathBuf> {
            let data = serde_json::to_vec(&doc)?;
            if data.len() > MAX_DOCUMENT {
                return Err(std::io::Error::other(tr("Слишком большой проект", "Project is too large")));
            }
            let parent = folder();
            std::fs::create_dir_all(&parent)?;
            if let Some(dest) = previous {
                files::replace_document(&dest, &data)?;
                return Ok(dest);
            }
            let name = files::clean(&self.parts[0].path.file_stem().unwrap_or_default().to_string_lossy());
            let title = format!("draft-{}-{} - {}", files::unix_ms(), std::process::id(), name.chars().take(68).collect::<String>());
            let dest = files::free(&parent, &title, "replay.json");
            let temp = files::Pending::new(&dest)?;
            std::fs::write(temp.path(), &data)?;
            temp.publish()?;
            Ok(dest)
        };
        let saved = write().map_err(|e| e.to_string())?;
        self.draft.current = stamp(&saved).map(|t| (saved, t));
        self.draft.persisted = Some(state);
        Ok(())
    }

    pub(crate) fn autosave(&mut self, s: &mut Shared, ui: &mut Ui) {
        if !s.c.remember_edits {
            return;
        }
        let Some(target) = self.draft.pending else {
            return;
        };
        let left = target.saturating_duration_since(Instant::now());
        if !left.is_zero() || ui.i.down {
            let ms = (left.as_millis() as u32 + 1).max(150);
            ui.s.later = Some(ui.s.later.unwrap_or(ms).min(ms));
        } else if let Err(e) = self.flush_draft(true) {
            s.complain(format!("{} · {e}", tr("Черновик не сохранён", "Draft could not be saved")));
        }
    }

    /// Called before replacing the edit list or letting the window close.
    pub(crate) fn protect(&mut self, s: &mut Shared, next: Option<(Vec<PathBuf>, bool)>) -> bool {
        match self.flush_draft(s.c.remember_edits) {
            Ok(()) => true,
            Err(why) => {
                s.dialog = Some(Dialog::Project { next, why });
                self.pause();
                s.waker.wake();
                false
            }
        }
    }

    pub(crate) fn discard_edits(&mut self) {
        self.draft.forget();
        self.begin_draft(None);
    }

    pub(super) fn drafts_menu(&mut self, ui: &mut Ui, s: &mut Shared, button: Rect, compact: bool) {
        let label = tr("Черновики", "Drafts");
        let show = if compact {
            ui.icon_button(id("draft history", 0), button, '\u{e81c}', label)
        } else {
            ui.button(id("draft history", 0), button, label, Some('\u{e81c}'), Kind::Ghost)
        };
        let popup = id("draft picker", 0);
        if show {
            let mut items = Vec::new();
            self.draft.menu.clear();
            for (path, when) in recent() {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                let plain = name.split_once(" - ").map_or(name.as_ref(), |x| x.1).trim_end_matches(".replay.json");
                let seconds = when.elapsed().unwrap_or_default().as_secs();
                let age = if seconds < 60 {
                    tr("сейчас", "now").to_owned()
                } else if seconds < 86400 {
                    let d = i18n::duration(seconds / 60 * 60);
                    format!("{d} {}", tr("назад", "ago"))
                } else {
                    format!("{} {}", seconds / 86400, tr("дн. назад", "days ago"))
                };
                items.push(format!("{plain} · {age}"));
                self.draft.menu.push(path);
            }
            if items.is_empty() {
                s.say(tr("Черновиков пока нет", "No drafts yet"));
            } else {
                items.push("-".into());
                items.push(tr("Открыть папку черновиков", "Open drafts folder").into());
                ui.open_menu(popup, button, items, usize::MAX);
            }
        }
        if let Some(n) = ui.chosen(popup) {
            if let Some(path) = self.draft.menu.get(n).cloned() {
                s.go = Some(Go::Edit(vec![path]));
            } else {
                crate::clips::launch(&folder());
            }
        }
    }
}
