//! The model uses UTF-8 byte offsets on grapheme boundaries. Convert DirectWrite
//! hit results from UTF-16 only when a mouse operation needs them.
use super::*;
use unicode_segmentation::UnicodeSegmentation;

pub(super) fn from_hit(text: &str, column: usize, secret: bool) -> usize {
    if text.is_ascii() {
        return column.min(text.len());
    }
    let mut pos = 0;
    for (offset, g) in text.grapheme_indices(true) {
        let length = if secret { 1 } else { g.encode_utf16().count() };
        if column < pos + length {
            return if column - pos > length / 2 { offset + g.len() } else { offset };
        }
        pos += length;
    }
    text.len()
}

pub(super) fn units(text: &str, secret: bool) -> usize {
    if text.is_ascii() {
        text.len()
    } else if secret {
        text.graphemes(true).count()
    } else {
        text.encode_utf16().count()
    }
}

fn edge(text: &str, at: usize) -> usize {
    if at >= text.len() {
        return text.len();
    }
    if at == 0 || text.is_ascii() {
        return at;
    }
    text.grapheme_indices(true).map(|(n, _)| n).find(|n| *n >= at).unwrap_or(text.len())
}
fn step(text: &str, at: usize, forward: bool, word: bool) -> usize {
    match (forward, word) {
        (true, true) => text.unicode_word_indices().map(|(n, _)| n).find(|n| *n > at).unwrap_or(text.len()),
        (false, true) => text.unicode_word_indices().map(|(n, _)| n).rfind(|n| *n < at).unwrap_or(0),
        (true, false) => text[at..].graphemes(true).next().map_or(at, |next| at + next.len()),
        (false, false) => text[..at].graphemes(true).next_back().map_or(0, |prev| at - prev.len()),
    }
}
impl Edit {
    fn replace(&mut self, text: &mut String, with: &str) {
        let (a, b) = (self.caret.min(self.anchor), self.caret.max(self.anchor));
        text.replace_range(a..b, with);
        self.caret = edge(text, a + with.len());
        self.anchor = self.caret;
    }
    pub(super) fn update(&mut self, text: &mut String, i: &Input, secret: bool) -> bool {
        // A caller may truncate or replace its text between frames.
        self.caret = edge(text, self.caret);
        self.anchor = edge(text, self.anchor);
        let mut changed = false;
        for &(key, shift, ctrl) in &i.keys {
            let (a, b) = (self.caret.min(self.anchor), self.caret.max(self.anchor));
            let key = VIRTUAL_KEY(key);
            match key {
                VK_LEFT | VK_RIGHT | VK_HOME | VK_END => {
                    self.caret = match key {
                        VK_LEFT if !ctrl && a != b && !shift => a,
                        VK_RIGHT if !ctrl && a != b && !shift => b,
                        VK_LEFT | VK_RIGHT => step(text, self.caret, key == VK_RIGHT, ctrl),
                        VK_HOME => 0,
                        _ => text.len(),
                    };
                    if !shift {
                        self.anchor = self.caret;
                    }
                }
                VK_BACK | VK_DELETE => {
                    if a == b {
                        self.anchor = step(text, self.caret, key == VK_DELETE, ctrl);
                    }
                    if self.caret != self.anchor {
                        self.replace(text, "");
                        changed = true;
                    }
                }
                VK_A if ctrl => (self.anchor, self.caret) = (0, text.len()),
                VK_C | VK_X if ctrl && !secret && a != b => {
                    if replay_engine::picture::copy_text(&text[a..b]).is_ok() && key == VK_X {
                        self.replace(text, "");
                        changed = true;
                    }
                }
                VK_V if ctrl => {
                    if let Some(t) = crate::window::pasted() {
                        let clean: String = t.chars().filter(|c| !c.is_control()).take(2000).collect();
                        self.replace(text, &clean);
                        changed = true;
                    }
                }
                _ => {}
            }
        }
        if !i.text.is_empty() {
            self.replace(text, &i.text);
            changed = true;
        }
        changed
    }
}

#[test]
fn navigate_without_splitting_combining_marks_surrogates_or_emoji() {
    let mut text = "Кафе\u{301} 👩🏾‍💻 🎬".to_string();
    let mut edit = Edit::default();
    let key = |keys: &[VIRTUAL_KEY]| Input { keys: keys.iter().map(|k| (k.0, false, false)).collect(), ..Default::default() };
    assert!(edit.update(&mut text, &key(&[VK_END, VK_BACK, VK_LEFT, VK_BACK]), false));
    assert_eq!(text, "Кафе\u{301}  ");
    assert!(edit.update(&mut text, &key(&[VK_LEFT, VK_BACK]), false));
    assert_eq!(text, "Каф  ");
    let mut text = "X🧑‍🚒Z🇨🇦".to_owned();
    for hidden in [true, false] {
        for (n, _) in text.grapheme_indices(true) {
            assert_eq!(from_hit(&text, units(&text[..n], hidden), hidden), n);
        }
    }
    edit.caret = 3;
    edit.anchor = 3;
    assert!(edit.update(&mut text, &key(&[VK_DELETE, VK_DELETE]), true));
    assert_eq!(text, "X🧑‍🚒");
    let mut text = "Привет, мир 👋".to_owned();
    let ctrl = Input { keys: vec![(VK_HOME.0, false, false), (VK_RIGHT.0, true, true)], text: "Здравствуй, ".into(), ..Default::default() };
    assert!(edit.update(&mut text, &ctrl, false));
    assert_eq!(text, "Здравствуй, мир 👋");
}
