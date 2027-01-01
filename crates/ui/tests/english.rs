//! The same pages in English, light, larger and on a screen with 150%. A process of its own, because all of a program
//! speaks one language.

mod common;

use common::*;
use replay_core::config::{self, Lang};
use replay_ui::app::{Go, Page};
use replay_ui::window::Stage;

#[test]
fn every_page_in_english() {
    let p = clips("english");
    let (_, mut m, _) = window(&p, Lang::En);
    m.s.c.theme = config::Theme::Light;
    let mut stage = Stage::new((1180.0, 760.0), 1.5).unwrap();
    let clip = m.s.library.list()[0].path.clone();
    m.s.go = Some(Go::Edit(vec![clip]));
    stage.frame(&mut m);
    until(&mut stage, &mut m, "the picture", |m| m.editor.has_picture());
    for (page, name) in [(Page::Editor, "editor-en"), (Page::Home, "home-en"), (Page::Clips, "clips-en"), (Page::Settings, "settings-en")] {
        m.page = page;
        settle(&mut stage, &mut m);
        until(&mut stage, &mut m, "the thumbnails", |m| m.s.thumbs.are_quiet());
        keep(&stage, name);
    }
}
