//! The image jobs always produce new, independently named files.
//! Decoding, WIC conversion and the output canvas run outside the window.
use super::layout::*;
use crate::canvas::*;
use crate::link::{Outcome, Progress};
use replay_core::{files, tr};
use replay_engine::{
    picture,
    shot::{self, Shot},
};
use std::{
    path::{Path, PathBuf},
    time::SystemTime,
};

#[derive(Clone)]
pub(super) struct File {
    pub path: PathBuf,
    pub size: Size,
    pub bytes: u64,
    modified: SystemTime,
}
pub(super) struct Source {
    pub file: File,
    pub proxy: Shot,
}
fn name(p: &Path) -> String {
    p.file_name().unwrap_or_default().to_string_lossy().into_owned()
}
fn stamp(path: &Path) -> Result<(u64, SystemTime), String> {
    std::fs::metadata(path).and_then(|m| Ok((m.len(), m.modified()?))).map_err(|e| format!("{} · {e}", name(path)))
}
impl File {
    fn unchanged(&self) -> Result<(), String> {
        if (self.bytes, self.modified) != stamp(&self.path)? {
            return Err(format!("{} · {}", name(&self.path), tr("Файл изменился. Откройте его заново.", "File changed. Reopen it to continue.")));
        }
        Ok(())
    }
    fn load(&self, bounds: Size) -> Result<Shot, String> {
        self.unchanged()?;
        let ((width, height, pixels), size) = picture::load_bounded(&self.path, bounds).map_err(|e| format!("{} · {}", name(&self.path), e.message()))?;
        self.unchanged()?;
        if size != self.size {
            return Err(tr("Размер изображения изменился", "The image dimensions changed").into());
        }
        Ok(Shot { width, height, pixels })
    }
}
pub(super) fn prepare(files: Vec<PathBuf>, mut progress: impl FnMut(usize) -> bool) -> Result<Vec<Source>, String> {
    let limit = match files.len() {
        1..=2 => (1200, 960),
        3..=8 => (768, 640),
        9..=32 => (448, 384),
        _ => (192, 192),
    };
    let mut ready = Vec::with_capacity(files.len());
    for (n, path) in files.into_iter().enumerate() {
        if !progress(n) {
            return Err(String::new());
        }
        let (bytes, modified) = stamp(&path)?;
        let ((width, height, pixels), size) = picture::load_bounded(&path, limit).map_err(|e| format!("{} · {}", name(&path), e.message()))?;
        let file = File { path, size, bytes, modified };
        file.unchanged()?;
        ready.push(Source { file, proxy: Shot { width, height, pixels } });
    }
    Ok(ready)
}

/// Clockwise in integer pixels. The converter never rescales already scaled proxies.
pub(super) fn rotate(mut src: Shot, quarter: usize) -> Shot {
    let (w, h) = (src.width as usize, src.height as usize);
    match quarter % 4 {
        0 => src,
        2 => {
            for i in 0..w * h / 2 {
                let j = w * h - 1 - i;
                for k in 0..4 {
                    src.pixels.swap(i * 4 + k, j * 4 + k);
                }
            }
            src
        }
        direction => {
            let mut dst = vec![0; src.pixels.len()];
            for (i, pixel) in src.pixels.chunks_exact(4).enumerate() {
                let (x, y) = (i % w, i / w);
                let j = if direction == 1 { x * h + h - y - 1 } else { (w - 1 - x) * h + y };
                dst[j * 4..j * 4 + 4].copy_from_slice(pixel);
            }
            Shot { width: h as u32, height: w as u32, pixels: dst }
        }
    }
}
/// Amplify differences in displayed colour or alpha. Use the source buffer
/// as the output plane so that only two full-resolution inputs are needed.
pub(super) fn difference(a: &mut Shot, b: &Shot) {
    debug_assert_eq!((a.width, a.height), (b.width, b.height));
    for (p, q) in a.pixels.chunks_exact_mut(4).zip(b.pixels.chunks_exact(4)) {
        let d = p.iter().zip(q).map(|(&a, &b)| a.abs_diff(b)).max().unwrap_or_default();
        let heat = d.saturating_mul(5);
        p.copy_from_slice(&[32u8.saturating_add(heat / 5), 23u8.saturating_add((heat as u16 * 3 / 4) as u8), 21u8.saturating_add(heat), 255]);
    }
}
pub(super) fn tile(c: &Canvas, scene: Rect, plan: &Plan, o: Options, n: usize, image: &Image) {
    let area = plan.at(scene, n);
    let arrange = o.mode == Mode::Arrange;
    let scale = scene.w / plan.size.0 as f32 * plan.scale;
    let radius = if arrange { (o.round.round() * scale).min(area.w.min(area.h) * 0.5) } else { 0. };
    let split = o.mode == Mode::Compare && o.view == View::Split;
    let blend = o.mode == Mode::Compare && o.view == View::Blend && n == 1;
    let visible = if split {
        let mut part = scene;
        let left = part.take_left(scene.w * o.split);
        if n == 0 { left } else { part }
    } else {
        scene
    };
    if visible.w <= 0. {
        return;
    }
    c.clip(visible);
    if arrange && o.shadow {
        for i in 0..10 {
            let d = i as f32 * scale * 1.25;
            c.fill(area.inset(-d).moved(0., 5. * scale), radius + d, hex(0x10152a).fade(0.048 - i as f32 * 0.0045));
        }
    }
    let opacity = if blend { o.split } else { 1. };
    c.image_part(image, rect(0., 0., image.width as f32, image.height as f32), area, radius, opacity);
    c.unclip();
}
fn composite(files: &[File], o: Options, progress: Progress) -> Result<Shot, String> {
    let plan = Plan::new(&files.iter().map(|f| f.size).collect::<Vec<_>>(), o);
    let (width, height) = plan.size;
    if o.mode == Mode::Compare && o.view == View::Difference {
        if files.len() != 2 || files[0].size != files[1].size {
            return Err(tr("Для поиска отличий нужны снимки одного размера", "Use equal dimensions for differences").into());
        }
        let mut a = files[0].load(plan.size)?;
        if !progress(0.35) {
            return Err(String::new());
        }
        let b = files[1].load(plan.size)?;
        if !progress(0.7) {
            return Err(String::new());
        }
        difference(&mut a, &b);
        return Ok(a);
    }
    let c = Canvas::new(None, plan.size, 1.).map_err(|e| e.message())?;
    c.begin(o.background());
    for (n, file) in files.iter().enumerate() {
        if !progress(0.78 * n as f64 / files.len() as f64) {
            return Err(String::new());
        }
        let dst = plan.slots[n];
        let input = file.load((dst.w as u32, dst.h as u32))?;
        let image = c.load(input.width, input.height, &input.pixels).map_err(|e| e.message())?;
        tile(&c, c.area(), &plan, o, n, &image);
        // Flush each tile in large batches to bound live GPU allocations.
        if files.len() > 8 && (n + 1) % 8 == 0 {
            unsafe { c.target.Flush(None, None) }.map_err(|e| e.message())?;
        }
    }
    c.end().map_err(|e| e.message())?;
    if !progress(0.81) {
        return Err(String::new());
    }
    Ok(Shot { width, height, pixels: c.read().map_err(|e| e.message())? })
}

fn stage(to: &Path, mut shot: Shot, quality: u8) -> Result<files::Pending, String> {
    let pending = files::Pending::new(to).map_err(|e| e.to_string())?;
    picture::save_image(pending.path(), shot.width, shot.height, &mut shot.pixels, true, quality).map_err(|e| e.message())?;
    Ok(pending)
}
pub(super) fn run(files: Vec<File>, o: Options, folder: &Path, markup: bool, progress: Progress) -> Result<Outcome, String> {
    if !progress(0.) {
        return Err(String::new());
    }
    let mut staged = Vec::new();
    let mut first = None;
    if o.mode == Mode::Convert {
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
        let extension = if o.jpeg { "jpg" } else { "png" };
        for (n, file) in files.iter().enumerate() {
            if !progress(n as f64 / files.len() as f64) {
                return Err(String::new());
            }
            let stem = files::clean(&file.path.file_stem().unwrap_or_default().to_string_lossy());
            // Include the index even for identical basenames in different folders.
            let title = format!("{stem} - {} {:03}", tr("копия", "copy"), n + 1);
            let to = files::free(folder, &title, extension);
            let shot = rotate(file.load((o.edge, o.edge))?, o.quarter);
            if !progress((n as f64 + 0.52) / files.len() as f64) {
                return Err(String::new());
            }
            staged.push(stage(&to, shot, o.quality.round() as u8)?);
            first.get_or_insert(to);
        }
    } else {
        let title = if o.mode == Mode::Compare { tr("Сравнение", "Comparison") } else { tr("Коллаж", "Collage") };
        let image = composite(&files, o, progress)?;
        if !progress(0.89) {
            return Err(String::new());
        }
        if markup {
            shot::forward("--markup", title, &image, (0, 0)).map_err(|e| e.to_string())?;
            return Ok(Outcome { text: tr("Открыто для разметки", "Opened for annotation").into(), path: None });
        }
        let to = files::new_path(folder, title, "png").map_err(|e| e.to_string())?;
        staged.push(stage(&to, image, 100)?);
        first = Some(to);
    }
    // Complete every conversion first. Cancelling or losing a source
    // during processing will only remove this job's own staging files.
    for file in files {
        file.unchanged()?;
    }
    if !progress(1.) {
        return Err(String::new());
    }
    let total = staged.len();
    for (i, pending) in staged.into_iter().enumerate() {
        pending.publish().map_err(|e| format!("{} {i}/{total} · {e}", tr("Сохранено", "Saved")))?;
    }
    Ok(Outcome { text: format!("{} · {total}", tr("Сохранено в библиотеку", "Saved to the library")), path: first })
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn pattern(w: u32, h: u32) -> Shot {
        Shot { width: w, height: h, pixels: (0..w * h).flat_map(|p| [p as u8, (p / w) as u8, 12, 255]).collect() }
    }
    #[test]
    fn rotations_match_source_and_alpha_changes_are_visible() {
        let a = rotate(pattern(3, 2), 1);
        assert_eq!((a.width, a.height), (2, 3));
        assert_eq!(a.pixels.chunks_exact(4).map(|p| p[0]).collect::<Vec<_>>(), [3, 0, 4, 1, 5, 2]);
        assert_eq!(rotate(a, 3).pixels, pattern(3, 2).pixels);
        let mut a = rotate(rotate(pattern(7, 10), 2), 2);
        let mut b = pattern(7, 10);
        assert_eq!(a.pixels, b.pixels);
        b.pixels[7] -= 1;
        difference(&mut a, &b);
        assert_ne!(&a.pixels[..4], &a.pixels[4..8]);
        assert_eq!(&a.pixels[..4], &a.pixels[8..12]);
    }
    #[test]
    fn cancelled_conversion_unstages_the_entire_batch_and_detects_moved_inputs() {
        let root = Scratch(std::env::temp_dir().join(format!("replay-image-set-{}-{}", std::process::id(), files::unix_ms())));
        let to = root.0.join("to");
        let mut paths = vec![];
        for n in 0..3 {
            let folder = root.0.join(format!("{n}"));
            std::fs::create_dir_all(&folder).unwrap();
            let path = folder.join("same.png");
            picture::save(&path, 80, 40, &mut pattern(80, 40).pixels).unwrap();
            paths.push(path);
        }
        let inputs = prepare(paths.clone(), |_| true).unwrap().into_iter().map(|s| s.file).collect::<Vec<_>>();
        let options = Options { mode: Mode::Convert, quarter: 3, edge: 64, ..Options::new(3) };
        let contents = || std::fs::read_dir(&to).unwrap().flatten().map(|e| e.path()).collect::<Vec<_>>();
        for at in [0.4, 0.82, 1.] {
            assert_eq!(run(inputs.clone(), options, &to, false, &mut |p| p < at), Err(String::new()));
            assert!(contents().is_empty());
        }
        for n in 1..=2 {
            run(inputs.clone(), options, &to, false, &mut |_| true).unwrap();
            let files = contents();
            assert_eq!(files.len(), 3 * n);
            for p in files {
                let (w, h, _) = picture::load(&p).unwrap();
                assert_eq!((w, h), (32, 64));
            }
        }
        let mut moved = false;
        let err = run(inputs, options, &to, false, &mut |progress| {
            if !moved && progress > 0.32 {
                moved = true;
                std::fs::rename(&paths[0], root.0.join("moved.png")).unwrap();
            }
            true
        })
        .unwrap_err();
        assert!(moved && !err.is_empty());
        assert_eq!(contents().len(), 6);
        assert!(paths[1].exists() && paths[2].exists());
    }
}
