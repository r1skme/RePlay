//! Shared filters and a keyboard-friendly list for large folders.
use super::*;
use crate::library::{Catalog, Label};
use std::collections::HashMap;

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Filter {
    pub search: String,
    pub game: Option<String>,
    pub stars: bool,
    pub kind: usize,
    pub order: usize,
}

#[derive(Default)]
pub(super) struct Index {
    clips: Option<Arc<Vec<Clip>>>,
    revision: u64,
    filter: Option<Filter>,
    pub games: Vec<String>,
    pub matches: Vec<usize>,
    pub visible: HashMap<PathBuf, usize>,
}

impl Index {
    pub fn source(&mut self, source: &Arc<Vec<Clip>>) {
        if self.clips.as_ref().is_some_and(|old| Arc::ptr_eq(old, source)) && self.games.first().is_some_and(|label| label == tr("Все игры", "All games"))
        {
            return;
        }
        let mut games: Vec<_> = source.iter().filter(|c| !c.game.is_empty()).map(|c| c.game.as_str()).collect();
        games.sort_unstable();
        games.dedup();
        self.games = std::iter::once(tr("Все игры", "All games")).chain(games).map(String::from).collect();
        self.clips = Some(source.clone());
        self.filter = None;
    }

    pub fn apply(&mut self, filter: &Filter, catalog: &Catalog) -> bool {
        if self.filter.as_ref() == Some(filter) && self.revision == catalog.revision {
            return false;
        }
        self.matches.clear();
        self.visible.clear();
        let Some(all) = self.clips.as_ref() else {
            return false;
        };
        self.filter = Some(filter.clone());
        self.revision = catalog.revision;
        let query = filter.search.to_lowercase();
        let words: Vec<_> = query.split_whitespace().collect();
        for (n, c) in all.iter().enumerate() {
            if filter.game.as_ref().is_some_and(|g| *g != c.game)
                || (filter.kind != 0 && (filter.kind == 1) != (c.kind == File::Video))
                || (filter.stars && !catalog.favorite(c))
            {
                continue;
            }
            if !words.is_empty() {
                let when = c.when;
                let name = c.path.file_name().unwrap_or_default().to_string_lossy();
                let mut haystack = format!(
                    "{} {} {} {:04}-{:02}-{:02} {:02}.{:02}.{:04}",
                    c.title, c.game, name, when.year, when.month, when.day, when.day, when.month, when.year
                );
                if let Some(label) = catalog.get(c) {
                    for tag in &label.tags {
                        haystack.push_str(" #");
                        haystack.push_str(tag);
                    }
                    haystack.push(' ');
                    haystack.push_str(&label.note);
                }
                let lower = haystack.to_lowercase();
                if !words.iter().all(|word| lower.contains(word)) {
                    continue;
                }
            }
            self.matches.push(n);
            self.visible.insert(c.path.clone(), n);
        }
        match filter.order {
            1 => self.matches.reverse(),
            2 => self.matches.sort_by_key(|&i| std::cmp::Reverse(all[i].bytes)),
            3 => self.matches.sort_by_cached_key(|&i| all[i].title.to_lowercase()),
            _ => {}
        }
        true
    }
}

pub(super) fn star(s: &mut Shared, clips: &[&Clip], on: bool) {
    if let Err(message) = s.library.catalog.star(clips, on) {
        s.complain(message);
    }
}

pub(super) fn details(label: &Label) -> String {
    let mut line = label.tags.iter().map(|t| format!("#{t}")).collect::<Vec<_>>().join("  ");
    if !label.note.is_empty() {
        if !line.is_empty() {
            line.push_str("  ·  ");
        }
        line.push_str(&label.note);
    }
    line
}

impl Clips {
    pub(super) fn rows_page(&mut self, ui: &mut Ui, s: &mut Shared, area: Rect, list: &[&Clip]) {
        const ROW: f32 = 76.;
        let wide = rect(area.x - 8., area.y, area.w + 32., area.h);
        let y = ui.begin_scroll(id("clips", 0), wide, ROW * list.len() as f32 + 12.);
        let first = (y / ROW).floor() as usize;
        for (index, c) in list.iter().enumerate().skip(first).take((area.h / ROW).ceil() as usize + 1) {
            let on = self.chosen.contains(&c.path);
            let mut row = rect(area.x, area.y + ROW * index as f32 - y, area.w, ROW);
            let all = row;
            let tick = row.take_left(34.).centred(26., 26.);
            let picture = row.take_left(104.).centred(104., 58.5);
            row.take_left(14.);
            let more = row.take_right(34.).centred(34., 34.);
            let favorite = row.take_right(38.).centred(34., 34.);
            let size = row.take_right(104.);
            let date = row.take_right(172.);
            let format = row.take_right(134.);
            row.take_right(14.);
            let key = c.key;
            let t = ui.t;
            let over = ui.enabled && ui.i.inside && all.has(ui.i.mouse);
            if on || over {
                ui.c.fill(all.inset(1.), 6., if on { t.accent.fade(0.085) } else { t.hover.fade(0.5) });
            }
            ui.c.hair(all.x, all.bottom() - 1., all.w, 0., t.line);
            let check = ui.control(key ^ 2, tick);
            if on {
                ui.c.fill(tick.inset(4.), 4., t.accent);
                ui.c.icon(tick, '\u{E73E}', Style::IconSmall, t.on_accent);
            } else {
                ui.c.stroke(tick.inset(5.), 3., 1.25, if check.hot || check.focused { t.accent_text } else { t.muted });
            }
            let starred = s.library.catalog.favorite(c);
            if ui.icon_toggle(
                key ^ 3,
                favorite,
                if starred { '\u{E735}' } else { '\u{E734}' },
                if starred { tr("Убрать из избранного", "Remove from favorites") } else { tr("В избранное", "Add to favorites") },
                starred,
            ) {
                star(s, &[c], !starred);
                ui.s.again = true;
            }
            let popup = ui.icon_button(key ^ 1, more, '\u{E712}', tr("Действия", "Actions"));
            let body = rect(picture.x, all.y, favorite.x - picture.x, ROW);
            let hit = ui.control(key, body);
            if hit.focused {
                ui.c.stroke(body.inset(2.), 4., 1., t.accent);
            }
            let found = s.thumbs.of(c);
            let info = found.as_ref().map_or(Inside::default(), |v| v.1);
            ui.c.fill(picture, 6., t.panel);
            if let Some((Some(image), _)) = found {
                ui.c.image(image, picture, 6., 1.);
            }
            let lines = |r: Rect| [rect(r.x, r.y + 16., r.w, 22.), rect(r.x, r.y + 38., r.w, 19.)];
            let [top, bottom] = lines(row);
            ui.text(top, &c.title, Style::Strong, t.text);
            let mut subtitle = s.library.catalog.get(c).map(details).unwrap_or_default();
            if subtitle.is_empty() {
                subtitle = c.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            }
            ui.text(bottom, &subtitle, Style::Small, t.muted);
            let [top, bottom] = lines(format);
            let ext = c.path.extension().unwrap_or_default().to_string_lossy().to_uppercase();
            let type_info = if info.seconds > 0. { format!("{ext}  ·  {}", i18n::clock(info.seconds.round())) } else { ext };
            ui.text(top, &type_info, Style::Body, t.text);
            if info.width > 0 {
                let mut dims = format!("{}×{}", info.width, info.height);
                if info.fps > 0. {
                    dims.push_str(&format!(" · {:.0} FPS", info.fps));
                }
                ui.text(bottom, &dims, Style::Small, t.muted);
            }
            let [top, bottom] = lines(date);
            ui.text(top, &day_name(&c.when, &files::now()), Style::Body, t.text);
            ui.text(bottom, &format!("{:02}:{:02}", c.when.hour, c.when.minute), Style::Small, t.muted);
            ui.text(size, &i18n::bytes(c.bytes), Style::Body, t.muted);
            if popup || hit.right {
                open_menu(ui, s, c, more, hit.right);
            }
            if check.clicked || (hit.clicked && (!self.chosen.is_empty() || ui.i.ctrl)) {
                self.select(ui, list, index, !on);
            } else if hit.clicked {
                open(s, c);
            }
        }
        ui.end_scroll();
    }
}
