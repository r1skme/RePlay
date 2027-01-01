//! Positions only change with the result set and viewport width. During a
//! scroll, binary search the first row and draw only the visible rows.
use super::*;
use std::collections::HashSet;

pub(super) struct View<'a> {
    pub all: &'a [Clip],
    pub indices: Arc<Vec<usize>>,
}

impl<'a> View<'a> {
    pub fn len(&self) -> usize {
        self.indices.len()
    }
    pub fn iter(&self) -> impl ExactSizeIterator<Item = &'a Clip> + '_ {
        self.indices.iter().map(|&i| &self.all[i])
    }
}
impl std::ops::Index<usize> for View<'_> {
    type Output = Clip;
    fn index(&self, n: usize) -> &Clip {
        &self.all[self.indices[n]]
    }
}

#[derive(Clone, Copy)]
struct Row {
    at: f32,
    first: usize,
    count: usize,
}

#[derive(Default)]
pub(super) struct Layout {
    width: f32,
    columns: usize,
    height: f32,
    rows: Vec<Row>,
}

const GAP: f32 = 16.;
impl Layout {
    fn positions(&mut self, list: &View<'_>, width: f32, columns: usize, h: f32, by_day: bool) {
        if self.width == width && self.columns == columns {
            return;
        }
        self.columns = columns;
        self.rows.clear();
        self.width = width;
        let mut y = 0.;
        let mut first = 0;
        let mut day = None;
        while first < list.len() {
            let date = |n: usize| {
                let c = &list[n];
                (c.when.year, c.when.month, c.when.day)
            };
            let current = date(first);
            if by_day && day != Some(current) {
                day = Some(current);
                self.rows.push(Row { at: y, first, count: 0 });
                y += 36.;
            }
            let mut count = 1;
            while count < columns && first + count < list.len() && (!by_day || date(first + count) == current) {
                count += 1;
            }
            self.rows.push(Row { at: y, first, count });
            y += h + GAP;
            first += count;
        }
        self.height = y + 8.;
    }
}

impl Clips {
    pub(super) fn grid(&mut self, ui: &mut Ui, s: &mut Shared, area: Rect, list: &View<'_>) {
        let inner = area.w - 8.;
        let columns = ((inner + GAP) / (238. + GAP)).floor().max(2.) as usize;
        let w = (inner - GAP * (columns - 1) as f32) / columns as f32;
        let h = w * 9. / 16. + TEXT;
        self.layout.positions(list, w, columns, h, self.filter.order < 2);
        let wide = rect(area.x - 8., area.y, area.w + 32., area.h);
        let moved = ui.begin_scroll(id("clips", 0), wide, self.layout.height);
        let today = files::now();
        let first = self.layout.rows.partition_point(|row| row.at + h < moved);
        for pos in first..self.layout.rows.len() {
            let row = self.layout.rows[pos];
            let y = area.y + row.at - moved;
            if y > area.bottom() {
                break;
            }
            if row.count == 0 {
                if y + 36. > area.y {
                    ui.text(rect(area.x, y, area.w, 28.), &day_name(&list[row.first].when, &today), Style::Strong, ui.t.muted);
                }
                continue;
            }
            for j in 0..row.count {
                let n = row.first + j;
                let c = &list[n];
                let b = rect(area.x + j as f32 * (w + GAP), y, w, h);
                let was = self.chosen.contains(&c.key);
                let mut on = was;
                card(ui, s, c, b, Some((&mut on, !self.chosen.is_empty())));
                if on != was {
                    self.select(ui, list, n, on);
                }
            }
        }
        ui.end_scroll();
    }
}

pub(super) struct Selection {
    pub positions: Vec<usize>,
    pub bytes: u64,
    pub videos: usize,
    pub starred: bool,
}

impl Selection {
    pub fn calculate(chosen: &HashSet<u64>, list: &View<'_>, s: &Shared) -> Self {
        let mut result = Self { positions: Vec::with_capacity(chosen.len()), bytes: 0, videos: 0, starred: true };
        for &n in list.indices.iter() {
            let clip = &list.all[n];
            if chosen.contains(&clip.key) {
                result.positions.push(n);
                result.bytes = result.bytes.saturating_add(clip.bytes);
                result.videos += usize::from(clip.kind == File::Video);
                result.starred &= s.library.catalog.favorite(clip);
            }
        }
        result
    }
    pub fn paths(&self, all: &[Clip]) -> Vec<PathBuf> {
        self.positions.iter().map(|&n| all[n].path.clone()).collect()
    }
    pub fn movies(&self, all: &[Clip]) -> Vec<PathBuf> {
        let mut list: Vec<_> = self.positions.iter().map(|&n| &all[n]).filter(|c| c.kind == File::Video).collect();
        list.sort_by_key(|c| c.changed);
        list.iter().map(|c| c.path.clone()).collect()
    }
}
