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
    stage.click(&mut m, 253.0, 22.0);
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
    stage.press(&mut m, 26., 544.);
    stage.point(&mut m, 680., 544.);
    stage.point(&mut m, 494., 544.);
    stage.release(&mut m);
    let wanted = (494. - 16.) / (756. - 32. - 2.) * m.editor.parts()[0].seconds();
    settle(&mut stage, &mut m);
    assert!((m.editor.time() - wanted).abs() < 0.001, "expected {wanted}, got {}", m.editor.time());
    stage.key(&mut m, VK_HOME, false);
    until(&mut stage, &mut m, "back home", |m| m.editor.time() == 0.);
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
    let edge = 1080.0 - 324.0 - 16.0 - 6.0;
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
    let (x, y) = (1080.0 - 162.0, 45.0 + 90.0 + 13.0 + 27.0 + 17.0);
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
    for (n, section) in
        [Section::Video, Section::Replay, Section::Sound, Section::Keys, Section::Files, Section::Games, Section::General, Section::Help, Section::Shots]
            .into_iter()
            .enumerate()
    {
        m.settings.section = section;
        settle(&mut stage, &mut m);
        keep(&stage, &format!("settings-{n}"));
    }
    assert!(!m.s.c.integrations.api.token.is_empty());
    m.settings.section = Section::Keys;
    settle(&mut stage, &mut m);
    stage.click(&mut m, 865., 136.);
    assert!(m.wants_a_key());
    stage.key(&mut m, VK_F7, false);
    assert!(!m.wants_a_key());
    assert_eq!(m.s.c.keys[&config::Action::Save].unwrap().code, VK_F7.0 as u32);
}
#[test]
fn tutorial_editor_can_reopen_and_export_the_same_decisions() {
    use replay_core::guide::{LEFT, Point, Writer};
    let p = clips("tutorial");
    let (mut stage, mut m, _) = window(&p, Lang::Ru);
    let clip = m.s.library.list()[0].path.clone();
    let mut track = Writer::default();
    for n in 0..360 {
        let mouse = Point::at(
            0.25 + (n as f32 * 0.066).sin() * 0.08 + n as f32 / 700.,
            0.53 + (n as f32 * 0.035).cos() * 0.13,
            if matches!(n,45..=49|77..=81|158..=160|284..=287) { LEFT } else { 0 },
        );
        track.push(&clip, n * 1_000_000 / 30, Some(mouse));
    }
    track.finish(clip.metadata().unwrap().len()).unwrap();
    m.s.go = Some(replay_ui::app::Go::Edit(vec![clip.clone()]));
    stage.frame(&mut m);
    ready(&mut stage, &mut m);
    keep(&stage, "editor-guide-before");
    stage.click(&mut m, 914., 423.);
    until(&mut stage, &mut m, "first click zoom", |m| m.editor.time() > 1.);
    settle(&mut stage, &mut m);
    keep(&stage, "editor-guide");
    stage.click(&mut m, 1031., 116.);
    stage.click(&mut m, 832., 192.);
    settle(&mut stage, &mut m);
    keep(&stage, "editor-title");
    // Moving and resizing via the lanes creates one history entry per drag.
    stage.press(&mut m, 174., 668.);
    stage.point(&mut m, 204., 668.);
    stage.point(&mut m, 234., 668.);
    stage.release(&mut m);
    until(&mut stage, &mut m, "moved title", |m| (m.editor.time() - 4.).abs() < 0.1);
    stage.key(&mut m, VK_Z, true);
    stage.press(&mut m, 264., 650.);
    stage.point(&mut m, 234., 650.);
    stage.release(&mut m);
    until(&mut stage, &mut m, "resized camera", |m| (m.editor.time() - 2.4).abs() < 0.1);
    stage.key(&mut m, VK_Z, true);
    stage.click(&mut m, 164., 668.);
    until(&mut stage, &mut m, "original title", |m| (m.editor.time() - 3.).abs() < 0.1);
    stage.click(&mut m, 987., 192.);
    settle(&mut stage, &mut m);
    keep(&stage, "editor-mask");
    stage.key(&mut m, VK_Z, true);
    settle(&mut stage, &mut m);
    stage.click(&mut m, 882., 114.);
    settle(&mut stage, &mut m);
    keep(&stage, "editor-audio");
    stage.click(&mut m, 925., 641.);
    settle(&mut stage, &mut m);
    keep(&stage, "editor-export");
    stage.key(&mut m, VK_S, true);
    let path = std::fs::read_dir(clip.parent().unwrap())
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.to_string_lossy().ends_with(".replay.json"))
        .expect("project");
    let bytes = std::fs::read(&path).unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let state = &doc["montage"];
    assert_eq!(state["graphics"].as_array().unwrap().len(), 1);
    assert_eq!(state["graphics"][0]["kind"], "Title");
    assert!((state["graphics"][0]["from"].as_f64().unwrap() - 1.5).abs() < 0.06);
    let camera = &state["styles"].as_object().unwrap().values().next().unwrap()["zooms"][0];
    assert!((camera["to"].as_f64().unwrap() - 4.217).abs() < 0.03);
    assert_eq!(state["styles"].as_object().unwrap().values().next().unwrap()["zooms"].as_array().unwrap().len(), 3);
    assert!(!String::from_utf8_lossy(&bytes).contains(&p.root.to_string_lossy().to_string()));
    stage.key(&mut m, VK_D, true);
    assert_eq!(m.editor.parts().len(), 2);
    m.s.go = Some(replay_ui::app::Go::Edit(vec![path.clone()]));
    stage.frame(&mut m);
    ready(&mut stage, &mut m);
    assert_eq!(m.editor.parts().len(), 1);
    stage.key(&mut m, VK_S, true);
    assert_eq!(std::fs::read(path).unwrap(), bytes);
    let info = save(&mut stage, &mut m);
    assert!((info.seconds - 12.).abs() < 0.08);
    assert!(!replay_core::guide::sidecar(&info.path).exists());
}

#[test]
fn find_settings_choose_profile_and_restore_without_changing_privacy() {
    let p = clips("profiles");
    let (mut stage, mut m, _) = window(&p, Lang::Ru);
    stage.key(&mut m, VK_4, true);
    settle(&mut stage, &mut m);
    assert_eq!(m.page, Page::Settings);
    let before = m.s.c.clone();
    stage.click(&mut m, 650., 147.);
    assert!(m.s.c.video.guide);
    assert_eq!((&m.s.c.audio, &m.s.c.shots, &m.s.c.video.target), (&before.audio, &before.shots, &before.video.target));
    settle(&mut stage, &mut m);
    keep(&stage, "settings-guide");
    stage.click(&mut m, 988., 84.);
    assert_eq!(m.s.c, before);
    stage.click(&mut m, 925., 145.);
    assert_eq!((m.s.c.video.fps, m.s.c.video.size), (30, config::Size::Height(1080)));
    stage.click(&mut m, 90., 250.);
    assert_eq!(m.settings.section, Section::Shots);
    stage.key(&mut m, VK_F, true);
    stage.input.text = "NVENC".into();
    stage.frame(&mut m);
    settle(&mut stage, &mut m);
    keep(&stage, "settings-find");
    stage.key(&mut m, VK_RETURN, false);
    settle(&mut stage, &mut m);
    assert_eq!(m.settings.section, Section::Video);
    keep(&stage, "settings-found");
    stage.key(&mut m, VK_1, true);
    assert_eq!(m.page, Page::Home);
    let mut compact = Stage::new((900., 600.), 1.5).unwrap();
    stage.key(&mut m, VK_4, true);
    m.s.c.theme = config::Theme::Light;
    settle(&mut compact, &mut m);
    keep(&compact, "settings-compact");
}

#[test]
fn repeated_close_never_abandons_an_export() {
    use replay_ui::link::Outcome;
    use replay_ui::window::App;
    use std::sync::mpsc::channel;
    use std::time::Duration;
    let p = clips("closing");
    let (mut stage, mut m, _) = window(&p, Lang::Ru);
    let (started, ready) = channel();
    let (release, gate) = channel();
    m.s.jobs.add("Тестовый экспорт", move |progress| {
        progress(0.35);
        started.send(()).unwrap();
        gate.recv_timeout(Duration::from_secs(15)).unwrap();
        if !progress(0.8) {
            return Err("cancelled".into());
        }
        Ok(Outcome::default())
    });
    ready.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(!m.closing());
    assert!(!m.closing());
    assert!(matches!(m.s.dialog, Some(Dialog::CloseJobs)));
    settle(&mut stage, &mut m);
    keep(&stage, "close-export");
    stage.key(&mut m, VK_ESCAPE, false);
    assert!(m.s.dialog.is_none() && m.s.jobs.busy());
    assert!(!m.closing());
    settle(&mut stage, &mut m);
    stage.click(&mut m, 721., 421.);
    assert!(m.s.dialog.is_none() && m.s.jobs.busy());
    release.send(()).unwrap();
    let (finished, queued) = channel();
    m.s.jobs.end_after_queue(false, move || finished.send(()).unwrap());
    queued.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(m.work_completed(true));
    assert!(m.s.jobs.list.lock().unwrap()[0].result.as_ref().unwrap().is_ok());
    assert!(m.closing());
}

#[test]
fn recovery_survives_switching_videos_and_never_overwrites_the_source() {
    use replay_ui::app::Go;
    use replay_ui::window::App;
    let p = clips("recover");
    let (mut stage, mut m, _) = window(&p, Lang::Ru);
    let files = m.s.library.list();
    let source = files[0].path.clone();
    let another = files[1].path.clone();
    let original = std::fs::read(&source).unwrap();
    m.s.go = Some(Go::Edit(vec![source.clone()]));
    stage.frame(&mut m);
    ready(&mut stage, &mut m);
    assert!(m.editor.recovery_path().is_none());
    stage.key(&mut m, VK_D, true);
    assert_eq!(m.editor.parts().len(), 2);
    until(&mut stage, &mut m, "autosave", |m| m.editor.recovery_path().is_some());
    let recovery = m.editor.recovery_path().unwrap().to_owned();
    assert!(recovery.is_file() && recovery.metadata().unwrap().len() < 64 * 1024);
    stage.key(&mut m, VK_D, true);
    assert_eq!(m.editor.parts().len(), 3);
    m.s.go = Some(Go::Edit(vec![another.clone()]));
    stage.frame(&mut m);
    ready(&mut stage, &mut m);
    assert_eq!(m.editor.parts()[0].path, another);
    assert!(recovery.is_file());
    m.open(vec!["--clip".into(), recovery.display().to_string()]);
    stage.frame(&mut m);
    ready(&mut stage, &mut m);
    assert_eq!(m.editor.parts().len(), 3);
    assert!(m.editor.parts().iter().all(|p| p.path == source));
    stage.key(&mut m, VK_S, true);
    assert!(m.editor.recovery_path().is_none());
    assert!(!recovery.exists());
    m.s.c.remember_edits = false;
    stage.key(&mut m, VK_D, true);
    assert_eq!(m.editor.parts().len(), 4);
    assert!(!m.closing());
    assert!(!m.closing());
    assert!(matches!(m.s.dialog, Some(Dialog::Project { .. })));
    stage.key(&mut m, VK_ESCAPE, false);
    assert!(m.s.dialog.is_none());
    assert_eq!(m.editor.parts().len(), 4);
    m.s.go = Some(Go::Edit(vec![another.clone()]));
    stage.frame(&mut m);
    settle(&mut stage, &mut m);
    keep(&stage, "leave-project");
    assert!(matches!(m.s.dialog, Some(Dialog::Project { .. })));
    stage.click(&mut m, 708., 433.);
    assert_eq!(m.editor.parts()[0].path, another);
    assert_eq!(std::fs::read(&source).unwrap(), original);
}

#[test]
fn import_local_caption_and_picture_then_reopen_and_verify_the_encoded_frame() {
    use replay_ui::window::App;
    let p = clips("subtitles");
    let (mut stage, mut m, _) = window(&p, Lang::Ru);
    let clip = m.s.library.list()[0].path.clone();
    let dir = clip.parent().unwrap();
    let sub = dir.join("Подсказки.srt");
    let logo = dir.join("Мой логотип.png");
    std::fs::write(
        &sub,
        "1\r\n00:00:02,000 --> 00:00:05,300\r\nНажмите на камеру, чтобы настроить приближение.\r\n\r\n2\r\n00:00:05,700 --> 00:00:07,900\r\nГотово!\r\n",
    )
    .unwrap();
    let mut pixels = Vec::new();
    for y in 0..72 {
        for x in 0..72 {
            let (a, b) = (x - 36_i32, y - 36_i32);
            let inside = (a * a + b * b < 28 * 28 && a * a + b * b > 21 * 21) || ((-8..=13).contains(&a) && b.abs() * 2 <= 13 - a);
            pixels.extend(if inside { [24u8, 138, 255, 255] } else { [28u8, 18, 14, 255] });
        }
    }
    replay_engine::picture::save(&logo, 72, 72, &mut pixels).unwrap();
    m.s.go = Some(replay_ui::app::Go::Edit(vec![clip.clone()]));
    stage.frame(&mut m);
    ready(&mut stage, &mut m);
    stage.click(&mut m, 1031., 116.);
    m.open(vec!["--clip".into(), logo.to_string_lossy().into()]);
    until(&mut stage, &mut m, "logo preview", |m| m.editor.time() > 0.45);
    m.open(vec!["--clip".into(), sub.to_string_lossy().into()]);
    until(&mut stage, &mut m, "subtitle preview", |m| m.editor.time() > 2.3);
    settle(&mut stage, &mut m);
    stage.point(&mut m, 400., 490.);
    keep(&stage, "editor-captions");
    stage.click(&mut m, 1047., 452.);
    assert!(stage.state.has_popup());
    stage.click(&mut m, 999., 137.);
    stage.key(&mut m, VK_A, true);
    stage.input.text = "#DBF7FF".to_string();
    stage.frame(&mut m);
    stage.key(&mut m, VK_RETURN, false);
    assert!(!stage.state.has_popup());
    stage.press(&mut m, 180., 382.);
    stage.point(&mut m, 150., 375.);
    stage.release(&mut m);
    stage.press(&mut m, 348., 396.);
    stage.point(&mut m, 380., 265.);
    stage.release(&mut m);
    settle(&mut stage, &mut m);
    keep(&stage, "editor-placed");
    stage.key(&mut m, VK_Z, true);
    stage.key(&mut m, VK_Z, true);
    stage.key(&mut m, VK_D, true);
    stage.key(&mut m, VK_DELETE, false);
    assert_eq!(m.editor.parts().len(), 1);
    stage.key(&mut m, VK_S, true);
    let project = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).find(|p| p.to_string_lossy().ends_with(".replay.json")).unwrap();
    let data = std::fs::read(&project).unwrap();
    assert!(!String::from_utf8_lossy(&data).contains(&p.root.to_string_lossy().to_string()));
    let doc: serde_json::Value = serde_json::from_slice(&data).unwrap();
    let graphics = doc["montage"]["graphics"].as_array().unwrap();
    assert_eq!(graphics.len(), 3);
    assert_eq!(graphics[0]["image"], "Мой логотип.png");
    assert!((graphics[1]["centre"][1].as_f64().unwrap() - 0.85).abs() < 0.001);
    assert!((graphics[1]["size"][1].as_f64().unwrap() - 0.095).abs() < 0.001);
    assert_eq!(graphics[1]["custom"], 0xdbf7ff);
    assert_eq!(graphics[1]["from"], 2.);
    assert_eq!(graphics[1]["to"], 5.3);
    m.s.go = Some(replay_ui::app::Go::Edit(vec![project]));
    stage.frame(&mut m);
    ready(&mut stage, &mut m);
    let info = save(&mut stage, &mut m);
    stage.key(&mut m, VK_J, true);
    assert!(matches!(m.s.dialog, Some(Dialog::Queue { .. })));
    settle(&mut stage, &mut m);
    keep(&stage, "tasks");
    stage.key(&mut m, VK_ESCAPE, false);
    assert!(m.s.dialog.is_none());
    stage.key(&mut m, VK_NEXT, false);
    until(&mut stage, &mut m, "next marker", |m| (m.editor.time() - 3.).abs() < 0.03);
    stage.key(&mut m, VK_P, true);
    until(&mut stage, &mut m, "full resolution still", |m| m.s.jobs.list.lock().unwrap().get(1).is_some_and(|j| j.result.is_some()));
    let image = m.s.jobs.list.lock().unwrap()[1].result.clone().unwrap().unwrap().path.unwrap();
    assert_eq!(image.extension().unwrap(), "png");
    let (width, height, pixels) = replay_engine::picture::load(&image).unwrap();
    assert_eq!((width, height), (640, 360));
    let point = (58 * width as usize + 525) * 4;
    assert!(pixels[point + 2] > 195 && pixels[point] < 82);
    assert!(
        pixels.chunks_exact(4).skip(276 * 640).take(55 * 640).filter(|p| p[0] > 250 && p[1].abs_diff(247) < 4 && p[2].abs_diff(219) < 4).count() > 50,
        "the custom subtitle ink did not survive reopening and saving the still"
    );
    stage.key(&mut m, VK_PRIOR, false);
    until(&mut stage, &mut m, "previous cut", |m| m.editor.time() < 0.01);
    let mut decoder = replay_av::Preview::open(&info.path, None, (640, 360)).unwrap();
    let frame = decoder.at(3., &mut || true).unwrap().unwrap();
    let middle = ((frame.height as f32 * 0.16) as usize * frame.width as usize + (frame.width as f32 * 0.82) as usize) * 4;
    let px = &frame.pixels[middle..middle + 4];
    assert!(px[2] > 195 && px[0] < 82, "expected the orange logo, got {px:?}");
    assert!(
        frame
            .pixels
            .chunks_exact(frame.width as usize * 4)
            .skip(276)
            .take(55)
            .flat_map(|r| r.chunks_exact(4))
            .filter(|p| p[0] > 200 && p[1] > 200 && p[2] > 200)
            .count()
            > 400,
        "no white subtitle pixels"
    );
}

#[test]
fn a_source_change_waits_for_its_own_successful_save() {
    let p = clips("switch-source");
    let (mut stage, mut m, link) = window(&p, Lang::Ru);
    let original = m.s.c.video.target.clone();
    let next = config::Target::Region { screen: "b".into(), crop: config::Crop::select((1920, 1080), (11, 12, 1440, 900)).unwrap() };
    let request = || Some(Dialog::Source { next: next.clone(), saving: None, error: None });
    m.s.dialog = request();
    settle(&mut stage, &mut m);
    keep(&stage, "source");
    stage.key(&mut m, VK_ESCAPE, false);
    assert!(m.s.dialog.is_none());
    assert_eq!(m.s.c.video.target, original);
    m.s.dialog = request();
    settle(&mut stage, &mut m);
    stage.click(&mut m, 747., 427.);
    let ticket = match m.s.dialog {
        Some(Dialog::Source { saving: Some(id), .. }) => id,
        _ => panic!("pending save missing"),
    };
    let report = |ticket, error: Option<String>| {
        link.seen.lock().unwrap().status = Some(Status { checkpoint: Some((ticket, error)), ..status() });
    };
    report(ticket - 1, None);
    stage.frame(&mut m);
    assert_eq!(m.s.c.video.target, original);
    report(ticket, Some("Disk full".into()));
    settle(&mut stage, &mut m);
    assert!(matches!(m.s.dialog, Some(Dialog::Source { saving: None, error: Some(_), .. })));
    assert_eq!(m.s.c.video.target, original);
    stage.click(&mut m, 747., 427.);
    let ticket = match m.s.dialog {
        Some(Dialog::Source { saving: Some(id), .. }) => id,
        _ => panic!("retry save missing"),
    };
    report(ticket, None);
    settle(&mut stage, &mut m);
    assert!(m.s.dialog.is_none());
    assert_eq!(m.s.c.video.target, next);
}

#[test]
fn an_independent_game_track_survives_a_trim_without_being_mixed_twice() {
    let p = clips("routing");
    let input = p.folder.join("Capture.mp4");
    let titles = ["Mix", "System", "Microphone", "Game", "Voice chat"];
    clip_with_tracks(&input, 1, 4, &[], &titles);
    let (mut stage, mut m, _) = window(&p, Lang::Ru);
    m.s.go = Some(replay_ui::app::Go::Edit(vec![input.clone()]));
    stage.frame(&mut m);
    ready(&mut stage, &mut m);
    stage.click(&mut m, 880., 116.);
    settle(&mut stage, &mut m);
    keep(&stage, "editor-routing");
    stage.key(&mut m, VK_S, true);
    let project = std::fs::read_dir(&p.folder).unwrap().flatten().map(|v| v.path()).find(|v| v.to_string_lossy().ends_with(".replay.json")).unwrap();
    let decision = || serde_json::from_slice::<serde_json::Value>(&std::fs::read(&project).unwrap()).unwrap();
    let doc = decision();
    let levels = |v: &serde_json::Value, k: &str| v["montage"][k].as_object().unwrap().values().next().unwrap().clone();
    assert_eq!(levels(&doc, "included"), serde_json::json!([true, true, false, false]));
    assert_eq!(levels(&doc, "volumes"), serde_json::json!([1., 1., 1., 1.]));
    // Mute one independent track explicitly. Undo must restore its
    // inclusion in the file without turning it on in the stereo mix.
    stage.click(&mut m, 787., 450.);
    stage.key(&mut m, VK_S, true);
    assert_eq!(levels(&decision(), "volumes"), serde_json::json!([1., 1., 1., 0.]));
    stage.key(&mut m, VK_Z, true);
    stage.key(&mut m, VK_S, true);
    assert_eq!(levels(&decision(), "volumes"), serde_json::json!([1., 1., 1., 1.]));
    m.s.go = Some(replay_ui::app::Go::Edit(vec![project]));
    stage.frame(&mut m);
    ready(&mut stage, &mut m);
    stage.click(&mut m, 378., 545.);
    stage.key(&mut m, VK_O, false);
    assert!((1.9..2.1).contains(&m.editor.parts()[0].seconds()));
    let exported = save(&mut stage, &mut m);
    assert_eq!(exported.sound.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), titles);
    assert!((1.9..2.1).contains(&exported.seconds));
}

#[test]
fn library_filters_favorites_and_preserves_project_links_on_rename() {
    use replay_core::guide::sidecar;
    use replay_ui::library::{Catalog, Library, scan};
    let p = clips("catalog");
    let (mut stage, mut m, _) = window(&p, Lang::Ru);
    let catalog = p.root.join("library.json");
    m.s.library.catalog = Catalog::open(catalog.clone());
    let clips = m.s.library.list();
    let first = &clips[0];
    let source = first.path.clone();
    let original = std::fs::read(&source).unwrap();
    stage.click(&mut m, 253., 22.);
    stage.click(&mut m, 217., 166.);
    assert!(m.s.library.catalog.favorite(first));
    stage.input.right = true;
    stage.point(&mut m, 150., 240.);
    stage.click(&mut m, 209., 298.);
    assert!(matches!(m.s.dialog, Some(Dialog::Notes { .. })));
    stage.input.text = "Лучшее, #CS2, лучшее".into();
    stage.frame(&mut m);
    stage.click(&mut m, 443., 397.);
    stage.input.text = "Последний раунд, дубль 2".into();
    stage.frame(&mut m);
    keep(&stage, "clips-note");
    stage.key(&mut m, VK_RETURN, false);
    assert!(m.s.dialog.is_none());
    let label = m.s.library.catalog.get(first).unwrap();
    assert_eq!(label.tags, ["Лучшее", "CS2"]);
    assert_eq!(label.note, "Последний раунд, дубль 2");
    stage.point(&mut m, 135., 220.);
    until(&mut stage, &mut m, "quiet preview", |m| m.s.thumbs.are_quiet());
    settle(&mut stage, &mut m);
    keep(&stage, "clips-preview");
    stage.click(&mut m, 997., 76.);
    settle(&mut stage, &mut m);
    keep(&stage, "clips-list");
    let mut small = Stage::new((900., 600.), 1.5).unwrap();
    settle(&mut small, &mut m);
    keep(&small, "clips-small");
    // Ctrl+F searches tags, notes and dates. Ctrl+A outside the field
    // must select only the single match.
    stage.key(&mut m, VK_F, true);
    stage.input.text = "#cs2 РАУНД".into();
    stage.frame(&mut m);
    stage.key(&mut m, VK_RETURN, false);
    stage.key(&mut m, VK_A, true);
    stage.key(&mut m, VK_F2, false);
    assert!(matches!(&m.s.dialog,Some(Dialog::Rename{clip,..}) if clip.path==source));
    stage.key(&mut m, VK_ESCAPE, false);
    stage.key(&mut m, VK_ESCAPE, false);

    m.s.go = Some(replay_ui::app::Go::Edit(vec![source.clone()]));
    ready(&mut stage, &mut m);
    stage.key(&mut m, VK_D, true);
    stage.key(&mut m, VK_S, true);
    let doc = std::fs::read_dir(source.parent().unwrap()).unwrap().flatten().map(|v| v.path()).find(|v| v.to_string_lossy().ends_with(".replay.json")).unwrap();
    let project = std::fs::read(&doc).unwrap();
    std::fs::write(sidecar(&source), b"local test metadata").unwrap();
    stage.click(&mut m, 253., 22.);
    m.s.dialog = Some(Dialog::Rename { clip: Box::new(first.clone()), name: "Турнир".into() });
    stage.key(&mut m, VK_RETURN, false);
    let to = source.with_file_name("Турнир.mp4");
    assert!(!source.exists() && to.is_file(), "failed to rename the active clip");
    assert_eq!(std::fs::read(sidecar(&to)).unwrap(), b"local test metadata");
    assert!(!sidecar(&source).exists());
    assert_eq!(std::fs::read(&to).unwrap(), original);
    assert_eq!(std::fs::read(&doc).unwrap(), project);
    assert_eq!(m.editor.parts().len(), 2);
    assert!(m.editor.parts().iter().all(|part| part.path == to));
    m.s.library = Library::fixed(scan(&p.folder));
    m.s.library.catalog = Catalog::open(catalog);
    assert_eq!(m.s.library.catalog.resolve(&source), to);
    let list = m.s.library.list();
    let item = list.iter().find(|c| c.path == to).unwrap();
    assert!(m.s.library.catalog.favorite(item));
    m.s.go = Some(replay_ui::app::Go::Edit(vec![clips[1].path.clone()]));
    ready(&mut stage, &mut m);
    m.s.go = Some(replay_ui::app::Go::Edit(vec![doc]));
    ready(&mut stage, &mut m);
    assert_eq!(m.editor.parts().len(), 2);
    assert!(m.editor.parts().iter().all(|part| part.path == to));
    std::fs::write(&source, b"new file").unwrap();
    assert_eq!(m.s.library.catalog.resolve(&source), source);
}

#[test]
fn moved_sources_can_be_relinked_without_replacing_the_open_edit_or_overwriting_the_project() {
    use replay_ui::window::App;
    let p = clips("relink");
    let (mut stage, mut m, _) = window(&p, Lang::Ru);
    let clips = m.s.library.list();
    let a = clips[0].path.clone();
    let b = clips[1].path.clone();
    m.s.go = Some(replay_ui::app::Go::Edit(vec![a.clone(), b.clone()]));
    ready(&mut stage, &mut m);
    stage.key(&mut m, VK_S, true);
    let path = std::fs::read_dir(a.parent().unwrap()).unwrap().flatten().map(|v| v.path()).find(|v| v.to_string_lossy().ends_with(".replay.json")).unwrap();
    let original = std::fs::read(&path).unwrap();
    let other = clips[2].path.clone();
    m.s.go = Some(replay_ui::app::Go::Edit(vec![other.clone()]));
    ready(&mut stage, &mut m);
    let a2 = p.root.join("one.mp4");
    let b2 = p.root.join("two.mp4");
    replay_core::files::move_new(&a, &a2).unwrap();
    replay_core::files::move_new(&b, &b2).unwrap();
    let drop_file = |m: &mut Main, stage: &mut Stage, file: &std::path::Path| {
        m.open(vec!["--clip".into(), file.to_string_lossy().into()]);
        stage.frame(m);
        until(stage, m, "source validation", |m| !matches!(&m.s.dialog,Some(Dialog::Relink(r)) if r.busy()));
    };
    drop_file(&mut m, &mut stage, &path);
    assert!(matches!(m.s.dialog, Some(Dialog::Relink(_))));
    assert_eq!(m.editor.parts()[0].path, other);
    drop_file(&mut m, &mut stage, &b2);
    assert!(matches!(m.s.dialog, Some(Dialog::Relink(_))), "shorter video accepted");
    stage.key(&mut m, VK_ESCAPE, false);
    assert!(m.s.dialog.is_none());
    assert_eq!(m.editor.parts()[0].path, other);
    drop_file(&mut m, &mut stage, &path);
    drop_file(&mut m, &mut stage, &a2);
    assert!(matches!(m.s.dialog, Some(Dialog::Relink(_))));
    assert_eq!(m.editor.parts()[0].path, other);
    drop_file(&mut m, &mut stage, &b2);
    ready(&mut stage, &mut m);
    assert!(m.s.dialog.is_none());
    assert_eq!(m.editor.parts()[0].path, a2);
    assert_eq!(m.editor.parts()[1].path, b2);
    assert_eq!(std::fs::read(&path).unwrap(), original);
    stage.key(&mut m, VK_S, true);
    assert_ne!(std::fs::read(&path).unwrap(), original);
    drop_file(&mut m, &mut stage, &path);
    ready(&mut stage, &mut m);
    assert!(m.s.dialog.is_none());
    assert_eq!(m.editor.parts()[0].path, a2);
    assert_eq!(m.editor.parts()[1].path, b2);
}

#[test]
#[ignore = "local benchmark with a synthetic 50,000 item directory index"]
fn large_library_costs() {
    use replay_ui::library::{Library, scan};
    use std::time::Instant;
    let p = clips("scaling");
    let disk = p.root.join("scan");
    std::fs::create_dir(&disk).unwrap();
    for n in 0..3000 {
        std::fs::File::create_new(disk.join(format!("Sample {n:04}.mp4"))).unwrap();
    }
    let run = |label: &str, n: usize, mut f: Box<dyn FnMut() + '_>| {
        f();
        let mut values: Vec<_> = (0..n)
            .map(|_| {
                let t = Instant::now();
                f();
                t.elapsed().as_secs_f64() * 1000.
            })
            .collect();
        values.sort_by(f64::total_cmp);
        println!("{label} median {:.3} ms, p95 {:.3} ms", values[n / 2], values[(n * 95 / 100).min(n - 1)]);
    };
    run("scan 3000 files", 7, Box::new(|| assert_eq!(scan(&disk).len(), 3000)));
    let (mut stage, mut m, _) = window(&p, Lang::Ru);
    let clips = m.s.library.list();
    let mut all = Vec::new();
    for n in 0..50_000usize {
        let mut c = clips[n % 4].clone();
        if n >= 4 {
            c.title = format!("Sample {n:05}");
            c.path = p.folder.join(format!("{}.mp4", c.title));
            c.game = format!("Game {:02}", n % 45);
            c.key = replay_ui::ui::id("synthetic", n);
            c.when = clips[3].when;
            c.index_search();
        }
        all.push(c);
    }
    m.s.library = Library::fixed(all);
    let at = Instant::now();
    m.s.go = Some(replay_ui::app::Go::Page(Page::Clips));
    stage.frame(&mut m);
    stage.frame(&mut m);
    println!("50000 first two frames: {:.3} ms", at.elapsed().as_secs_f64() * 1000.);
    until(&mut stage, &mut m, "ready", |m| m.s.thumbs.are_quiet());
    run("grid 50000", 40, Box::new(|| stage.frame(&mut m)));
    stage.key(&mut m, VK_A, true);
    run("all selected 50000", 35, Box::new(|| stage.frame(&mut m)));
    stage.key(&mut m, VK_ESCAPE, false);
    stage.key(&mut m, VK_F, true);
    let mut n = 0;
    run(
        "search 50000",
        10,
        Box::new(|| {
            n += 1;
            stage.input.text = format!("{}", n % 10);
            stage.frame(&mut m);
        }),
    );
}

#[test]
fn multi_file_import_is_cancellable_and_transactional() {
    let p = clips("batch");
    let (mut stage, mut m, _) = window(&p, Lang::Ru);
    let files: Vec<_> = m.s.library.list().iter().map(|c| c.path.clone()).collect();
    m.s.go = Some(replay_ui::app::Go::Edit(vec![files[0].clone()]));
    ready(&mut stage, &mut m);
    stage.key(&mut m, VK_D, true);
    let before = m.editor.parts().to_vec();
    assert_eq!(before.len(), 2);
    for cancelled in [true, false] {
        let mut paths = files.clone();
        if !cancelled {
            let invalid = p.root.join("broken.mp4");
            std::fs::write(&invalid, b"invalid").unwrap();
            paths.push(invalid);
        }
        m.s.go = Some(replay_ui::app::Go::Edit(paths));
        stage.frame(&mut m);
        assert!(matches!(m.s.dialog, Some(Dialog::Loading(_))));
        if cancelled {
            stage.key(&mut m, VK_ESCAPE, false);
        }
        until(&mut stage, &mut m, "finished checking clips", |m| m.s.dialog.is_none());
        assert_eq!(m.editor.parts(), before);
    }
    stage.key(&mut m, VK_Z, true);
    assert_eq!(m.editor.parts().len(), 1);
    m.s.go = Some(replay_ui::app::Go::Edit(files.clone()));
    stage.frame(&mut m);
    assert!(matches!(m.s.dialog, Some(Dialog::Loading(_))));
    until(&mut stage, &mut m, "load clips", |m| m.s.dialog.is_none());
    ready(&mut stage, &mut m);
    assert_eq!(m.editor.parts().iter().map(|p| p.path.clone()).collect::<Vec<_>>(), files);
    stage.key(&mut m, VK_S, true);
    let path =
        std::fs::read_dir(files[0].parent().unwrap()).unwrap().flatten().map(|v| v.path()).find(|v| v.to_string_lossy().ends_with(".replay.json")).unwrap();
    m.s.go = Some(replay_ui::app::Go::Edit(vec![files[1].clone()]));
    ready(&mut stage, &mut m);
    m.s.go = Some(replay_ui::app::Go::Edit(vec![path]));
    stage.frame(&mut m);
    assert!(matches!(m.s.dialog, Some(Dialog::Loading(_))));
    until(&mut stage, &mut m, "load project", |m| m.s.dialog.is_none());
    assert_eq!(m.editor.parts().iter().map(|p| p.path.clone()).collect::<Vec<_>>(), files);
}

fn picture_examples(p: &Place) -> Vec<String> {
    use replay_ui::canvas::*;
    let mut files = vec!["--clip".into()];
    for (name, evening) in [("Утро", false), ("Закат", true)] {
        let f = p.folder.join(format!("{name}.png"));
        let c = Canvas::new(None, (720, 620), 1.).unwrap();
        let sky = if evening { hex(0x513f74) } else { hex(0x65aff4) };
        let base = if evening { hex(0xffb07d) } else { hex(0xf8f3c4) };
        c.begin(sky);
        for y in 0..480 {
            c.fill(rect(0., y as f32, 720., 1.), 0., sky.mix(base, (y as f32 / 430.).min(1.)));
        }
        let sun = if evening { (470., 280.) } else { (270., 176.) };
        for n in 0..42 {
            c.disc(sun, 160. - n as f32 * 2., hex(0xffec94).fade(0.012));
        }
        c.disc(sun, 68., hex(if evening { 0xffe1a1 } else { 0xffffe7 }));
        for i in 0..5 {
            let mut points = vec![(0., 620.)];
            for x in 0..=180 {
                let u = x as f32 / 180.;
                let k = i as f32;
                let h = 302. + 44. * k + 53. * (u * 6.5 + k * 1.7).sin() + 29. * (u * 14. + k * 3.5).cos() + 13. * (u * 38. + k * 2.).sin();
                points.push((x as f32 * 4., h));
            }
            points.push((720., 620.));
            let ink = if evening { [0xc57b79, 0x96506c, 0x773f63, 0x482c54, 0x2e2446][i] } else { [0x85b6c2, 0x6099a6, 0x397c90, 0x25516c, 0x172f51][i] };
            c.shape(&points, hex(ink));
        }
        c.end().unwrap();
        replay_engine::picture::save(&f, 720, 620, &mut c.read().unwrap()).unwrap();
        files.push(f.to_string_lossy().into());
    }
    files
}

#[test]
fn images_join_compare_and_resize_local_originals() {
    use replay_ui::window::App;
    let p = clips("image-tools");
    let files = picture_examples(&p);
    let original: Vec<_> = files[1..].iter().map(|f| std::fs::read(f).unwrap()).collect();
    let (mut stage, mut m, _) = window(&p, Lang::Ru);
    m.s.c.shots.subfolder = true;
    let open = |stage: &mut Stage, m: &mut Main| {
        m.open(files.clone());
        until(stage, m, "prepare images", |m| matches!(&m.s.dialog,Some(Dialog::Images(t)) if t.loaded()));
        settle(stage, m);
    };
    open(&mut stage, &mut m);
    keep(&stage, "images-join");
    let publish = |stage: &mut Stage, m: &mut Main| {
        stage.click(m, 936., 646.);
        assert!(m.s.dialog.is_none());
        until(stage, m, "save copies", |m| m.s.jobs.list.lock().unwrap().last().is_some_and(|j| j.result.is_some()));
        m.s.jobs.list.lock().unwrap().last().unwrap().result.clone().unwrap().unwrap().path.unwrap()
    };
    let out = publish(&mut stage, &mut m);
    let read = |path: &std::path::Path| replay_engine::picture::load(path).unwrap();
    let (w, h, _) = read(&out);
    assert_eq!((w, h), (1540, 700));
    assert_eq!(out.parent().unwrap(), p.folder.join("Screenshots"));
    open(&mut stage, &mut m);
    stage.click(&mut m, 803., 70.);
    stage.press(&mut m, 600., 220.);
    stage.point(&mut m, 653., 270.);
    stage.release(&mut m);
    settle(&mut stage, &mut m);
    keep(&stage, "images-compare");
    let (w, h, split) = read(&publish(&mut stage, &mut m));
    assert_eq!((w, h), (720, 620));
    let a = read(files[1].as_ref()).2;
    let b = read(files[2].as_ref()).2;
    assert_eq!(&split[0..400], &a[0..400]);
    assert_eq!(&split[620 * 4..720 * 4], &b[620 * 4..720 * 4]);
    open(&mut stage, &mut m);
    stage.click(&mut m, 959., 70.);
    stage.click(&mut m, 135., 296.);
    stage.click(&mut m, 233., 368.);
    settle(&mut stage, &mut m);
    keep(&stage, "images-convert");
    let converted = publish(&mut stage, &mut m);
    assert_eq!(converted.extension().unwrap(), "jpg");
    let (w, h, _) = read(&converted);
    assert_eq!((w, h), (620, 720));
    assert_eq!(std::fs::read_dir(p.folder.join("Screenshots")).unwrap().count(), 4);
    for (f, before) in files[1..].iter().zip(original) {
        assert_eq!(std::fs::read(f).unwrap(), before);
    }
}

#[test]
fn command_search_finds_advanced_settings_and_opens_a_named_clip() {
    let p = clips("find-everywhere");
    let (mut stage, mut m, _) = window(&p, Lang::Ru);
    let find = |stage: &mut Stage, m: &mut Main, what: &str| {
        stage.key(m, VK_K, true);
        assert!(matches!(m.s.dialog, Some(Dialog::Find(_))));
        stage.input.text = what.into();
        stage.frame(m);
        settle(stage, m);
    };
    let before = m.s.c.clone();
    find(&mut stage, &mut m, "");
    keep(&stage, "find");
    stage.key(&mut m, VK_ESCAPE, false);
    assert!(m.s.dialog.is_none());
    stage.key(&mut m, VK_2, true);
    assert_eq!(m.page, Page::Clips);
    find(&mut stage, &mut m, "гайды");
    stage.key(&mut m, VK_RETURN, false);
    assert_eq!(m.page, Page::Settings);
    assert_eq!(m.settings.section, Section::Video);
    find(&mut stage, &mut m, "mic noise");
    stage.key(&mut m, VK_RETURN, false);
    assert_eq!(m.settings.section, Section::Sound);
    find(&mut stage, &mut m, "nvenc");
    stage.key(&mut m, VK_RETURN, false);
    assert_eq!(m.settings.section, Section::Video);
    assert_eq!(before, m.s.c);
    find(&mut stage, &mut m, "counter-strike");
    keep(&stage, "find-clip");
    stage.key(&mut m, VK_DOWN, false);
    stage.key(&mut m, VK_RETURN, false);
    assert_eq!(m.page, Page::Editor);
    ready(&mut stage, &mut m);
    assert_eq!(m.editor.parts().len(), 1);
    assert!(m.editor.parts()[0].path.to_string_lossy().contains("4 kills"));
    find(&mut stage, &mut m, "zzzz invalid query");
    stage.key(&mut m, VK_RETURN, false);
    assert!(matches!(m.s.dialog, Some(Dialog::Find(_))));
    stage.key(&mut m, VK_ESCAPE, false);
    stage.key(&mut m, VK_1, true);
    assert_eq!(m.page, Page::Home);
    assert_eq!(m.editor.parts().len(), 1);
}

#[test]
fn games_are_opt_in_and_keep_control_keys_out_of_the_recorder_preview() {
    let p = clips("highlights");
    let (mut stage, mut m, link) = window(&p, Lang::Ru);
    m.page = Page::Settings;
    m.settings.section = Section::Games;
    assert_eq!(m.s.c.integrations, config::Integrations::default());
    let st = Status { integrations: vec![("cs2".into(), "Игра на связи · Последнее событие · Эйс".into())], ..status() };
    link.seen.lock().unwrap().status = Some(st);
    settle(&mut stage, &mut m);
    keep(&stage, "games-off");
    stage.click(&mut m, 1008., 188.);
    settle(&mut stage, &mut m);
    assert!(m.s.c.integrations.cs2.on);
    assert!(!m.s.c.integrations.cs2.deaths);
    assert_eq!(m.s.c.integrations.api, config::Api::default());
    assert!(!m.s.c.integrations.lol.on && !m.s.c.integrations.dota2.on);
    keep(&stage, "games-on");
    m.s.c.integrations.cs2.on = false;
    m.s.c.integrations.api.on = true;
    m.s.c.integrations.api.token = "example-test-1".into();
    m.s.c.share.discord = "private-test-1".into();
    settle(&mut stage, &mut m);
    let before = stage.read().unwrap().2;
    m.s.c.integrations.api.token = "second-label-2".into();
    m.s.c.share.discord = "another-test-2".into();
    settle(&mut stage, &mut m);
    let after = stage.read().unwrap().2;
    assert!(before == after, "Changing values of the same length must not change the displayed pixels");
}

#[test]
fn camera_review_is_optional_and_applies_only_chosen_zooms() {
    use replay_core::guide::{LEFT, Point, Writer};
    let p = clips("camera-proposals");
    let (mut stage, mut m, _) = window(&p, Lang::Ru);
    let clip = m.s.library.list()[0].path.clone();
    let mut track = Writer::default();
    for n in 0..360 {
        let x = 0.2 + 0.6 * n as f32 / 360.;
        let down = if matches!(n,45..=49|77..=81|158..=160|284..=287) { LEFT } else { 0 };
        track.push(&clip, n * 1_000_000 / 30, Some(Point::at(x, 0.55, down)));
    }
    track.finish(clip.metadata().unwrap().len()).unwrap();
    m.s.go = Some(replay_ui::app::Go::Edit(vec![clip.clone()]));
    stage.frame(&mut m);
    ready(&mut stage, &mut m);
    stage.click(&mut m, 999., 423.);
    until(&mut stage, &mut m, "first proposal", |m| (m.editor.time() - 1.5).abs() < 0.08);
    stage.key(&mut m, VK_RIGHT, false);
    until(&mut stage, &mut m, "second proposal", |m| (m.editor.time() - 5.266).abs() < 0.1);
    stage.key(&mut m, VK_ESCAPE, false);
    until(&mut stage, &mut m, "return to unchanged cut", |m| m.editor.time() < 0.05);
    stage.key(&mut m, VK_S, true);
    let project =
        std::fs::read_dir(clip.parent().unwrap()).unwrap().flatten().map(|e| e.path()).find(|p| p.to_string_lossy().ends_with(".replay.json")).unwrap();
    let zooms = || {
        let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&project).unwrap()).unwrap();
        value["montage"]["styles"].as_object().unwrap().values().next().unwrap()["zooms"].as_array().unwrap().clone()
    };
    assert!(zooms().is_empty());
    stage.click(&mut m, 999., 423.);
    until(&mut stage, &mut m, "preview again", |m| m.editor.time() > 1.);
    stage.click(&mut m, 778., 303.);
    stage.click(&mut m, 989., 146.);
    settle(&mut stage, &mut m);
    keep(&stage, "camera-review");
    stage.click(&mut m, 965., 689.);
    stage.key(&mut m, VK_S, true);
    let plan = zooms();
    assert_eq!(plan.len(), 2);
    assert!(plan.iter().all(|z| z["automatic"] == true && z["clicks_only"] == true));
    assert!(plan[1]["from"].as_f64().unwrap() > 8.);
    stage.input.shift = true;
    stage.click(&mut m, 600., 301.);
    stage.input.shift = false;
    stage.key(&mut m, VK_S, true);
    let changed = zooms();
    assert!(changed[0]["pan_to"].is_array() && changed[0]["automatic"] == false);
    stage.key(&mut m, VK_Z, true);
    stage.key(&mut m, VK_S, true);
    assert_eq!(zooms(), plan);
    stage.key(&mut m, VK_Z, true);
    stage.key(&mut m, VK_S, true);
    assert!(zooms().is_empty());
}

#[test]
fn moving_mask_roundtrips_through_the_project_and_movie() {
    let p = clips("layer-motion");
    let (mut stage, mut m, _) = window(&p, Lang::Ru);
    let clip = m.s.library.list()[0].path.clone();
    m.s.go = Some(replay_ui::app::Go::Edit(vec![clip.clone()]));
    stage.frame(&mut m);
    ready(&mut stage, &mut m);
    stage.click(&mut m, 1031., 116.);
    stage.click(&mut m, 991., 192.);
    until(&mut stage, &mut m, "mask", |m| (m.editor.time() - 0.2).abs() < 0.04);
    stage.key(&mut m, VK_V, false);
    stage.key(&mut m, VK_NEXT, false);
    until(&mut stage, &mut m, "first cut marker", |m| (m.editor.time() - 3.).abs() < 0.01);
    stage.press(&mut m, 378., 260.);
    stage.point(&mut m, 473., 232.);
    stage.point(&mut m, 570., 184.);
    stage.release(&mut m);
    settle(&mut stage, &mut m);
    keep(&stage, "layer-motion");
    stage.key(&mut m, VK_S, true);
    let path = std::fs::read_dir(clip.parent().unwrap()).unwrap().flatten().map(|e| e.path()).find(|p| p.to_string_lossy().ends_with(".replay.json")).unwrap();
    let points = || {
        let doc: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        doc["montage"]["graphics"][0]["path"]["keys"].as_array().unwrap().clone()
    };
    let keys = points();
    assert_eq!(keys.len(), 2);
    assert!((keys[1]["centre"][0].as_f64().unwrap() - 0.76667).abs() < 0.005);
    stage.key(&mut m, VK_Z, true);
    stage.key(&mut m, VK_S, true);
    assert_eq!(points().len(), 1);
    stage.key(&mut m, VK_Y, true);
    stage.key(&mut m, VK_S, true);
    assert_eq!(points(), keys);
    m.s.go = Some(replay_ui::app::Go::Edit(vec![path.clone()]));
    stage.frame(&mut m);
    ready(&mut stage, &mut m);
    let info = save(&mut stage, &mut m);
    let mut decoder = replay_av::Preview::open(&info.path, None, (640, 360)).unwrap();
    for (time, x, y) in [(0.13, 320, 180), (1.6, 405, 146), (3.2, 490, 112)] {
        let frame = decoder.at(time, &mut || true).unwrap().unwrap();
        let point = |x: usize, y: usize| &frame.pixels[4 * (y * 640 + x)..4 * (y * 640 + x) + 3];
        assert!(point(x, y).iter().all(|v| *v < 44), "missing mask at {time}: {:?}", point(x, y));
        assert!(point(320, 80).iter().any(|v| *v > 90));
        if time > 3. {
            assert!(point(320, 180).iter().any(|v| *v > 90), "old mask left a trail");
        }
    }
}

#[path = "../../av/tests/common/mod.rs"]
mod synth_audio;

#[test]
fn narrate_trim_save_relink_and_export_without_reencoding_video() {
    use replay_ui::window::App;
    let p = clips("narration");
    let input = p.folder.join("Запись экрана.mp4");
    clip(&input, 3, 6, &[]);
    let voice = p.folder.join("Пояснение.wav");
    let background = p.folder.join("Фон.wav");
    synth_audio::wave(&voice, 880.);
    synth_audio::wave(&background, 499.);
    let (mut stage, mut m, _) = window(&p, Lang::Ru);
    m.s.go = Some(replay_ui::app::Go::Edit(vec![input.clone()]));
    stage.frame(&mut m);
    ready(&mut stage, &mut m);
    for audio in [&voice, &background] {
        m.open(vec!["--clip".into(), audio.display().to_string()]);
        settle(&mut stage, &mut m);
    }
    keep(&stage, "editor-background");
    stage.key(&mut m, VK_S, true);
    let project = std::fs::read_dir(&p.folder).unwrap().flatten().map(|e| e.path()).find(|p| p.to_string_lossy().ends_with(".replay.json")).unwrap();
    let decisions = || {
        let doc: serde_json::Value = serde_json::from_slice(&std::fs::read(&project).unwrap()).unwrap();
        doc["montage"]["cues"].as_array().expect("two audio clips").clone()
    };
    let first = decisions();
    assert_eq!(first.len(), 2);
    assert_eq!(first[0]["role"], "Voice");
    assert_eq!(first[0]["path"], "Пояснение.wav");
    assert_eq!(first[1]["role"], "Background");
    let drag = |stage: &mut Stage, m: &mut Main, x: f32, to: f32| {
        stage.press(m, x, 634.);
        stage.point(m, (x + to) * 0.5, 634.);
        stage.point(m, to, 634.);
        stage.release(m);
        settle(stage, m);
        stage.key(m, VK_S, true);
    };
    drag(&mut stage, &mut m, 90., 210.);
    let moved = decisions();
    assert!((moved[0]["at"].as_f64().unwrap() - 1.).abs() < 0.01, "{moved:?}");
    assert_eq!(moved[1], first[1]);
    drag(&mut stage, &mut m, 139., 199.);
    let trimmed = decisions();
    assert!((trimmed[0]["from"].as_f64().unwrap() - 0.5).abs() < 0.01, "{trimmed:?}");
    assert!((trimmed[0]["at"].as_f64().unwrap() - 1.5).abs() < 0.01);
    assert_eq!(trimmed[0]["to"], first[0]["to"]);
    stage.key(&mut m, VK_Z, true);
    stage.key(&mut m, VK_S, true);
    assert_eq!(decisions(), moved);
    stage.key(&mut m, VK_Y, true);
    stage.key(&mut m, VK_S, true);
    assert_eq!(decisions(), trimmed);
    stage.click(&mut m, 317., 485.);
    stage.key(&mut m, VK_S, false);
    stage.key(&mut m, VK_S, true);
    assert_eq!(decisions().len(), 3);
    assert_eq!(m.editor.parts().len(), 1);
    stage.key(&mut m, VK_DELETE, false);
    stage.key(&mut m, VK_S, true);
    assert_eq!(decisions().len(), 2);
    stage.key(&mut m, VK_Z, true);
    stage.key(&mut m, VK_Z, true);
    stage.key(&mut m, VK_S, true);
    assert_eq!(decisions(), trimmed);
    settle(&mut stage, &mut m);
    stage.click(&mut m, 318., 634.);
    stage.point(&mut m, 426., 379.);
    settle(&mut stage, &mut m);
    keep(&stage, "editor-dub");
    let moved_path = p.folder.join("Голос.wav");
    replay_core::files::move_new(&voice, &moved_path).unwrap();
    m.open(vec!["--clip".into(), project.display().to_string()]);
    settle(&mut stage, &mut m);
    assert!(matches!(m.s.dialog, Some(Dialog::Relink(_))));
    m.open(vec!["--clip".into(), moved_path.display().to_string()]);
    until(&mut stage, &mut m, "new voice path", |m| m.s.dialog.is_none());
    ready(&mut stage, &mut m);
    assert_eq!(decisions(), trimmed);
    stage.key(&mut m, VK_S, true);
    assert_eq!(decisions()[0]["path"], "Голос.wav");
    let output = save(&mut stage, &mut m);
    assert_eq!(output.sound.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["Mix", "System", "Microphone", "Voice-over", "Background"]);
    let pictures = |path: &std::path::Path| {
        let mut reader = Reader::open(path).unwrap();
        let stream = reader.video.unwrap();
        let mut packets = Vec::new();
        while let Some(p) = reader.read().unwrap() {
            if p.stream == stream {
                packets.push(p.bytes().to_vec());
            }
        }
        packets
    };
    let before = pictures(&input);
    assert_eq!(before.len(), 180);
    assert!(before == pictures(&output.path), "the editor re-encoded the picture");
}

#[test]
fn picture_in_picture_reopens_after_a_split_and_shows_the_right_frames() {
    use replay_ui::window::App;
    let p = clips("inset");
    let (mut stage, mut m, _) = window(&p, Lang::Ru);
    let files = m.s.library.list();
    let input = files[0].path.clone();
    let camera = files[1].path.clone();
    m.s.go = Some(replay_ui::app::Go::Edit(vec![input.clone()]));
    stage.frame(&mut m);
    ready(&mut stage, &mut m);
    stage.click(&mut m, 1031., 116.);
    m.open(vec!["--clip".into(), camera.display().to_string()]);
    until(&mut stage, &mut m, "embedded movie", |m| (m.editor.time() - 0.5).abs() < 0.05);
    settle(&mut stage, &mut m);
    stage.click(&mut m, 965., 414.);
    settle(&mut stage, &mut m);
    keep(&stage, "inset-shapes");
    stage.click(&mut m, 873., 519.);
    stage.click(&mut m, 1042., 414.);
    stage.point(&mut m, 491., 509.);
    settle(&mut stage, &mut m);
    keep(&stage, "editor-inset");
    let file = input.parent().unwrap();
    stage.key(&mut m, VK_S, true);
    let project = std::fs::read_dir(file).unwrap().flatten().map(|p| p.path()).find(|p| p.to_string_lossy().ends_with(".replay.json")).unwrap();
    let decisions = || {
        let doc: serde_json::Value = serde_json::from_slice(&std::fs::read(&project).unwrap()).unwrap();
        doc["montage"]["graphics"].as_array().unwrap().clone()
    };
    let start = decisions();
    assert_eq!(start.len(), 1);
    assert_eq!(start[0]["video"]["frame"], "Circle");
    assert_eq!(start[0]["video"]["mirror"], true);
    assert_eq!(start[0]["video"]["path"], camera.file_name().unwrap().to_string_lossy().as_ref());
    let red = |stage: &Stage, x: usize, y: usize| {
        let (w, _, image) = stage.read().unwrap();
        let n = (y * w as usize + x) * 4;
        i32::from(image[n + 2]) - i32::from(image[n])
    };
    assert!(red(&stage, 601, 345) > 25, "live overlay missing");
    assert!(red(&stage, 542, 317) < -20, "square corners on a circle");
    stage.key(&mut m, VK_RIGHT, true);
    until(&mut stage, &mut m, "inset midpoint", |m| (m.editor.time() - 1.5).abs() < 0.03);
    stage.key(&mut m, VK_S, false);
    stage.key(&mut m, VK_S, true);
    let split = decisions();
    assert_eq!(split.len(), 2);
    assert_eq!(m.editor.parts().len(), 1);
    assert!((split[1]["video"]["start"].as_f64().unwrap() - 1.5).abs() < 0.03);
    stage.click(&mut m, 801., 448.);
    settle(&mut stage, &mut m);
    stage.key(&mut m, VK_S, true);
    let corners = decisions();
    assert!(corners[1]["centre"][0].as_f64().unwrap() < 0.25);
    stage.key(&mut m, VK_Z, true);
    stage.key(&mut m, VK_S, true);
    assert_eq!(decisions(), split);
    stage.key(&mut m, VK_Y, true);
    stage.key(&mut m, VK_S, true);
    assert_eq!(decisions(), corners);
    m.s.go = Some(replay_ui::app::Go::Edit(vec![project.clone()]));
    stage.frame(&mut m);
    until(&mut stage, &mut m, "reopened video overlay", |m| m.s.dialog.is_none());
    ready(&mut stage, &mut m);
    let result = save(&mut stage, &mut m);
    assert_eq!(result.sound.len(), 3, "the overlay mixed its audio automatically");
    let mut movie = replay_av::Preview::open(&result.path, None, (640, 360)).unwrap();
    for (at, x, y, inside) in [(0.2, 518, 262, true), (0.2, 79, 56, false), (1.9, 79, 56, true), (1.9, 518, 262, false), (3.1, 79, 56, false)] {
        let frame = movie.at(at, &mut || true).unwrap().unwrap();
        let index = (y * 640 + x) * 4;
        let pixel = &frame.pixels[index..index + 3];
        let difference = i32::from(pixel[2]) - i32::from(pixel[0]);
        assert_eq!(difference > 24, inside, "unexpected shape or colour at {at}s ({x},{y}) = {pixel:?}");
    }
}

#[test]
fn local_video_effects_export_open_and_undo() {
    let p = clips("spotlights");
    let (mut stage, mut m, _) = window(&p, Lang::Ru);
    let clip = m.s.library.list()[0].path.clone();
    m.s.go = Some(replay_ui::app::Go::Edit(vec![clip.clone()]));
    stage.frame(&mut m);
    ready(&mut stage, &mut m);
    stage.click(&mut m, 1031., 116.);
    stage.click(&mut m, 850., 162.);
    stage.click(&mut m, 853., 199.);
    until(&mut stage, &mut m, "spotlight", |m| (m.editor.time() - 0.2).abs() < 0.04);
    settle(&mut stage, &mut m);
    keep(&stage, "editor-spotlight");
    stage.click(&mut m, 850., 162.);
    stage.click(&mut m, 853., 231.);
    until(&mut stage, &mut m, "pixelation", |m| (m.editor.time() - 0.4).abs() < 0.04);
    settle(&mut stage, &mut m);
    keep(&stage, "editor-mosaic");
    stage.key(&mut m, VK_S, true);
    let path = std::fs::read_dir(clip.parent().unwrap()).unwrap().flatten().map(|e| e.path()).find(|p| p.to_string_lossy().ends_with(".replay.json")).unwrap();
    let graphics = || {
        let doc: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        doc["montage"]["graphics"].as_array().unwrap().clone()
    };
    let effects = graphics();
    assert_eq!(effects[0]["kind"], "Focus");
    assert_eq!(effects[1]["kind"], "Mosaic");
    stage.key(&mut m, VK_Z, true);
    stage.key(&mut m, VK_S, true);
    assert_eq!(graphics().len(), 1);
    stage.key(&mut m, VK_Y, true);
    stage.key(&mut m, VK_S, true);
    assert_eq!(graphics(), effects);
    m.s.go = Some(replay_ui::app::Go::Edit(vec![path.clone()]));
    stage.frame(&mut m);
    ready(&mut stage, &mut m);
    let info = save(&mut stage, &mut m);
    let mut decoder = replay_av::Preview::open(&info.path, None, (640, 360)).unwrap();
    let level = |pixels: &[u8], x: usize, y: usize| pixels[4 * (y * 640 + x)] as u32;
    let active = decoder.at(1., &mut || true).unwrap().unwrap();
    let clear = decoder.at(4., &mut || true).unwrap().unwrap();
    assert!(level(&active.pixels, 110, 80) < level(&clear.pixels, 110, 80) * 2 / 3);
    assert!(level(&active.pixels, 320, 128) > level(&active.pixels, 110, 80));
}

#[test]
fn freeze_from_playhead_drags_saves_and_reopens_with_the_correct_marker_time() {
    let p = clips("freeze-frame");
    let (mut stage, mut m, _) = window(&p, Lang::Ru);
    let clip = m.s.library.list()[0].path.clone();
    m.s.go = Some(replay_ui::app::Go::Edit(vec![clip.clone()]));
    stage.frame(&mut m);
    ready(&mut stage, &mut m);
    stage.key(&mut m, VK_NEXT, false);
    until(&mut stage, &mut m, "marker", |m| (m.editor.time() - 3.).abs() < 0.01);
    stage.key(&mut m, VK_F, false);
    until(&mut stage, &mut m, "hold at 3s", |m| (m.editor.time() - 4.).abs() < 0.01);
    settle(&mut stage, &mut m);
    keep(&stage, "editor-freeze");
    stage.key(&mut m, VK_S, true);
    let path = std::fs::read_dir(clip.parent().unwrap()).unwrap().flatten().map(|e| e.path()).find(|p| p.to_string_lossy().ends_with(".replay.json")).unwrap();
    let parts = || {
        let doc: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        doc["montage"]["parts"].as_array().unwrap().clone()
    };
    let frozen = parts();
    assert_eq!(frozen.len(), 3);
    assert_eq!(frozen[1]["hold"], 3.);
    assert_eq!(frozen[1]["to"], 2.);
    stage.key(&mut m, VK_Z, true);
    stage.key(&mut m, VK_S, true);
    assert_eq!(parts().len(), 1);
    stage.key(&mut m, VK_Y, true);
    stage.key(&mut m, VK_S, true);
    assert_eq!(frozen, parts());
    settle(&mut stage, &mut m);
    // Right edge of the still. A drag stretches it without exposing
    // adjacent source frames or losing the held frame's timestamp.
    stage.press(&mut m, 270., 601.);
    stage.point(&mut m, 289., 601.);
    stage.point(&mut m, 321., 601.);
    stage.release(&mut m);
    settle(&mut stage, &mut m);
    stage.key(&mut m, VK_S, true);
    let now = parts();
    let duration = now[1]["to"].as_f64().unwrap();
    assert!((duration - 3.).abs() < 0.04, "{now:?}");
    assert_eq!(now[1]["hold"], 3.);
    m.s.go = Some(replay_ui::app::Go::Edit(vec![path.clone()]));
    stage.frame(&mut m);
    ready(&mut stage, &mut m);
    stage.key(&mut m, VK_LEFT, true);
    stage.key(&mut m, VK_S, true);
    assert_eq!(parts(), now);
    let info = save(&mut stage, &mut m);
    assert!((info.seconds - 12. - duration).abs() < 0.06);
    assert!(info.chapters.iter().any(|(t, _)| (*t - duration - 3.).abs() < 0.05), "{:?}", info.chapters);
    let mut decoder = replay_av::Preview::open(&info.path, None, (640, 360)).unwrap();
    let before = decoder.at(3.2, &mut || true).unwrap().unwrap();
    let end = decoder.at(5.6, &mut || true).unwrap().unwrap();
    let after = decoder.at(8., &mut || true).unwrap().unwrap();
    let difference = |other: &[u8]| before.pixels.iter().zip(other).map(|(a, b)| a.abs_diff(*b) as u64).sum::<u64>();
    assert!(difference(&end.pixels) < difference(&after.pixels) / 3);
}

#[test]
fn choose_any_subset_and_control_a_recording_by_persistent_display_id() {
    use config::Target;
    use replay_core::ipc::{DisplayStatus, Screen};
    let p = clips("screen-picker");
    let (mut stage, mut m, link) = window(&p, Lang::Ru);
    let mut d = devices();
    d.screens[1].width = 1440;
    d.screens[1].height = 2560;
    d.screens[1].origin = (-1440, -560);
    link.seen.lock().unwrap().devices = Some(d.clone());
    stage.click(&mut m, 540., 165.);
    assert!(matches!(m.s.dialog, Some(Dialog::Displays { live: false, .. })));
    settle(&mut stage, &mut m);
    stage.click(&mut m, 435., 404.);
    stage.click(&mut m, 435., 342.);
    stage.point(&mut m, 0., 0.);
    assert!(matches!(&m.s.dialog,Some(Dialog::Displays{selected,..})if selected==&["b","a"]));
    keep(&stage, "displays");
    stage.click(&mut m, 723., 524.);
    let chosen = Target::Screens(vec!["b".into(), "a".into()]);
    assert!(matches!(&m.s.dialog,Some(Dialog::Source{next,..})if next==&chosen));
    stage.key(&mut m, VK_ESCAPE, false);
    assert_eq!(m.s.c.video.target, Target::Auto);
    link.seen.lock().unwrap().status = Some(Status::default());
    m.s.dialog = Some(Dialog::Displays { selected: vec![], live: false });
    settle(&mut stage, &mut m);
    stage.click(&mut m, 726., 295.);
    assert!(matches!(&m.s.dialog,Some(Dialog::Displays{selected,..})if selected==&["a","b"]));
    stage.point(&mut m, 0., 0.);
    settle(&mut stage, &mut m);
    keep(&stage, "displays-order");
    stage.click(&mut m, 723., 524.);
    assert!(m.s.dialog.is_none());
    assert_eq!(m.s.c.video.target, Target::Screens(vec!["a".into(), "b".into()]));
    let displays = d
        .screens
        .iter()
        .enumerate()
        .map(|(n, s)| DisplayStatus {
            id: s.id.clone(),
            recording: true,
            paused: n == 1,
            recorded_secs: 152. + (1 - n) as f64 * 18.,
            held_secs: 43.,
            width: s.width,
            height: s.height,
            fps: 60,
            source: "DXGI".to_owned(),
            encoder: "h264_nvenc".into(),
            ..Default::default()
        })
        .collect();
    d.screens.reverse();
    link.seen.lock().unwrap().devices = Some(d.clone());
    link.seen.lock().unwrap().status = Some(Status { displays, recording: true, recorded_secs: 170., fps: 60, recorded_bytes: 1504 << 20, ..status() });
    settle(&mut stage, &mut m);
    stage.click(&mut m, 540., 165.);
    assert!(matches!(m.s.dialog, Some(Dialog::Displays { live: true, .. })));
    settle(&mut stage, &mut m);
    keep(&stage, "displays-live");
    stage.key(&mut m, VK_ESCAPE, false);
    settle(&mut stage, &mut m);
    keep(&stage, "home-multi");
    d.screens.pop();
    for n in 1..11 {
        d.screens.push(Screen {
            id: format!("work-{n}"),
            name: format!("Conference room monitor {n}"),
            width: 1920,
            height: 1080,
            hz: 60,
            ..Default::default()
        });
    }
    link.seen.lock().unwrap().devices = Some(d);
    link.seen.lock().unwrap().status = Some(Status::default());
    m.s.c.lang = Lang::En;
    let mut small = Stage::new((900., 600.), 1.5).unwrap();
    m.s.dialog = Some(Dialog::Displays { selected: vec!["b".into(), "a".into()], live: false });
    settle(&mut small, &mut m);
    keep(&small, "displays-many");
    small.key(&mut m, VK_RETURN, false);
    assert!(matches!(m.s.dialog, Some(Dialog::Displays { .. })));
    small.key(&mut m, VK_ESCAPE, false);
    assert!(m.s.dialog.is_none());
}

#[test]
fn home_groups_advanced_actions_and_keeps_the_main_controls_visible() {
    let p = clips("home-actions");
    let (mut stage, mut m, link) = window(&p, Lang::Ru);
    stage.click(&mut m, 820., 420.);
    assert!(matches!(m.s.dialog, Some(Dialog::ShotTools)));
    stage.point(&mut m, 0., 0.);
    settle(&mut stage, &mut m);
    keep(&stage, "home-tools");
    stage.click(&mut m, 777., 535.);
    assert!(m.s.dialog.is_none());
    assert_eq!(m.page, Page::Settings);
    stage.click(&mut m, 162., 23.);
    assert_eq!(m.page, Page::Home);
    settle(&mut stage, &mut m);
    stage.click(&mut m, 680., 487.);
    stage.point(&mut m, 0., 0.);
    settle(&mut stage, &mut m);
    keep(&stage, "home-details");
    let mut small = Stage::new((900., 600.), 1.5).unwrap();
    m.s.c.lang = Lang::En;
    m.s.c.replay.seconds = 86400;
    link.seen.lock().unwrap().status = Some(Status { recording: true, recorded_secs: 82878., recorded_bytes: 45 << 30, paused: true, ..status() });
    settle(&mut small, &mut m);
    keep(&small, "home-paused");
    small.click(&mut m, 735., 335.);
    assert!(matches!(m.s.dialog, Some(Dialog::ShotTools)));
    small.key(&mut m, VK_ESCAPE, false);
    small.click(&mut m, 450., 79.);
    assert!(m.s.dialog.is_none(), "one screen must stay locked while recording");
    link.seen.lock().unwrap().status = Some(Status { replay: true, recoverable: 600., problem: "NVENC".into(), disk_free: 1 << 29, ..status() });
    m.s.rivals = vec!["OBS", "Medal"];
    settle(&mut small, &mut m);
    small.input.wheel = -8.;
    small.frame(&mut m);
    settle(&mut small, &mut m);
    keep(&small, "home-scrolled");
}

#[test]
fn tray_choices_do_not_dismiss_an_open_dialog() {
    use replay_ui::window::App;
    let p = clips("open-tools");
    let (mut stage, mut m, _) = window(&p, Lang::Ru);
    m.open(vec!["--tools".into()]);
    stage.frame(&mut m);
    assert!(matches!(m.s.dialog, Some(Dialog::ShotTools)));
    m.open(vec!["--displays".into()]);
    assert!(matches!(m.s.dialog, Some(Dialog::ShotTools)));
    stage.key(&mut m, VK_ESCAPE, false);
    m.open(vec!["--displays".into()]);
    stage.frame(&mut m);
    assert!(matches!(m.s.dialog, Some(Dialog::Displays { live: false, .. })));
}

#[test]
fn help_shows_real_bindings_without_running_the_commands() {
    use config::{Action, Key};
    let p = clips("help");
    let (mut stage, mut m, link) = window(&p, Lang::Ru);
    m.s.c.keys.insert(Action::Record, Some(Key { mods: config::CTRL | config::ALT, code: VK_F5.0 as u32 }));
    link.seen.lock().unwrap().status = Some(Status { busy_keys: vec![Action::Record], ..status() });
    stage.key(&mut m, VK_F1, false);
    settle(&mut stage, &mut m);
    assert!(matches!(m.s.dialog, Some(Dialog::Reference(0))));
    keep(&stage, "help-record");
    stage.key(&mut m, VK_RIGHT, false);
    assert!(matches!(m.s.dialog, Some(Dialog::Reference(1))));
    keep(&stage, "help-shots");
    stage.key(&mut m, VK_RIGHT, false);
    assert!(matches!(m.s.dialog, Some(Dialog::Reference(2))));
    keep(&stage, "help-edit");
    stage.key(&mut m, VK_F1, false);
    assert!(m.s.dialog.is_none());
    stage.key(&mut m, VK_F1, false);
    stage.click(&mut m, 312., 370.);
    settle(&mut stage, &mut m);
    assert!(m.s.dialog.is_none());
    assert_eq!(m.page, Page::Settings);
    assert_eq!(m.settings.section, Section::Keys);
    keep(&stage, "help-target");
    stage.click(&mut m, 80., 650.);
    assert!(matches!(m.s.dialog, Some(Dialog::Reference(0))));
    stage.key(&mut m, VK_ESCAPE, false);
    stage.key(&mut m, VK_3, true);
    stage.key(&mut m, VK_F1, false);
    assert!(matches!(m.s.dialog, Some(Dialog::Reference(2))));
}

#[test]
fn one_replay_window_presents_two_save_actions_with_exact_durations() {
    use replay_ui::settings::lengths_up_to;
    let p = clips("one-replay");
    let (mut stage, mut m, link) = window(&p, Lang::Ru);
    m.s.c.replay.seconds = 1800;
    m.s.c.replay.short_seconds = 120;
    link.seen.lock().unwrap().status = Some(Status { held_secs: 1805., ..status() });
    settle(&mut stage, &mut m);
    keep(&stage, "replay-full");
    stage.click(&mut m, 442., 418.);
    stage.point(&mut m, 1., 1.);
    settle(&mut stage, &mut m);
    keep(&stage, "replay-durations");
    use replay_core::ipc::Command;
    let sent = m.s.link.observe();
    stage.click(&mut m, 299., 48.);
    settle(&mut stage, &mut m);
    assert!(matches!(sent.try_recv(), Ok(Command::Save { seconds: Some(120), .. })));
    stage.click(&mut m, 442., 418.);
    stage.key(&mut m, VK_END, false);
    stage.key(&mut m, VK_RETURN, false);
    settle(&mut stage, &mut m);
    assert!(matches!(sent.try_recv(), Ok(Command::Save { seconds: Some(1200), .. })));
    stage.click(&mut m, 442., 418.);
    stage.key(&mut m, VK_HOME, false);
    stage.key(&mut m, VK_DOWN, false);
    stage.key(&mut m, VK_DOWN, false);
    stage.key(&mut m, VK_RETURN, false);
    settle(&mut stage, &mut m);
    assert!(matches!(sent.try_recv(), Ok(Command::Save { seconds: Some(5), .. })));
    stage.key(&mut m, VK_K, true);
    stage.input.text = "сохранить 2 мин".into();
    stage.frame(&mut m);
    settle(&mut stage, &mut m);
    keep(&stage, "replay-search");
    stage.key(&mut m, VK_RETURN, false);
    assert!(matches!(sent.try_recv(), Ok(Command::Save { seconds: Some(120), .. })));
    stage.click(&mut m, 318., 418.);
    settle(&mut stage, &mut m);
    assert!(matches!(sent.try_recv(), Ok(Command::Save { seconds: None, .. })));
    stage.key(&mut m, VK_F1, false);
    settle(&mut stage, &mut m);
    keep(&stage, "replay-keys");
    stage.key(&mut m, VK_ESCAPE, false);
    m.page = Page::Settings;
    m.settings.section = Section::Replay;
    settle(&mut stage, &mut m);
    keep(&stage, "replay-history");
    assert_eq!(m.s.c.replay.quick_seconds(), 120);
    let choices = lengths_up_to(1800, 567);
    assert!(choices.iter().any(|(t, _)| *t == 567));
    assert!(choices.iter().any(|(t, _)| *t == 1200));
    assert_eq!(choices.last().unwrap().0, 1800);
    assert!(choices.windows(2).all(|pair| pair[0].0 < pair[1].0));
    assert_eq!(lengths_up_to(86400, 120).last().unwrap().0, 86400);
    assert_eq!(lengths_up_to(5, 120).len(), 1);
}
