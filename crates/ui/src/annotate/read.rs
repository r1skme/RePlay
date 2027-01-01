//! Offline text recognition and QR processing. OCR is resolved only on demand.
//! A decoded value is always treated as plain text, including URLs and file paths.
use super::*;
use windows::{
    Globalization::Language,
    Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap},
    Media::Ocr::OcrEngine,
    Storage::Streams::DataWriter,
};

#[derive(Debug)]
pub(super) struct Reading {
    pub text: String,
    pub languages: Vec<(String, String)>,
    pub tag: String,
}

pub(super) fn ocr(shot: &Shot, tag: &str) -> Result<Reading, String> {
    replay_engine::keep_com();
    let missing = || {
        tr(
            "Windows не предоставила распознавание. Проверьте языковой пакет OCR в параметрах Windows.",
            "Windows OCR is unavailable. Check your installed language features in Windows Settings.",
        )
        .to_string()
    };
    let languages = OcrEngine::AvailableRecognizerLanguages().map_err(|_| missing())?;
    let mut options = Vec::new();
    for lang in languages {
        if let (Ok(t), Ok(n)) = (lang.LanguageTag(), lang.NativeName()) {
            options.push((t.to_string(), n.to_string()));
        }
    }
    let first = options.first().ok_or_else(missing)?;
    let make = |tag: &str| Language::CreateLanguage(&tag.into()).and_then(|l| OcrEngine::TryCreateFromLanguage(&l));
    let engine = if tag.is_empty() {
        let want = if i18n::is_russian() { "ru" } else { "en" };
        options
            .iter()
            .find(|(t, _)| t.starts_with(want))
            .and_then(|(t, _)| make(t).ok())
            .or_else(|| OcrEngine::TryCreateFromUserProfileLanguages().ok())
            .or_else(|| make(&first.0).ok())
            .ok_or_else(missing)?
    } else {
        make(tag).map_err(|_| missing())?
    };
    let limit = OcrEngine::MaxImageDimension().map_err(|_| missing())?;
    if shot.width.max(shot.height) > limit || shot.width.min(shot.height) < 8 {
        return Err(format!("{} 8–{} px", tr("Обрежьте снимок. Размер стороны", "Crop the image. Supported side length"), limit));
    }
    let read = || -> windows::core::Result<Reading> {
        let writer = DataWriter::new()?;
        writer.WriteBytes(&shot.pixels)?;
        let bitmap = SoftwareBitmap::CreateCopyFromBuffer(&writer.DetachBuffer()?, BitmapPixelFormat::Bgra8, shot.width as i32, shot.height as i32)?;
        let result = engine.RecognizeAsync(&bitmap)?.join()?;
        let lines = result.Lines()?.into_iter().filter_map(|l| l.Text().ok()).map(|s| s.to_string()).collect::<Vec<_>>();
        Ok(Reading { text: lines.join("\r\n"), languages: options, tag: engine.RecognizerLanguage()?.LanguageTag()?.to_string() })
    };
    read().map_err(|e| format!("{} ({:#x})", tr("Не удалось распознать текст", "Could not recognize text"), e.code().0))
}

pub(super) fn generate(text: &str) -> Result<Shot, String> {
    use qrcodegen::{QrCode, QrCodeEcc};
    if text.trim().is_empty() {
        return Err(tr("Введите текст или адрес", "Enter text or a URL").into());
    }
    let code =
        QrCode::encode_text(text, QrCodeEcc::Medium).map_err(|_| tr("Текст слишком длинный для QR-кода", "Text is too long for a QR code").to_owned())?;
    let modules = code.size() + 8;
    let unit = (650 / modules).max(4);
    let size = modules * unit;
    let mut pixels = vec![255; size as usize * size as usize * 4];
    for y in 4..modules - 4 {
        for x in 4..modules - 4 {
            if !code.get_module(x - 4, y - 4) {
                continue;
            }
            for line in y * unit..(y + 1) * unit {
                let start = ((line * size + x * unit) * 4) as usize;
                for p in pixels[start..start + unit as usize * 4].chunks_exact_mut(4) {
                    p[..3].fill(0);
                }
            }
        }
    }
    Ok(Shot { width: size as u32, height: size as u32, pixels })
}

pub(super) fn qr(shot: &Shot) -> Result<Reading, String> {
    // Bound working memory and detection work even on 16K inputs.
    let step = shot.width.max(shot.height).div_ceil(4096) as usize;
    let (w, h) = (shot.width as usize, shot.height as usize);
    if w / step < 21 || h / step < 21 {
        return Err(tr("Слишком маленький снимок", "Image too small").into());
    }
    let mut image = rqrr::PreparedImage::prepare_from_greyscale(w / step, h / step, |x, y| {
        let i = (y * w + x) * step * 4;
        let p = &shot.pixels[i..i + 3];
        ((p[0] as u32 * 29 + p[1] as u32 * 150 + p[2] as u32 * 77) >> 8) as u8
    });
    let mut codes = Vec::new();
    for grid in image.detect_grids().iter().take(32) {
        if let Ok((_, value)) = grid.decode()
            && !codes.contains(&value)
        {
            codes.push(value);
        }
    }
    Ok(Reading { text: codes.join("\r\n\r\n"), languages: vec![], tag: String::new() })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unicode_and_uri_roundtrip_as_inert_text() {
        for text in ["https://example.org/#no-navigation", "Проверка номер 29 — RePlay", "Zero 0\nLine 2"] {
            let shot = generate(text).unwrap();
            assert_eq!(qr(&shot).unwrap().text, text);
        }
        assert!(generate(&"🟨".repeat(4800)).is_err());
    }

    #[test]
    #[ignore = "Requires a Windows OCR language pack"]
    fn local_windows_engine_reads_a_generated_label() {
        let c = Canvas::new(None, (880, 178), 1.).unwrap();
        c.begin(hex(0xffffff));
        c.text(c.area(), "REPLAY STUDIO 2027", Style::Huge, hex(0x151515), Align::Centre);
        c.end().unwrap();
        let input = Shot { width: 880, height: 178, pixels: c.read().unwrap() };
        let r = ocr(&input, "").unwrap();
        println!("{} available languages, {} selected. {}", r.languages.len(), r.tag, r.text);
        assert!(r.text.contains("2027"));
    }
}
