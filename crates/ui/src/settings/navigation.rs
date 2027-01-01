//! Settings navigation stays local. Search matches both languages and common
//! abbreviations, even when the relevant section is collapsed.
use super::*;

pub(crate) fn sections() -> [(Section, char, &'static str); 9] {
    [
        (Section::Video, '\u{e714}', tr("Видео", "Video")),
        (Section::Replay, '\u{e777}', tr("Повторы", "Replay")),
        (Section::Sound, '\u{e767}', tr("Звук", "Audio")),
        (Section::Shots, '\u{e722}', tr("Скриншоты", "Screenshots")),
        (Section::Files, '\u{e8b7}', tr("Сохранение", "Files")),
        (Section::Keys, '\u{e765}', tr("Горячие клавиши", "Hotkeys")),
        (Section::Games, '\u{e7fc}', tr("Интеграции", "Integrations")),
        (Section::General, '\u{e713}', tr("Общие", "General")),
        (Section::Help, '\u{e9d9}', tr("Диагностика", "Diagnostics")),
    ]
}

#[derive(Clone, Copy)]
pub(crate) struct Hit {
    pub section: Section,
    pub label: &'static str,
    target: Id,
    advanced: bool,
}

pub(crate) fn matches(query: &str) -> Vec<Hit> {
    use Section::*;
    let filter = query.trim().to_lowercase().replace('ё', "е");
    let mut results = Vec::new();
    let mut entry = |section, control, advanced, ru: &'static str, en: &'static str, tags| {
        let keywords = format!("{ru} {en} {tags}").to_lowercase().replace('ё', "е");
        if filter.split_whitespace().all(|word| keywords.contains(word)) {
            results.push(Hit { section, label: tr(ru, en), target: id(control, 0), advanced });
        }
    };
    entry(Video, "target", false, "Экран или окно игры", "Screen or game window", "снимать источник монитор видео screen capture display monitor");
    entry(
        Video,
        "select source",
        false,
        "Запись области или окна",
        "Record an area or window",
        "фрагмент выделение кадр часть экрана источник регион source crop region display application",
    );
    entry(Video, "size", false, "Разрешение видео", "Video resolution", "размер 4k 8k 16k 1080p 1440p ширина высота размер кадра size");
    entry(Video, "fps", false, "Частота кадров", "Frame rate", "кадров в секунду фпс fps 30 60 120 144 240 500 видео");
    entry(Video, "quality", false, "Качество и битрейт", "Quality and bitrate", "видео мбит качество сжатие mbps video recording");
    entry(
        Video,
        "cursor",
        false,
        "Курсор и клики в гайдах",
        "Tutorial cursor and clicks",
        "гайды мышь мыши зум масштаб нажатия указатель плавно mouse zoom smooth guide",
    );
    entry(Video, "codec", true, "Видеокодек и цвет", "Video codec and colour", "кодировщик h264 h.264 av1 hevc hdr 10 бит gpu nvidia amd intel nvenc amf qsv");
    entry(Video, "method", true, "Способ захвата", "Capture method", "экран черный лагает wgc dxgi windows graphics duplication");
    entry(Video, "stretch", true, "Пропорции видео", "Video aspect ratio", "растянуть полосы 4:3 16:9 stretch fit");
    entry(Video, "priority", true, "Приоритет записи", "Capture priority", "performance фпс fps лаги производительность нагрузка gpu");
    entry(Replay, "length", false, "Длительность повтора", "Replay length", "буфер секунды минуты клип длительность сохранить replay buffer 24 часа");
    entry(Replay, "run", false, "Когда работает повтор", "When replay runs", "автоматически ручной фон всегда только в игре automatic background game");
    entry(Replay, "short", false, "Вторая клавиша сохранения", "Second save shortcut", "короткий повтор буфер быстрый последние short clip");
    entry(Replay, "lead", true, "Предзапись", "Pre-roll", "начинать раньше до нажатия lead");
    entry(
        Replay,
        "keep",
        true,
        "Память и место на диске",
        "Buffer storage and limits",
        "повтор кэш оперативная ram disk ssd диск буфер папка временные файлы limit",
    );
    entry(
        Sound,
        "track on",
        false,
        "Источники звука и громкость",
        "Audio sources and levels",
        "микрофон голос чат программы игра звук системы discord mic volume devices устройство наушники",
    );
    entry(
        Sound,
        "sound mode",
        false,
        "Звук игры или окна",
        "Game or window audio",
        "только приложение вкладка звук игры режим process loopback game audio window app",
    );
    entry(Sound, "separate", false, "Звуковые дорожки", "Audio tracks", "раздельные микс separate tracks дорожка голос");
    entry(Sound, "gate", false, "Шум микрофона", "Microphone noise", "фильтр шумоподавление mic noise gate");
    entry(Sound, "sound codec", true, "Аудиокодек и качество", "Audio codec and quality", "звук аудио битрейт aac wav lossless flac pcm кбит");
    entry(Shots, "shot action", false, "Действие после снимка", "After capture", "скриншот editor редактор сохранить папка буфер обмена clipboard copy sharex");
    entry(
        Shots,
        "shot hotkeys",
        false,
        "Линейка, палитра и снимки",
        "Ruler, colour and screenshot tools",
        "hex контраст пипетка цвет rgb ruler contrast picker scrolling прокрутка qr ocr горячие клавиши снимок",
    );
    entry(Shots, "shot format", false, "Формат скриншота и курсор", "Screenshot format and cursor", "jpeg jpg png снимок картинка указатель");
    entry(Files, "folder", false, "Папка записей и скриншотов", "Save location", "сохранить путь файлы папка клипы каталог видео записи folder path clips");
    entry(Files, "container", false, "Формат видео", "Video file format", "контейнер mp4 mkv mov");
    entry(Files, "share limit", true, "Размер копии для отправки", "Sharing size limit", "discord telegram копия сжать файл отправить чат");
    entry(Keys, "key", false, "Горячие клавиши", "Hotkeys", "сочетание кнопки быстрые клавиатура комбинации f10 f9 print screen shortcut keyboard");
    entry(
        Games,
        "game on",
        false,
        "Автоматические хайлайты",
        "Automatic highlights",
        "кс2 cs2 dota2 dota 2 lol league gsi события игры клипы интеграции метки",
    );
    entry(Games, "webhook", false, "Отправка в Discord", "Share to Discord", "вебхук отправить discord webhook");
    entry(Games, "api", false, "Локальное управление", "Local control", "api stream deck порт токен ключ script");
    entry(General, "lang", false, "Язык и оформление", "Language and appearance", "русский английский english theme dark light тема светлая темная");
    entry(General, "autostart", false, "Автозапуск", "Start with Windows", "startup автозагрузка запуск включение трей");
    entry(General, "notices", false, "Уведомления и звуковые сигналы", "Notification sounds", "звук громкость сигналы sound volume окна");
    entry(
        Help,
        "diagnostics",
        false,
        "Проверка записи",
        "Recording diagnostics",
        "нагрузка потеря кадров ошибки отчет видеокарта диагностика тест test gpu support",
    );
    entry(General, "drafts", false, "Черновики монтажа", "Editor recovery", "автосохранение проект сохранить черновик восстановление drafts autosave project");
    results
}

impl Settings {
    pub(crate) fn reveal_key(&mut self, action: Action) {
        self.select(Section::Keys);
        self.seek = Action::ALL.iter().position(|a| *a == action).map(|n| id("key", n));
    }
    pub(crate) fn reveal(&mut self, hit: Hit) {
        self.select(hit.section);
        if hit.advanced {
            self.details[hit.section as usize] = true;
        }
        self.seek = Some(hit.target);
    }
    pub(crate) fn select(&mut self, section: Section) {
        self.section = section;
        self.query.clear();
        self.seek = None;
    }

    pub(super) fn sidebar(&mut self, ui: &mut Ui, s: &mut Shared, side: Rect) {
        let t = ui.t;
        let search = id("find settings", 0);
        let mut field = rect(side.x + 12., side.y + 16., side.w - 24., 34.);
        if ui.enabled && ui.i.ctrl_key('F') && self.waiting.is_none() {
            ui.focus_text(search, &self.query);
        }
        if !self.query.is_empty() {
            let clear = field.take_right(32.);
            if ui.icon_button(id("clear search", 0), clear, '\u{e711}', tr("Очистить поиск", "Clear search"))
                || (ui.enabled && ui.i.key(VK_ESCAPE) && self.waiting.is_none())
            {
                self.query.clear();
            }
        }
        if ui.field(search, field, &mut self.query, tr("Поиск   Ctrl+F", "Search   Ctrl+F")) {
            ui.scroll_to(id("settings results", 0), 0.);
            self.stop_waiting(s);
        }
        let step = ((side.h - 84.) / 9.).clamp(33., 41.);
        for (n, (section, glyph, name)) in sections().into_iter().enumerate() {
            let b = rect(side.x + 12., side.y + 64. + n as f32 * step, side.w - 24., step - 4.);
            let touch = ui.control(id("section", n), b);
            let on = self.section == section && self.query.trim().is_empty();
            let h = ui.ease(
                id("section", n),
                if on {
                    1.
                } else if touch.hot {
                    0.5
                } else {
                    0.
                },
            );
            ui.c.fill(b, 7., t.raised.fade(h));
            if on {
                ui.c.fill(rect(b.x, b.y + 8., 3., b.h - 16.), 1.5, t.accent);
            }
            if touch.focused {
                ui.c.stroke(b, 6., 1., t.accent);
            }
            ui.c.icon(rect(b.x + 12., b.y, 20., b.h), glyph, Style::Icon, if on { t.accent_text } else { t.muted });
            ui.text(rect(b.x + 41., b.y, b.w - 46., b.h), name, if on { Style::Strong } else { Style::Body }, if on { t.text } else { t.muted.mix(t.text, h) });
            if touch.clicked {
                self.select(section);
                ui.scroll_to(id("settings", n), 0.);
                self.stop_waiting(s);
                ui.s.again = true;
            }
        }
        if side.h > 510. {
            let help = rect(side.x + 12., side.bottom() - 88., side.w - 24., 35.);
            let t0 = ui.control(id("settings reference", 0), help);
            if t0.hot || t0.focused {
                ui.c.fill(help, 7., t.raised);
            }
            ui.c.icon(rect(help.x + 12., help.y, 20., help.h), '\u{e897}', Style::Icon, t.muted);
            ui.text(rect(help.x + 41., help.y, 108., help.h), tr("Справка", "Help"), Style::Body, t.muted);
            ui.c.text(help.pad(13., 0.), "F1", Style::Small, t.muted, Align::Right);
            if t0.clicked {
                self.stop_waiting(s);
                s.dialog = Some(Dialog::Reference(usize::from(self.section == Section::Shots)));
            }
        }
        if side.h > 510. {
            let area = rect(side.x + 22., side.bottom() - 42., side.w - 38., 24.);
            ui.c.icon(rect(area.x, area.y, 18., 24.), '\u{e73e}', Style::IconSmall, t.muted);
            ui.text(rect(area.x + 24., area.y, area.w - 24., 24.), tr("Автосохранение", "Auto-save is on"), Style::Small, t.muted);
        }
    }

    pub(super) fn results(&mut self, ui: &mut Ui, area: Rect) {
        let found = matches(&self.query);
        let moved = ui.begin_scroll(id("settings results", 0), area, 95. + found.len() as f32 * 58.);
        let x = area.x + 32.;
        let w = (area.w - 64.).min(780.);
        let y = area.y + 22. - moved;
        ui.text(rect(x, y, w, 34.), tr("Поиск настроек", "Find a setting"), Style::Title, ui.t.text);
        if found.is_empty() {
            ui.text(rect(x, y + 48., w, 36.), tr("Совпадений нет. Попробуйте другое слово.", "No results. Try a different word."), Style::Body, ui.t.muted);
        }
        for (n, hit) in found.into_iter().enumerate() {
            let r = rect(x, y + 52. + n as f32 * 58., w, 54.);
            let t = ui.control(id("settings hit", n), r);
            let (_, icon, name) = sections()[hit.section as usize];
            ui.c.fill(r, 7., if t.hot || t.focused { ui.t.raised } else { ui.t.panel });
            ui.c.icon(rect(x + 12., r.y, 24., r.h), icon, Style::Icon, ui.t.accent_text);
            ui.text(rect(x + 52., r.y, w - 271., r.h), hit.label, Style::Strong, ui.t.text);
            ui.c.text(rect(r.right() - 196., r.y, 154., r.h), name, Style::Body, ui.t.muted, Align::Right);
            ui.c.icon(rect(r.right() - 32., r.y, 18., r.h), '\u{e76c}', Style::IconSmall, ui.t.muted);
            if t.clicked || (n == 0 && ui.enabled && ui.i.key(VK_RETURN) && !ui.has_key_focus()) {
                self.reveal(hit);
                ui.s.again = true;
                break;
            }
        }
        ui.end_scroll();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lookup_in_either_language_can_reveal_advanced_settings() {
        assert!(matches("H.264").iter().any(|r| r.section == Section::Video && r.advanced));
        assert_eq!(matches("громкость сигнал")[0].section, Section::General);
        assert_eq!(matches("папка записи")[0].section, Section::Files);
        assert_eq!(matches("  мышь  ")[0].section, Section::Video);
        assert_eq!(matches("scroll_no_result").len(), 0);
    }
}
