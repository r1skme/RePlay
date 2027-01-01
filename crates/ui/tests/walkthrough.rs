//! Generate a short editable walkthrough from the real offscreen UI.
//! No display, input device, audio device, real clipboard or recording session is used.
//! FFmpeg CLI is only used to encode the synthetic source. RePlay exports the project.
mod common;

use common::*;
use replay_core::{
    config::Lang,
    guide::{LEFT, Point, Writer, sidecar},
    ipc::{Command, Status},
};
use replay_ui::{
    app::{Dialog, Go, Main},
    window::{App, Stage},
};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Stdio,
};
use windows::Win32::UI::Input::KeyboardAndMouse::*;

const FPS: i64 = 60;
const FRAMES: i64 = 14 * FPS;

fn motion(t: f32) -> (f32, f32) {
    let stops: &[(f32, f32, f32)] = &[
        (0., 945., 535.),
        (0.7, 945., 535.),
        (1.53, 676., 526.),
        (2.15, 676., 526.),
        (2.98, 630., 294.),
        (3.7, 630., 294.),
        (4.46, 608., 390.),
        (5.28, 608., 390.),
        (6.03, 541., 457.),
        (6.8, 541., 457.),
        (7.87, 420., 50.),
        (8.58, 420., 50.),
        (9.45, 465., 553.),
        (10.27, 465., 553.),
        (11.15, 348., 238.),
        (11.93, 348., 238.),
        (12.63, 360., 269.),
        (14., 360., 269.),
    ];
    for p in stops.windows(2) {
        let [(start, x, y), (end, u, v)] = [p[0], p[1]];
        if t <= end {
            let k = ((t - start) / (end - start)).clamp(0., 1.);
            let k = k * k * k * (k * (k * 6. - 15.) + 10.);
            let arc = ((u - x).abs() + (v - y).abs()) * 0.07 * (std::f32::consts::PI * k).sin();
            return (x + (u - x) * k + arc, y + (v - y) * k - arc);
        }
    }
    (360., 269.)
}

fn source(dir: &Path, m: &mut Main, link: &replay_ui::link::Link) -> PathBuf {
    let mut stage = Stage::new((1280., 720.), 1.5).unwrap();
    m.s.library = replay_ui::library::Library::fixed(Vec::new());
    m.s.c.replay.seconds = 1800;
    m.s.c.replay.short_seconds = 120;
    link.seen.lock().unwrap().status = Some(Status { held_secs: 1800., game: String::new(), ..status() });
    let messages = m.s.link.observe();
    settle(&mut stage, m);
    let file = dir.join("RePlay.mp4");
    let mut child = std::process::Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-v",
            "error",
            "-n",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "bgra",
            "-s",
            "1920x1080",
            "-framerate",
            "60",
            "-i",
            "pipe:0",
            "-an",
            "-vf",
            "scale=out_color_matrix=bt709:in_range=pc:out_range=tv,format=yuv420p",
            "-colorspace",
            "bt709",
            "-color_primaries",
            "bt709",
            "-color_trc",
            "bt709",
            "-c:v",
            "libx264",
            "-threads",
            "4",
            "-crf",
            "12",
            "-preset",
            "veryfast",
            "-g",
            "60",
            "-bf",
            "0",
            "-movflags",
            "+faststart",
        ])
        .arg(&file)
        .stdin(Stdio::piped())
        .spawn()
        .expect("FFmpeg CLI with libx264");
    let mut pipe = child.stdin.take().unwrap();
    let mut trace = Writer::default();
    let mut down = false;
    for i in 0..FRAMES {
        let (x, y) = motion(i as f32 / FPS as f32);
        let held = matches!(i,100..=105|191..=196|376..=381|488..=493);
        if held && !down {
            stage.press(m, x, y)
        } else if down && !held {
            stage.release(m)
        } else {
            stage.point(m, x, y)
        }
        down = held;
        trace.push(&file, i * 1_000_000 / FPS, Some(Point::at(x / 1280., y / 720., if down { LEFT } else { 0 })));
        match i {
            116 => {
                keep(&stage, "sample-history");
                assert!(stage.state.has_popup());
            }
            202 => {
                assert_eq!(m.s.c.replay.seconds, 1200);
                assert_eq!(m.s.c.replay.quick_seconds(), 120);
                link.seen.lock().unwrap().status.as_mut().unwrap().held_secs = 1200.;
            }
            266 => keep(&stage, "sample-full"),
            396 => {
                keep(&stage, "sample-save");
                assert!(stage.state.has_popup());
            }
            506 => assert!(messages.try_iter().any(|c| matches!(c, Command::Save { seconds: Some(120), .. }))),
            621 => {
                stage.key(m, VK_F1, false);
                assert!(matches!(m.s.dialog, Some(Dialog::Reference(0))));
            }
            689 => keep(&stage, "sample-shortcuts"),
            _ => {}
        }
        let (w, h, frame) = stage.read().unwrap();
        assert_eq!((w, h), (1920, 1080));
        pipe.write_all(&frame).unwrap();
    }
    drop(pipe);
    assert!(child.wait().unwrap().success());
    trace.finish(file.metadata().unwrap().len()).unwrap();
    stage.key(m, VK_ESCAPE, false);
    assert!(sidecar(&file).is_file());
    file
}

fn ready(stage: &mut Stage, m: &mut Main) {
    until(stage, m, "preview", |m| m.editor.has_picture());
    until(stage, m, "timeline", |m| m.s.thumbs.are_quiet());
    settle(stage, m);
}

#[test]
#[ignore = "Documentation only. Needs REPLAY_DEMO, a new local directory, and ffmpeg.exe with libx264."]
fn make_replay_walkthrough() {
    for name in ["REPLAY_TEST_SILENT", "REPLAY_NO_CLIPBOARD"] {
        assert!(std::env::var_os(name).is_some());
    }
    let dir = PathBuf::from(std::env::var_os("REPLAY_DEMO").expect("Set REPLAY_DEMO to a new directory"));
    assert!(dir.is_absolute());
    fs::create_dir(&dir).expect("Choose an unused directory");
    let p = clips("walkthrough");
    let (mut stage, mut m, link) = window(&p, Lang::Ru);
    let video = source(&dir, &mut m, &link);
    m.s.go = Some(Go::Edit(vec![video]));
    stage.frame(&mut m);
    ready(&mut stage, &mut m);
    stage.click(&mut m, 999., 423.);
    until(&mut stage, &mut m, "zoom preview", |m| m.editor.time() > 1.);
    settle(&mut stage, &mut m);
    keep(&stage, "sample-preview");
    stage.click(&mut m, 965., 689.);
    settle(&mut stage, &mut m);
    keep(&stage, "sample-camera");
    let captions = dir.join("RePlay.srt");
    fs::write(&captions, include_str!("walkthrough.ru.srt")).unwrap();
    stage.click(&mut m, 1031., 116.);
    m.open(vec!["--clip".into(), captions.to_string_lossy().into_owned()]);
    settle(&mut stage, &mut m);
    stage.key(&mut m, VK_S, true);
    let project = fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).find(|path| path.to_string_lossy().ends_with(".replay.json")).unwrap();
    let text = fs::read_to_string(&project).unwrap();
    assert!(!text.contains(":\\\\"));
    let mut doc: serde_json::Value = serde_json::from_str(&text).unwrap();
    let data = &doc["montage"];
    assert_eq!(data["graphics"].as_array().unwrap().len(), 5);
    assert_eq!(data["styles"].as_object().unwrap().values().next().unwrap()["zooms"].as_array().unwrap().len(), 2);
    // Move the captions below the controls, then add one manual zoom for
    // F1. The two automatically generated zooms stay separately editable.
    for g in doc["montage"]["graphics"].as_array_mut().unwrap() {
        g["centre"][1] = 0.923.into();
        g["lettering"] = "Card".into();
        g["animation"] = "Fade".into();
        g["size"][1] = 0.097.into();
    }
    let styles = &mut doc["montage"]["styles"]["RePlay.mp4"];
    let list = styles["zooms"].as_array_mut().unwrap();
    for z in list.iter_mut() {
        z["power"] = 1.52.into();
        z["ramp"] = 0.5.into();
    }
    let mut final_zoom = replay_core::guide::Zoom::new(11.55, [0.345, 0.356], 14., 1.75);
    final_zoom.ramp = 0.52;
    final_zoom.to = 14.;
    list.push(serde_json::to_value(final_zoom).unwrap());
    doc["position"] = 0.into();
    fs::write(&project, serde_json::to_vec_pretty(&doc).unwrap()).unwrap();
    m.s.go = Some(Go::Edit(vec![project]));
    stage.frame(&mut m);
    ready(&mut stage, &mut m);
    stage.key(&mut m, VK_RIGHT, true);
    stage.key(&mut m, VK_RIGHT, true);
    until(&mut stage, &mut m, "first caption", |m| m.editor.time() > 1.85);
    settle(&mut stage, &mut m);
    keep(&stage, "sample-zoom-final");
    stage.key(&mut m, VK_E, true);
    until(&mut stage, &mut m, "export", |m| m.s.jobs.list.lock().unwrap().iter().any(|j| j.result.is_some()));
    let result = m.s.jobs.list.lock().unwrap()[0].result.clone().unwrap().unwrap().path.unwrap();
    let info = replay_av::Reader::open(&result).unwrap().info().clone();
    assert_eq!((info.width, info.height), (1920, 1080));
    assert!((info.seconds - 14.).abs() < 0.05);
    assert!(!sidecar(&result).exists());
    fs::copy(result, dir.join("RePlay-guide.mp4")).unwrap();
}
