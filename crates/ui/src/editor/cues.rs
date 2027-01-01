//! The voice and background lanes use the final programme clock. Retiming
//! individual pictures must not stretch, pitch-shift or reorder speech.
use super::*;

pub(super) fn spec() -> (&'static str, &'static str) {
    (tr("Звук или видео", "Audio or video files"), "*.wav;*.mp3;*.flac;*.m4a;*.aac;*.ogg;*.oga;*.opus;*.mp4;*.mkv;*.webm;*.mov;*.avi;*.m4v")
}
pub(super) fn short() -> &'static str {
    tr("Аудиофайл короче фрагмента в проекте. Выберите исходную запись.", "The audio file is too short for this edit. Choose the original recording.")
}
fn full() -> &'static str {
    tr("В проект можно добавить до 96 звуковых фрагментов.", "The timeline supports up to 96 audio clips.")
}
fn occupied() -> &'static str {
    tr("Здесь уже есть звук на этой дорожке. Выберите свободное место.", "This track is occupied here. Choose an empty spot on the timeline.")
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CueEdit {
    Remove,
    Duplicate,
    Start,
    End,
    Split,
}

/// Same-lane clips cannot overlap. Keep the other lane independent.
pub(super) fn bounds(cues: &[Cue], role: Role, at: f64, ignore: Option<usize>, total: f64) -> (f64, f64) {
    let mut prev = 0_f64;
    let mut next = total;
    for (i, c) in cues.iter().enumerate().filter(|(_, c)| c.role == role) {
        if Some(i) != ignore {
            if c.end() <= at + 1e-7 {
                prev = prev.max(c.end());
            } else {
                next = next.min(c.at);
            }
        }
    }
    (prev, next)
}

pub(super) fn fit(cues: &[Cue], mut cue: Cue, total: f64) -> Result<Cue, &'static str> {
    if cues.len() >= dub::MAX_CUES {
        return Err(full());
    }
    let (_, next) = bounds(cues, cue.role, cue.at, None, total);
    let gap = next - cue.at;
    if gap < 0.01 {
        return Err(occupied());
    }
    cue.to = cue.to.min(cue.from + gap);
    if !cue.valid() {
        return Err(short());
    }
    Ok(cue)
}

fn adjust(cues: &mut Vec<Cue>, i: usize, action: CueEdit, t: f64, total: f64) -> Result<Option<usize>, &'static str> {
    let old = cues[i].clone();
    if action == CueEdit::Remove {
        cues.remove(i);
        return Ok(None);
    }
    if action == CueEdit::Duplicate {
        let mut copy = old.clone();
        copy.at = old.end();
        let copy = fit(cues, copy, total)?;
        if copy.seconds() + 0.00001 < old.seconds() {
            return Err(occupied());
        }
        cues.push(copy);
        return Ok(Some(cues.len() - 1));
    }
    if t - old.at < 0.005 || old.end() - t < 0.005 {
        return Err(tr("Поставьте курсор внутри выбранного звука.", "Place the playhead inside the selected audio clip."));
    }
    let source = old.from + (t - old.at);
    let tail = Cue { at: t, from: source, ..old };
    match action {
        CueEdit::Start => cues[i] = tail,
        CueEdit::End => cues[i].to = source,
        CueEdit::Split => {
            if cues.len() >= dub::MAX_CUES {
                return Err(full());
            }
            cues[i].to = source;
            cues.insert(i + 1, tail);
            return Ok(Some(i + 1));
        }
        _ => unreachable!(),
    }
    Ok(Some(i))
}

impl Editor {
    pub(super) fn pick_sound(&self, s: &Shared, role: Role, at: f64, path: Option<PathBuf>) {
        let owner = s.waker;
        let folder = self.first().path.parent().map(Path::to_owned).unwrap_or_else(|| s.c.output.folder.clone());
        let inbox = self.import.clone();
        self.pause();
        s.aside(
            move || {
                let path = path.or_else(|| crate::settings::pick_path(owner.handle(), &folder, false, &[spec()]))?;
                Some(dub::inspect(&path).map(|duration| Cue::new(path, role, at, duration)))
            },
            move |s, result| match result {
                Some(Ok(clip)) => inbox.lock().unwrap().push(assets::Asset::Audio(clip)),
                Some(Err(e)) => s.complain(e.to_string()),
                None => {}
            },
        );
    }

    pub(super) fn add_cue(&mut self, mut cue: Cue, s: &mut Shared) {
        let total = length(&self.parts);
        // Dropping at the end of the movie places the clip flush with its end.
        if cue.at >= total - 0.01 {
            cue.at = (total - cue.seconds()).max(0.);
        }
        let cue = match fit(&self.effects.cues, cue, total) {
            Ok(clip) => clip,
            Err(message) => {
                s.complain(message);
                return;
            }
        };
        self.remember();
        self.selected_cue = Some(self.effects.cues.len());
        self.panel = Panel::Audio;
        let at = cue.at;
        self.effects.cues.push(cue);
        self.player.tell(Cmd::Gains(self.mix()));
        self.pause_at(at);
        if self.effects.audio == AudioMode::Silent {
            s.say(tr("Звук добавлен. При экспорте звук пока отключён.", "Clip added. Export audio is still muted."));
        }
    }

    pub(super) fn cue_index(&self) -> Option<usize> {
        self.selected_cue.filter(|&i| self.panel == Panel::Audio && i < self.effects.cues.len())
    }

    /// Inside the inspector, the pointer gesture already owns the undo step.
    pub(super) fn cue_action(&mut self, action: CueEdit, time: f64) {
        let Some(i) = self.cue_index() else { return };
        let total = length(&self.parts);
        match adjust(&mut self.effects.cues, i, action, time, total) {
            Ok(selected) => {
                self.selected_cue = selected;
                let at = if action == CueEdit::Duplicate { self.effects.cues[selected.unwrap()].at } else { time };
                self.pause_at(at.min(total));
            }
            Err(message) => self.warning = Some(message.into()),
        }
    }

    pub(super) fn edit_cue(&mut self, action: CueEdit, time: f64) -> bool {
        if self.cue_index().is_none() {
            return false;
        }
        let before = self.snapshot();
        self.cue_action(action, time);
        if before != self.snapshot() {
            self.record_change(before);
            self.player.tell(Cmd::Gains(self.mix()));
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn clip(role: Role, at: f64) -> Cue {
        Cue::new("voice.wav".into(), role, at, 3.)
    }

    #[test]
    fn inserts_split_and_delete_keep_both_lanes_disjoint() {
        let mut cues = vec![clip(Role::Voice, 2.), clip(Role::Background, 2.)];
        let start = fit(&cues, clip(Role::Voice, 0.), 8.).unwrap();
        assert_eq!(start.end(), 2.);
        cues.push(start);
        assert!(fit(&cues, clip(Role::Voice, 2.2), 9.).is_err());
        assert!(fit(&cues, clip(Role::Background, 1.), 9.).is_ok());
        assert_eq!(adjust(&mut cues, 0, CueEdit::Split, 3., 8.), Ok(Some(1)));
        assert_eq!((cues[0].to, cues[1].from, cues[1].at, cues[1].end()), (1., 1., 3., 5.));
        assert!(adjust(&mut cues, 0, CueEdit::Duplicate, 2., 8.).is_err());
        assert!(adjust(&mut cues, 1, CueEdit::Duplicate, 3., 8.).is_ok());
        assert_eq!(adjust(&mut cues, 1, CueEdit::Start, 3.5, 8.), Ok(Some(1)));
        assert_eq!(adjust(&mut cues, 1, CueEdit::End, 4., 8.), Ok(Some(1)));
        assert_eq!((cues[1].at, cues[1].from, cues[1].to), (3.5, 1.5, 2.));
        assert!(dub::valid(&cues));
        assert_eq!(adjust(&mut cues, 1, CueEdit::Remove, 4., 8.), Ok(None));
        assert!(dub::valid(&cues));
    }
}
