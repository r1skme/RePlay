//! Local image and subtitle imports. Each editor session owns its inbox.
//! A result arriving after an unrelated project opens is discarded.
use super::*;

pub(super) const PICTURES: usize = 16;
pub(super) const MAX_LAYERS: usize = 128;
pub(super) type Inbox = Arc<Mutex<Vec<Asset>>>;

pub(super) enum Asset {
    Picture(PathBuf, Arc<Bitmap>, f64),
    Captions(Vec<Graphic>),
    Audio(Cue),
    Movie(inset::Video, f64),
}

pub(super) fn limit() -> String {
    tr("В проект помещается до 128 слоёв и 16 разных картинок.", "A project can contain 128 layers and 16 distinct images.").into()
}

pub(super) fn picture(path: &Path) -> Result<Arc<Bitmap>, String> {
    let err = || format!("{} · {}", tr("Не удалось открыть картинку", "Can't open image"), path.file_name().unwrap_or_default().to_string_lossy());
    if !matches!(path.extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase().as_str(), "png" | "jpeg" | "jpg" | "bmp" | "tiff" | "tif" | "webp")
    {
        return Err(err());
    }
    let ((width, height, pixels), _) = replay_engine::picture::load_bounded(path, (1440, 1440)).map_err(|_| err())?;
    Ok(Arc::new(Bitmap { width, height, pixels }))
}

fn time(s: &str) -> Option<f64> {
    let mut fields = s.trim().split(':');
    let hours = fields.next()?.parse::<u32>().ok()?;
    let minutes = fields.next()?.parse::<u32>().ok()?;
    let (seconds, frac) = fields.next()?.split_once([',', '.'])?;
    let seconds = seconds.parse::<u32>().ok()?;
    if fields.next().is_some() || minutes > 59 || seconds > 59 || hours > 999 || !(1..=3).contains(&frac.len()) || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let ms = frac.parse::<u32>().ok()? * 10u32.pow(3 - frac.len() as u32);
    Some((hours * 3600 + minutes * 60 + seconds) as f64 + ms as f64 / 1000.)
}

fn timestamp(t: f64) -> String {
    let ms = (t.max(0.) * 1000.).round() as u64;
    format!("{:02}:{:02}:{:02},{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

fn parse(text: &str, total: f64) -> Result<Vec<Graphic>, String> {
    let error =
        || tr("Нужны субтитры SRT в UTF-8 с временными метками в пределах видео.", "Use UTF-8 SRT subtitles with timestamps within this video.").to_owned();
    let normal = text.trim_start_matches('\u{feff}').replace("\r\n", "\n").replace('\r', "\n");
    let mut result = Vec::new();
    let mut lines = normal.lines().map(str::trim);
    while let Some(line) = lines.find(|s| !s.is_empty()) {
        let stamp = if line.bytes().all(|b| b.is_ascii_digit()) { lines.next().ok_or_else(error)? } else { line };
        let (start, end) = stamp.split_once("-->").ok_or_else(error)?;
        let from = time(start).ok_or_else(error)?;
        let to = time(end).ok_or_else(error)?;
        if to <= from {
            return Err(error());
        }
        let words = lines.by_ref().take_while(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");
        if from >= total || words.is_empty() {
            continue;
        }
        if words.chars().count() > 120 {
            return Err(tr("Сократите каждую реплику до 120 знаков.", "Shorten each caption to 120 characters.").into());
        }
        if result.len() >= MAX_LAYERS {
            return Err(limit());
        }
        let mut g = Graphic::new(GraphicKind::Title, from, total);
        g.text = words;
        g.to = to.min(total);
        g.centre = [0.5, 0.85];
        g.size[1] = 0.095;
        g.lettering = Lettering::Outline;
        g.animation = Some(Animation::Still);
        result.push(g);
    }
    if result.is_empty() {
        return Err(error());
    }
    result.sort_by(|a, b| a.from.total_cmp(&b.from));
    Ok(result)
}

fn srt(graphics: &[Graphic], total: f64) -> String {
    use std::fmt::Write;
    let mut titles: Vec<_> = graphics.iter().filter(|g| g.kind == GraphicKind::Title && !g.text.trim().is_empty() && g.from < total).collect();
    titles.sort_by(|a, b| a.from.total_cmp(&b.from));
    let mut result = String::new();
    for (i, g) in titles.iter().enumerate() {
        let _ = write!(result, "{}\r\n{} --> {}\r\n{}\r\n\r\n", i + 1, timestamp(g.from), timestamp(g.to.min(total)), g.text.replace(['\r', '\n'], " ").trim());
    }
    result
}

fn read(path: PathBuf, subtitles: bool, total: f64, at: f64) -> Result<Asset, String> {
    if !subtitles {
        return Ok(Asset::Picture(path.clone(), picture(&path)?, at));
    }
    let error = || tr("Не удалось прочитать субтитры SRT. Нужен файл UTF-8 до 1 МБ.", "Cannot read SRT. Use a UTF-8 file no larger than 1 MB.").to_owned();
    if path.metadata().map_err(|_| error())?.len() > 1_048_576 {
        return Err(error());
    }
    let text = std::fs::read_to_string(&path).map_err(|_| error())?;
    parse(&text, total).map(Asset::Captions)
}

impl Editor {
    pub(super) fn pick_asset(&self, s: &Shared, subtitles: bool, at: f64, path: Option<PathBuf>) {
        let owner = s.waker;
        let folder = self.first().path.parent().map(Path::to_owned).unwrap_or_else(|| s.c.output.folder.clone());
        let inbox = self.import.clone();
        let total = length(&self.parts);
        self.pause();
        s.aside(
            move || {
                let filter = if subtitles {
                    (tr("Субтитры SRT", "SubRip subtitles"), "*.srt")
                } else {
                    (tr("Изображения", "Images"), "*.png;*.jpg;*.jpeg;*.bmp;*.tif;*.tiff;*.webp")
                };
                path.or_else(|| crate::settings::pick_path(owner.handle(), &folder, false, &[filter])).map(|p| read(p, subtitles, total, at))
            },
            move |s, asset| match asset {
                Some(Ok(a)) => inbox.lock().unwrap().push(a),
                Some(Err(message)) => s.complain(message),
                None => {}
            },
        );
    }

    pub(crate) fn offer_layer(&self, s: &Shared, path: &Path) -> bool {
        if self.parts.is_empty() {
            return false;
        }
        if self.panel == Panel::Layers && inset::supported(path) {
            self.pick_inset(s, self.time(), Some(path.to_owned()));
            return true;
        }
        if dub::supported(path) {
            let at = self.time();
            let role = if self.effects.cues.iter().any(|c| c.role == Role::Voice && c.at <= at && at < c.end()) { Role::Background } else { Role::Voice };
            self.pick_sound(s, role, at, Some(path.to_owned()));
            return true;
        }
        let captions = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("srt"));
        if captions
            || (self.panel == Panel::Layers
                && matches!(
                    path.extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase().as_str(),
                    "png" | "jpg" | "jpeg" | "bmp" | "tif" | "tiff" | "webp"
                ))
        {
            self.pick_asset(s, captions, self.time(), Some(path.to_owned()));
            return true;
        }
        false
    }

    pub(super) fn receive_asset(&mut self, s: &mut Shared) {
        let imports = std::mem::take(&mut *self.import.lock().unwrap());
        for incoming in imports {
            let total = length(&self.parts);
            let additions = match incoming {
                Asset::Audio(cue) => {
                    self.add_cue(cue, s);
                    continue;
                }
                Asset::Movie(input, at) => {
                    if self.graphics.len() >= MAX_LAYERS {
                        s.complain(limit());
                        continue;
                    }
                    let from = if at >= total - 0.01 { (total - input.seconds()).max(0.) } else { at };
                    let mut g = Graphic::new(GraphicKind::Picture, from, total);
                    g.size = [0.32, 0.32];
                    g.centre = [0.81, 0.78];
                    g.to = if input.repeat { total } else { total.min(from + input.seconds()) };
                    g.video = Some(input);
                    if !movies::active(&self.graphics, usize::MAX, &g) {
                        s.complain(inset::limit());
                        continue;
                    }
                    vec![g]
                }
                Asset::Picture(path, data, at) => {
                    if self.graphics.len() >= MAX_LAYERS || (self.images.len() >= PICTURES && !self.images.contains_key(&path)) {
                        s.complain(limit());
                        continue;
                    }
                    self.images.entry(path.clone()).or_insert(data);
                    let mut g = Graphic::new(GraphicKind::Picture, at.min((total - 0.25).max(0.)), total);
                    g.image = Some(path);
                    vec![g]
                }
                Asset::Captions(mut list) => {
                    list.retain(|g| g.from < total);
                    for g in &mut list {
                        g.to = g.to.min(total);
                    }
                    if self.graphics.len() + list.len() > MAX_LAYERS {
                        s.complain(limit());
                        continue;
                    }
                    if list.is_empty() {
                        continue;
                    }
                    s.say(format!("{} · {}", tr("Добавлено реплик", "Captions added"), list.len()));
                    list
                }
            };
            self.remember();
            self.panel = Panel::Layers;
            self.selected_layer = self.graphics.len();
            self.pause_at(additions[0].from + 0.5 * (additions[0].to - additions[0].from).min(1.));
            self.graphics.extend(additions);
            self.rebuild_layers();
        }
    }

    pub(super) fn save_captions(&self, s: &mut Shared) {
        let text = srt(&self.graphics, length(&self.parts));
        if text.is_empty() {
            s.complain(tr("Сначала добавьте текст.", "Add a title first."));
            return;
        }
        let first = self.first();
        let folder = first.path.parent().unwrap_or(&s.c.output.folder);
        let name = files::clean(&first.path.file_stem().unwrap_or_default().to_string_lossy());
        let path = files::free(folder, &name, "srt");
        let save = || -> std::io::Result<()> {
            let pending = files::Pending::new(&path)?;
            std::fs::write(pending.path(), text.as_bytes())?;
            pending.publish()?;
            Ok(())
        };
        match save() {
            Ok(()) => s.say(format!("{} · {}", tr("Субтитры сохранены", "Subtitles saved"), path.file_name().unwrap_or_default().to_string_lossy())),
            Err(e) => s.complain(e.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn utf8_srt_is_sorted_clipped_and_roundtrips_without_retiming() {
        let a=parse("\u{feff}1\r\n00:00:04,750 --> 00:00:10,999\r\nТест 2\r\n\r\n2\r\n00:00:00.1 --> 00:00:02,55\r\nТест\r\nодин\r\n\r\n3\r\n00:01:00,212 --> 00:01:05,444\r\nlater",5.).unwrap();
        assert_eq!(a.len(), 2);
        assert_eq!(a[0].text, "Тест один");
        assert_eq!(a[0].to, 2.55);
        assert_eq!(a[1].to, 5.);
        assert_eq!(parse(&srt(&a, 5.), 5.).unwrap(), a);
        assert_eq!(timestamp(59.9999), "00:01:00,000");
        assert!(parse("1\n00:00:60,000 --> 00:02:02,000\nbad", 180.).is_err());
        assert!(parse("1\n00:00:05,000 --> 00:00:03,000\nbad", 20.).is_err());
    }
}
