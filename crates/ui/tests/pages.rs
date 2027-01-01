//! Uses the pages like a person would. Every test has clips and a window of its own, so they run next to each other.

mod common;

use common::*;
use replay_av::Reader;
use replay_core::config::{self, Lang, Source};
use replay_core::ipc::Status;
use replay_ui::app::{Dialog, Main, Page};
use replay_ui::settings::Section;
use replay_ui::window::Stage;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

#[test]
fn the_first_page_and_the_library() {
    let p = clips("library");
    let (mut stage, mut m, link) = window(&p, Lang::Ru);
    keep(&stage, "home");
    m.s.dialog = Some(Dialog::Welcome);
    settle(&mut stage, &mut m);
    keep(&stage, "welcome");
    m.s.dialog = None;
    link.seen.lock().unwrap().status = Some(Status { recording: true, recorded_secs: 754.0, recorded_bytes: 4 << 30, ..status() });
    m.s.c.theme = config::Theme::Light;
    settle(&mut stage, &mut m);
    keep(&stage, "home-recording-light");
    link.seen.lock().unwrap().status = Some(Status { recoverable: 840.0, problem: "NVENC: out of memory".into(), disk_free: 1 << 30, ..Default::default() });
    m.s.c.theme = config::Theme::Dark;
    m.s.rivals = vec!["Medal", "OBS"];
    settle(&mut stage, &mut m);
    keep(&stage, "home-trouble");
    link.seen.lock().unwrap().status = Some(status());
    m.s.rivals.clear();

    // Choose two, open the menu of one.
    stage.click(&mut m, 170.0, 22.0);
    assert_eq!(m.page, Page::Clips);
    settle(&mut stage, &mut m);
    until(&mut stage, &mut m, "the thumbnails", |m| m.s.thumbs.are_quiet());
    stage.point(&mut m, 200.0, 240.0);
    keep(&stage, "clips");
    stage.click(&mut m, 48.0, 168.0);
    stage.click(&mut m, 320.0, 240.0);
    settle(&mut stage, &mut m);
    keep(&stage, "clips-chosen");
    stage.key(&mut m, VK_ESCAPE, false);
    stage.input.right = true;
    stage.point(&mut m, 150.0, 240.0);
    settle(&mut stage, &mut m);
    keep(&stage, "clips-menu");
    stage.key(&mut m, VK_ESCAPE, false);
    stage.click(&mut m, 150.0, 240.0);
    assert_eq!(m.page, Page::Editor);
    assert_eq!(m.editor.parts().len(), 1);
}

/// Waits for the picture in the editor and for everything on its timeline.
fn ready(stage: &mut Stage, m: &mut Main) {
    until(stage, m, "the picture", |m| m.editor.has_picture());
    until(stage, m, "the timeline", |m| m.s.thumbs.are_quiet());
}

fn save(stage: &mut Stage, m: &mut Main) -> replay_av::Info {
    stage.click(m, 1080.0 - 143.0, 720.0 - 36.0);
    until(stage, m, "the export", |m| m.s.jobs.list.lock().unwrap().iter().any(|j| j.result.is_some()));
    settle(stage, m);
    let made = m.s.jobs.list.lock().unwrap()[0].result.clone().unwrap().unwrap().path.unwrap();
    Reader::open(&made).unwrap().info().clone()
}

#[test]
fn a_cut_without_encoding() {
    let p = clips("cut");
    let (mut stage, mut m, _) = window(&p, Lang::Ru);
    let clip = m.s.library.list()[0].path.clone();
    m.s.go = Some(replay_ui::app::Go::Edit(vec![clip]));
    stage.frame(&mut m);
    ready(&mut stage, &mut m);
    keep(&stage, "editor");
    for n in 1..=3 {
        stage.key(&mut m, VK_RIGHT, true);
        until(&mut stage, &mut m, "a second", |m| (m.editor.time() - n as f64).abs() < 0.02);
    }
    stage.key(&mut m, VK_S, false);
    assert_eq!(m.editor.parts().len(), 2);
    stage.key(&mut m, VK_HOME, false);
    until(&mut stage, &mut m, "the beginning", |m| m.editor.time() == 0.0);
    // The first part goes away.
    stage.click(&mut m, 60.0, 620.0);
    stage.key(&mut m, VK_DELETE, false);
    assert_eq!(m.editor.parts().len(), 1);
    assert!((m.editor.parts()[0].from - 3.0).abs() < 0.02);
    stage.key(&mut m, VK_Z, true);
    assert_eq!(m.editor.parts().len(), 2);
    settle(&mut stage, &mut m);
    ready(&mut stage, &mut m);
    keep(&stage, "editor-cut");
    stage.key(&mut m, VK_Y, true);
    assert_eq!(m.editor.parts().len(), 1);
    // The right edge is pulled to the left by a third.
    settle(&mut stage, &mut m);
    let edge = 1080.0 - 286.0 - 16.0 - 6.0;
    stage.press(&mut m, edge, 620.0);
    stage.input.mouse.0 = edge - 250.0;
    stage.frame(&mut m);
    stage.release(&mut m);
    let left = m.editor.parts()[0].seconds();
    assert!((5.5..6.4).contains(&left), "{left}");
    let info = save(&mut stage, &mut m);
    ready(&mut stage, &mut m);
    keep(&stage, "editor-saved");
    assert!((info.seconds - left).abs() < 0.15 && info.sound.len() == 3, "{info:?}");
}

#[test]
fn an_upright_video() {
    let p = clips("upright");
    let (mut stage, mut m, _) = window(&p, Lang::Ru);
    let clip = m.s.library.list()[1].path.clone();
    m.s.go = Some(replay_ui::app::Go::Edit(vec![clip]));
    stage.frame(&mut m);
    ready(&mut stage, &mut m);
    // 9:16, and then blurred edges
    let (x, y) = (1080.0 - 143.0, 51.0 + 18.0 + 26.0 + 17.0);
    stage.click(&mut m, x + 15.0, y);
    stage.click(&mut m, x + 60.0, y + 42.0);
    settle(&mut stage, &mut m);
    ready(&mut stage, &mut m);
    keep(&stage, "editor-upright");
    stage.key(&mut m, VK_SPACE, false);
    until(&mut stage, &mut m, "playing", |m| m.editor.time() > 1.0);
    stage.key(&mut m, VK_SPACE, false);
    std::thread::sleep(std::time::Duration::from_millis(200));
    settle(&mut stage, &mut m);
    let stopped = m.editor.time();
    std::thread::sleep(std::time::Duration::from_millis(200));
    settle(&mut stage, &mut m);
    assert_eq!(stopped, m.editor.time());
    let info = save(&mut stage, &mut m);
    assert_eq!((info.width, info.height), (360, 640));
}

#[test]
fn settings_and_a_new_hotkey() {
    let p = clips("settings");
    let (mut stage, mut m, _) = window(&p, Lang::Ru);
    m.s.c.integrations.cs2.on = true;
    m.s.c.integrations.api.on = true;
    m.s.c.video.fps = 240;
    for t in &mut m.s.c.audio.tracks {
        t.on = matches!(t.source, Source::System | Source::Mic | Source::Game);
    }
    m.page = Page::Settings;
    for (n, section) in [Section::Video, Section::Replay, Section::Sound, Section::Keys, Section::Files, Section::Games, Section::General, Section::Help].into_iter().enumerate() {
        m.settings.section = section;
        settle(&mut stage, &mut m);
        keep(&stage, &format!("settings-{n}"));
    }
    assert!(!m.s.c.integrations.api.token.is_empty());
    m.settings.section = Section::Keys;
    settle(&mut stage, &mut m);
    stage.click(&mut m, 780.0, 51.0 + 22.0 + 36.0 + 24.0);
    assert!(m.wants_a_key());
    stage.key(&mut m, VK_F7, false);
    assert!(!m.wants_a_key());
    assert_eq!(m.s.c.keys[&config::Action::Save].unwrap().code, VK_F7.0 as u32);
}