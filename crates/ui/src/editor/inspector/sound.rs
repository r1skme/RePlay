use super::*;

impl Editor {
    pub(super) fn add_sound_menu(&self, ui: &mut Ui, s: &Shared, spot: Rect, time: f64) {
        if ui.icon_button(id("add audio", 0), spot, '\u{E710}', tr("Добавить аудиофайл", "Add audio file")) {
            ui.open_menu(
                id("audio role", 0),
                spot,
                vec![tr("Добавить озвучку…", "Add voice-over…").into(), tr("Добавить фон…", "Add background…").into()],
                usize::MAX,
            );
        }
        if let Some(n) = ui.chosen(id("audio role", 0)) {
            self.pick_sound(s, Role::ALL[n], time, None);
        }
    }

    pub(super) fn added_sounds(&mut self, ui: &mut Ui, s: &Shared, c: &mut Column, time: f64) {
        c.gap(ui);
        c.label(ui, tr("Звук из файла", "Audio from file"));
        let mut r = c.row(34.);
        let width = (r.w - 8.) * 0.5;
        for (n, role) in Role::ALL.into_iter().enumerate() {
            if ui.button_on(id("audio file", n), r.take_left(width), role.name(), Some('\u{E710}'), Kind::Plain, self.effects.cues.len() < dub::MAX_CUES) {
                self.pick_sound(s, role, time, None);
            }
            r.take_left(8.);
        }
        c.y += 6.;
        if self.effects.cues.is_empty() {
            c.note(
                ui,
                tr(
                    "Поставьте курсор в нужное место. Можно перетащить звуковой файл прямо в монтаж.",
                    "Place the playhead where the audio should start. You can also drop a sound file into the editor.",
                ),
            );
            return;
        }
        let mut clips: Vec<_> = self.effects.cues.iter().enumerate().collect();
        clips.sort_by(|(_, a), (_, b)| a.at.total_cmp(&b.at));
        for (i, cue) in clips {
            let label = format!("{}    {}", precise(cue.at), cue.path.file_name().unwrap_or_default().to_string_lossy());
            if ui.button(id("edit audio clip", i), c.row(31.), &label, None, Kind::Ghost) {
                self.selected_cue = Some(i);
                self.pause_at(cue.at.min(length(&self.parts)));
                ui.scroll_to(id("audio clip scroll", 0), 0.);
                ui.s.again = true;
            }
        }
    }

    pub(super) fn cue_panel(&mut self, ui: &mut Ui, s: &Shared, c: &mut Column, time: f64, i: usize) {
        let mut head = c.row(32.);
        self.add_sound_menu(ui, s, head.take_right(32.), time);
        if ui.button(id("audio master", 0), head.take_left(150.), tr("К микшеру", "Back to mixer"), Some('\u{E72B}'), Kind::Ghost) {
            self.selected_cue = None;
            ui.s.again = true;
            return;
        }
        let total = length(&self.parts);
        let cue = &self.effects.cues[i];
        let at = cue.at;
        let end = cue.end();
        let role = cue.role;
        if self.effects.audio == AudioMode::Silent {
            c.note(
                ui,
                tr(
                    "В микшере выбрано «Без звука». При экспорте эта дорожка не сохранится.",
                    "Export audio is muted in the mixer. This track won’t be included.",
                ),
            );
        }
        let list: Vec<_> =
            self.effects.cues.iter().map(|clip| format!("{}    {}", precise(clip.at), clip.path.file_name().unwrap_or_default().to_string_lossy())).collect();
        c.y += 6.;
        if let Some(n) = ui.dropdown(id("edit sound", 0), c.row(34.), &list, i) {
            self.selected_cue = Some(n);
            self.pause_at(self.effects.cues[n].at.min(total));
            ui.s.again = true;
            return;
        }
        let mut row = c.row(30.);
        let info = format!("{}  −  {}", precise(at), precise(end.min(total).max(at)));
        ui.c.text(row.take_right(155.), &info, Style::Small, ui.t.muted, Align::Right);
        ui.text(row, role.name(), Style::Strong, ui.t.text);
        if at >= total {
            c.note(
                ui,
                tr(
                    "За концом видео. Удлините монтаж или переместите звук в свободное место.",
                    "Past the end of the video. Extend the timeline or move the clip to an empty spot.",
                ),
            );
        } else if end > total + 0.00001 {
            c.note(ui, tr("Звук закончится вместе с видео.", "The audio will stop at the end of the movie."));
        }
        let cue = &mut self.effects.cues[i];
        c.percent(ui, "sound volume", tr("Громкость", "Volume"), &mut cue.volume, 0., 2.);
        if role == Role::Voice {
            c.percent(ui, "sound duck", tr("Тише во время речи", "Lower other audio"), &mut cue.duck, 0., 1.);
            c.note(ui, tr("Звук видео и фон будут тише, пока слышен голос.", "Reduce the video and background levels only while the voice is audible."));
        }
        let max = (cue.seconds() * 0.5).min(5.);
        let mut fade = cue.fade.min(max).sqrt() as f32;
        let label =
            if fade * fade < 0.1 { format!("{:.0} {}", fade * fade * 1000., tr("мс", "ms")) } else { format!("{} {}", decimal(fade * fade), tr("с", "s")) };
        if c.slide(ui, id("sound ramp", 0), tr("Плавный вход и выход", "Fade in and out"), &label, &mut fade, 0., max.sqrt() as f32) {
            cue.fade = ((fade * fade * 1000.).round() as f64 / 1000.).min(max);
        }
        let mut row = c.row(34.);
        let mid = (row.w - 6.) * 0.5;
        let inside = time - at >= 0.005 && end - time >= 0.005;
        for (key, label, action) in [(0, tr("Начало · I", "Start · I"), CueEdit::Start), (1, tr("Конец · O", "End · O"), CueEdit::End)] {
            if ui.button_on(id("sound trim", key), row.take_left(mid), label, None, Kind::Plain, inside) {
                self.cue_action(action, time);
                return;
            }
            row.take_left(6.);
        }
        c.y += 6.;
        let mut row = c.row(34.);
        if ui.icon_button(id("remove sound", 0), row.take_right(34.), '\u{E74D}', tr("Удалить звук · Del", "Remove sound · Del")) {
            self.cue_action(CueEdit::Remove, time);
            return;
        }
        if ui.icon_button(id("repeat sound", 0), row.take_right(34.), '\u{E8C8}', tr("Дублировать · Ctrl+D", "Duplicate · Ctrl+D")) {
            self.cue_action(CueEdit::Duplicate, time);
            return;
        }
        if ui.button_on(id("split sound", 0), row, tr("Разрезать · S", "Split · S"), Some('\u{E8C6}'), Kind::Plain, inside) {
            self.cue_action(CueEdit::Split, time);
            return;
        }
        c.gap(ui);
        let other = if role == Role::Voice { Role::Background } else { Role::Voice };
        let (_, next) = cues::bounds(&self.effects.cues, other, at, Some(i), total.max(end));
        let label = if role == Role::Voice {
            tr("Перенести на фон", "Move to background")
        } else {
            tr("Сделать озвучкой", "Move to voice-over")
        };
        if ui.button_on(id("sound swap role", 0), c.row(34.), label, Some('\u{E8AB}'), Kind::Plain, next >= end - 1e-7) {
            let clip = &mut self.effects.cues[i];
            clip.role = other;
            if other == Role::Voice && clip.duck == 0. {
                clip.duck = 0.65;
            }
        }
        let (_, space) = cues::bounds(&self.effects.cues, role, time, Some(i), total);
        if ui.button_on(id("sound place", 0), c.row(34.), tr("Переместить к курсору", "Move to playhead"), None, Kind::Ghost, time + end - at <= space + 1e-7)
        {
            self.effects.cues[i].at = time;
        }
        c.note(
            ui,
            tr(
                "Перетаскивайте дорожку или её края. Скорость видео не меняет темп озвучки.",
                "Drag the clip or its edges. Changing video speed won’t alter the voice tempo.",
            ),
        );
    }
}
