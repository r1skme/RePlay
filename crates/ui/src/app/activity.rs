//! A compact status in the title bar keeps editor controls available during
//! an export. The task list appears only when opened, with input isolated
//! from the page underneath.
use super::*;
use crate::link::Job;

fn progress_text(j: &Job) -> String {
    if j.stop {
        return tr("Отмена…", "Cancelling…").to_owned();
    }
    let Some(started) = j.started else {
        return format!("{} · {}", j.title, tr("в очереди", "queued"));
    };
    let mut label = format!("{} · {:.0} %", j.title, j.part * 100.);
    let elapsed = started.elapsed().as_secs_f64();
    if elapsed >= 2. && (0.03..0.99).contains(&j.part) {
        let remaining = (elapsed * (1. - j.part) / j.part).ceil().clamp(1., 86400.);
        label += &format!(" · ≈ {}", i18n::clock(remaining));
    }
    label
}

fn recent(s: &Shared) -> Vec<Job> {
    let mut list = s.jobs.list.lock().unwrap();
    let mut drop = list.iter().filter(|j| j.result.is_some()).count().saturating_sub(20);
    if drop > 0 {
        list.retain(|j| {
            if drop > 0 && j.result.is_some() {
                drop -= 1;
                false
            } else {
                true
            }
        });
    }
    list.clone()
}

pub(super) fn bar(ui: &mut Ui, s: &mut Shared, x: f32) {
    if s.said.as_ref().is_some_and(|(_, bad, since)| since.elapsed().as_secs() >= if *bad { 14 } else { 5 }) {
        s.said = None;
    }
    let jobs = recent(s);
    let now = jobs.iter().find(|j| j.result.is_none()).or_else(|| jobs.last());
    let note = s.said.as_ref().map(|(text, bad, _)| (text.clone(), *bad));
    let key = id("queue", 0);
    let t = ui.t;
    let mut progress = None;
    let newer_job = now.is_some_and(|j| j.result.is_none() || j.ended.is_some_and(|at| s.said.as_ref().is_some_and(|v| at > v.2)));
    let (label, icon, ink) = if let Some((text, bad)) = note.as_ref().filter(|(_, bad)| *bad || !newer_job) {
        ui.s.later = Some(ui.s.later.unwrap_or(1000).min(1000));
        (text.clone(), if *bad { '\u{E7BA}' } else { '\u{E73E}' }, if *bad { t.red } else { t.green })
    } else if let Some(job) = now {
        match &job.result {
            None => {
                progress = Some(job.part);
                ui.s.later = Some(ui.s.later.unwrap_or(500).min(500));
                (progress_text(job), '\u{E896}', t.accent)
            }
            Some(Ok(o)) if job.ended.is_some_and(|t| t.elapsed().as_secs() < 12) => {
                ui.s.later = Some(ui.s.later.unwrap_or(1000).min(1000));
                (o.text.clone(), '\u{E73E}', t.green)
            }
            Some(Err(_)) => (format!("{} · {}", job.title, tr("ошибка", "failed")), '\u{E7BA}', t.red),
            _ => (format!("{}  ·  {}", tr("Задачи", "Jobs"), jobs.len()), '\u{E81C}', t.muted),
        }
    } else {
        return;
    };
    let end = ui.c.area().w - 250.;
    let width = (ui.c.measure(&label, Style::SmallStrong) + 58.).min((end - x - 16.).max(50.));
    let r = rect(end - width, 7., width, BAR - 14.);
    ui.s.solid.push(r);
    let hit = ui.control(key, r);
    ui.c.fill(r, 6., if hit.hot { t.hover } else { ink.fade(0.08) });
    if hit.focused {
        ui.c.stroke(r, 6., 1., ink);
    }
    ui.c.icon(rect(r.x + 6., r.y, 22., r.h), icon, Style::Icon, ink);
    if r.w > 60. {
        ui.c.text(rect(r.x + 33., r.y, r.w - 56., r.h), &label, Style::SmallStrong, t.text, Align::Left);
    }
    ui.c.icon(rect(r.right() - 20., r.y, 12., r.h), '\u{E70D}', Style::Icon, t.muted);
    if let Some(part) = progress {
        ui.c.fill(rect(r.x + 7., r.bottom() - 2., (r.w - 14.) * part as f32, 2.), 1., ink);
    }
    ui.tip(key, hit, r, tr("Сообщения и задачи · Ctrl+J", "Messages and jobs · Ctrl+J"));
    if hit.clicked || (ui.enabled && ui.i.ctrl_key('J') && !ui.is_editing()) {
        s.dialog = Some(Dialog::Queue { note });
        ui.s.again = true;
    }
}

pub(super) fn height(ui: &Ui, s: &Shared, note: &Option<(String, bool)>) -> f32 {
    let width = 552. - 48. - 32.;
    let info = note.as_ref().map_or(0., |(msg, _)| ui.c.height(msg, Style::Body, width) + 30.);
    let rows = recent(s)
        .iter()
        .map(|j| match &j.result {
            Some(Err(msg)) => 54. + ui.c.height(msg, Style::Small, width),
            Some(Ok(o)) if o.path.is_some() => 100.,
            _ => 68.,
        })
        .sum::<f32>();
    (140. + info + rows).clamp(202., (ui.c.area().h - 96.).clamp(202., 510.))
}

pub(super) fn panel(ui: &mut Ui, s: &mut Shared, mut inner: Rect, note: &mut Option<(String, bool)>) -> bool {
    let mut jobs = recent(s);
    jobs.sort_by_key(|j| (j.result.is_some(), if j.result.is_some() { u32::MAX - j.id } else { j.id }));
    let mut heading = inner.take_top(34.);
    if ui.icon_button(id("close queue", 0), heading.take_right(34.), '\u{E711}', tr("Закрыть · Esc", "Close · Esc")) {
        return false;
    }
    ui.text(heading, tr("Сообщения и задачи", "Messages and jobs"), Style::Heading, ui.t.text);
    let mut foot = inner.take_bottom(37.);
    let count = jobs.iter().filter(|j| j.result.is_none()).count();
    ui.text(foot.take_left(235.), &format!("{}   ·   {count}", tr("В работе и в очереди", "Active and queued")), Style::Small, ui.t.muted);
    if ui.button_on(id("clear queue", 0), foot, tr("Скрыть завершённые", "Dismiss completed"), None, Kind::Ghost, count != jobs.len() || note.is_some())
    {
        s.jobs.list.lock().unwrap().retain(|j| j.result.is_none());
        *note = None;
        s.said = None;
        ui.s.again = true;
        if count == 0 {
            return false;
        }
    }
    inner = inner.pad(0., 8.);
    let width = inner.w - 32.;
    let note_h = note.as_ref().map_or(0., |(text, _)| ui.c.height(text, Style::Body, width) + 30.);
    let row_h = |j: &Job| match &j.result {
        Some(Err(msg)) => 54. + ui.c.height(msg, Style::Small, width),
        Some(Ok(o)) if o.path.is_some() => 100.,
        _ => 68.,
    };
    let height = note_h + jobs.iter().map(row_h).sum::<f32>();
    let scroll = ui.begin_scroll(id("tasks scroll", 0), inner, height);
    let mut y = inner.y - scroll;
    if let Some((text, bad)) = note.as_ref() {
        ui.c.paragraph(inner.x + 4., y + 12., width, text, Style::Body, if *bad { ui.t.red } else { ui.t.text });
        y += note_h;
    }
    for job in &jobs {
        let r = rect(inner.x + 4., y, width, row_h(job));
        y += r.h;
        if r.bottom() < inner.y || r.y >= inner.bottom() {
            continue;
        }
        ui.c.hair(r.x, r.y, r.w, 0., ui.t.line);
        let key = job.id as usize;
        let mut line = rect(r.x, r.y + 7., r.w, 30.);
        let label = if job.result.is_none() { tr("Отменить задачу", "Cancel job") } else { tr("Убрать из списка", "Dismiss") };
        if ui.icon_button(id("task close", key), line.take_right(30.), '\u{E711}', label) {
            let mut live = s.jobs.list.lock().unwrap();
            if job.result.is_some() {
                live.retain(|j| j.id != job.id);
            } else if let Some(j) = live.iter_mut().find(|j| j.id == job.id && j.result.is_none()) {
                j.stop = true;
            }
            ui.s.again = true;
        }
        match &job.result {
            None => {
                ui.text(line, &progress_text(job), Style::Strong, ui.t.text);
                ui.progress(rect(r.x, r.y + 45., r.w, 4.), job.part as f32);
            }
            Some(Ok(o)) => {
                ui.text(line, &o.text, Style::Strong, ui.t.green);
                if let Some(p) = &o.path {
                    let name = p.file_name().unwrap_or_default().to_string_lossy();
                    ui.text(rect(r.x, r.y + 34., r.w, 22.), &name, Style::Small, ui.t.muted);
                    let mut x = r.x;
                    let show = tr("Показать в папке", "Show in folder");
                    if ui.link(id("task show", key), x, r.y + 61., show) {
                        clips::reveal(s, p);
                    }
                    x += ui.c.measure(show, Style::Body) + 20.;
                    let copy = tr("Скопировать файл", "Copy file");
                    if ui.link(id("task copy", key), x, r.y + 61., copy) {
                        clips::copy_file(s, p);
                    }
                    x += ui.c.measure(copy, Style::Body) + 20.;
                    if crate::library::kind_of(p) == Some(crate::library::Kind::Video) && ui.link(id("task edit", key), x, r.y + 61., tr("В монтаж", "Edit"))
                    {
                        s.go = Some(Go::Edit(vec![p.clone()]));
                        ui.end_scroll();
                        return false;
                    }
                }
            }
            Some(Err(e)) => {
                ui.text(line, &format!("{} · {}", job.title, tr("не получилось", "failed")), Style::Strong, ui.t.red);
                ui.c.paragraph(r.x, r.y + 36., r.w, e, Style::Small, ui.t.muted);
            }
        }
    }
    ui.end_scroll();
    !jobs.is_empty() || note.is_some()
}
