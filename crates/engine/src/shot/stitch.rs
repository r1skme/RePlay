//! Find the vertical offset between two user-chosen views of the same page.
//! Compare a bounded grid of samples per candidate, then keep one copy of
//! sticky headers and footers by joining in the middle of the shared content.
use super::Shot;
use crate::picture;
use replay_core::tr;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Overlap {
    pub advance: u32,
    /// Matching rows as a percentage of the sampled overlap.
    pub confidence: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Problem {
    Size,
    Static,
    Unrelated,
    Full,
}
impl Problem {
    pub fn message(&self) -> &'static str {
        match self {
            Self::Size => tr("Область изменилась. Начните заново.", "The region changed. Start again."),
            Self::Static => tr("Содержимое не изменилось. Прокрутите страницу вниз.", "No change. Scroll down the page."),
            Self::Unrelated => tr("Нет совпадения. Вернитесь чуть выше и повторите.", "No overlap. Scroll back up a little and try again."),
            Self::Full => tr("Достигнут предел снимка. Нажмите «Готово».", "Image limit reached. Select Done."),
        }
    }
}

const COLS: usize = 48;
fn rows(s: &Shot) -> Vec<[u8; COLS]> {
    let w = s.width as usize;
    s.pixels
        .chunks_exact(w * 4)
        .map(|row| {
            std::array::from_fn(|i| {
                // Exclude the scroll bar. Using the same columns on every line
                // keeps the estimator invariant to odd advances and 125% DPI.
                let x = w * (i * 2 + 3) / (COLS * 2 + 5);
                let p = &row[x * 4..x * 4 + 3];
                ((p[0] as u32 * 29 + p[1] as u32 * 150 + p[2] as u32 * 77) >> 8) as u8
            })
        })
        .collect()
}

pub fn align(previous: &Shot, next: &Shot) -> Result<Overlap, Problem> {
    if previous.width != next.width || previous.height != next.height || previous.width < 20 || previous.height < 40 {
        return Err(Problem::Size);
    }
    let a = rows(previous);
    let b = rows(next);
    let h = a.len();
    let score = |offset: usize| {
        let overlap = h - offset;
        let mut same = 0;
        let mut detailed = 0;
        let mut evidence = 0;
        let mut cost = 0;
        // Static browser chrome and fixed footers reduce the usable edges.
        let margin = if offset == 0 { 0 } else { overlap / 8 };
        let usable = overlap - 2 * margin;
        let n = usable.min(83);
        for j in 0..n {
            let y = margin + (2 * j + 1) * usable / (2 * n);
            let (old, new) = (&a[y + offset], &b[y]);
            let mut err = 0;
            let mut varied = 0;
            for k in 0..COLS {
                err += old[k].abs_diff(new[k]).min(48) as u32;
                varied += old[k].abs_diff(old[0]).min(48) as u32;
                if offset != 0 {
                    varied += old[k].abs_diff(a[y][k]).min(48) as u32;
                }
            }
            if varied > 40 {
                detailed += 1;
            }
            if err <= COLS as u32 * 2 {
                same += 1;
                if varied > 40 {
                    evidence += 1;
                }
            }
            cost += err.min(360);
        }
        let ratio = same * 100 / n as u32;
        let strength = evidence * 100 / detailed.max(1);
        (ratio as i32 * 10 + strength * 6 - (cost / n as u32) as i32, ratio, evidence)
    };
    let still = score(0);
    if still.1 >= 99 && still.0 >= 985 {
        return Err(Problem::Static);
    }
    let min_rows = (h / 6).max(20);
    let mut best = (i32::MIN, 0, 0usize);
    let mut runner = i32::MIN;
    for d in 2..=h - min_rows {
        let (s, confidence, evidence) = score(d);
        if confidence < 60 || evidence < 3 {
            continue;
        }
        if s > best.0 {
            if d.abs_diff(best.2) > 2 {
                runner = runner.max(best.0);
            }
            best = (s, confidence, d);
        } else if d.abs_diff(best.2) > 2 {
            runner = runner.max(s);
        }
    }
    // An ambiguous repeated pattern must not silently produce duplicate rows.
    if best.0 < 800 || (runner != i32::MIN && best.0 - runner < 4) {
        return Err(Problem::Unrelated);
    }
    Ok(Overlap { advance: best.2 as u32, confidence: best.1 })
}

pub struct Strip {
    frames: Vec<Shot>,
    offsets: Vec<u32>,
    height: u32,
}
impl Strip {
    pub fn new(first: Shot) -> Self {
        Self { height: first.height, frames: vec![first], offsets: vec![] }
    }
    pub fn current(&self) -> &Shot {
        self.frames.last().unwrap()
    }
    pub fn count(&self) -> usize {
        self.frames.len()
    }
    pub fn size(&self) -> (u32, u32) {
        (self.current().width, self.height)
    }
    pub fn undo(&mut self) {
        if let Some(d) = self.offsets.pop() {
            self.frames.pop();
            self.height -= d;
        }
    }
    pub(super) fn room(&self) -> bool {
        self.frames.len() < 80
            && (self.frames.len() + 1) * self.current().pixels.len() <= 480_000_000
            && picture::valid_size(self.current().width, self.height + 2)
    }
    pub fn push(&mut self, s: Shot) -> Result<Overlap, Problem> {
        self.join(s, false)
    }
    pub(super) fn push_stable(&mut self, s: Shot) -> Result<Overlap, Problem> {
        self.join(s, true)
    }
    fn join(&mut self, s: Shot, automatic: bool) -> Result<Overlap, Problem> {
        let last = self.current();
        if !self.room() {
            return Err(Problem::Full);
        }
        let offset = align(last, &s)?;
        if automatic && offset.confidence < 72 {
            return Err(Problem::Unrelated);
        }
        if automatic && offset.advance < 4 {
            return Err(Problem::Static);
        }
        if !picture::valid_size(last.width, self.height + offset.advance) {
            return Err(Problem::Full);
        }
        self.height += offset.advance;
        self.offsets.push(offset.advance);
        self.frames.push(s);
        Ok(offset)
    }
    pub fn flatten(self) -> Shot {
        let width = self.current().width;
        let mut pixels = Vec::with_capacity(self.height as usize * width as usize * 4);
        let stride = width as usize * 4;
        // Each seam is between the two midpoints. Adjacent joins therefore
        // cannot cross even if the scroll amounts differ sharply.
        let mut start = 0;
        for (i, s) in self.frames.into_iter().enumerate() {
            let advance = self.offsets.get(i).copied().unwrap_or(s.height);
            let end = (s.height + advance) / 2;
            pixels.extend_from_slice(&s.pixels[start as usize * stride..end as usize * stride]);
            start = end - advance;
        }
        Shot { width, height: self.height, pixels }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn view(y: u32, h: u32, sticky: bool) -> Shot {
        let width = 257;
        let mut pixels = Vec::new();
        for j in 0..h {
            for i in 0..width {
                let n = if sticky && (j < 16 || j >= h - 11) { 15u32 } else { i * 197 + (j + y) * 257 + 3709 };
                let p = (n.wrapping_mul(2_654_435_761) >> 21) as u8;
                pixels.extend([p, p, p, 255]);
            }
        }
        Shot { width, height: h, pixels }
    }
    #[test]
    fn unequal_scrolls_keep_the_header_and_footer_once() {
        for sticky in [false, true] {
            let mut strip = Strip::new(view(0, 426, sticky));
            let mut y = 0;
            for d in [143, 221, 39, 187, 233] {
                y += d;
                let found = strip.push(view(y, 426, sticky)).unwrap();
                assert_eq!(found.advance, d);
            }
            let actual = strip.flatten();
            assert_eq!(actual.height, 426 + y);
            assert!(actual.pixels == view(0, 426 + y, sticky).pixels);
        }
    }
    #[test]
    fn no_change_repeated_rows_and_ambiguous_content_do_not_duplicate() {
        let mut strip = Strip::new(view(0, 360, false));
        assert_eq!(strip.push(view(0, 360, false)), Err(Problem::Static));
        assert_eq!(strip.push(view(80, 160, false)), Err(Problem::Size));
        strip.push(view(124, 360, false)).unwrap();
        strip.undo();
        assert_eq!(strip.count(), 1);
        assert_eq!(strip.size(), (257, 360));
    }
}
