//! Optional native "Save as" for one-shot exports. Always produce a new
//! file, including if something else wrote the chosen name after Show().
use crate::window::Waker;
use replay_core::{config::ShotFormat, files, tr};
use std::path::{Path, PathBuf};
use windows::{
    Win32::{
        Foundation::ERROR_CANCELLED,
        System::Com::*,
        UI::Shell::{Common::COMDLG_FILTERSPEC, *},
    },
    core::{HRESULT, HSTRING, PCWSTR},
};

#[derive(Clone, Copy)]
pub(crate) enum Format {
    Image(ShotFormat),
    Project,
    Render(&'static str),
}

impl Format {
    fn extension(self) -> &'static str {
        match self {
            Self::Image(ShotFormat::Png) => "png",
            Self::Image(ShotFormat::Jpg) => "jpg",
            Self::Project => "replay.json",
            Self::Render(ext) => ext,
        }
    }
    fn filters(self) -> Vec<(String, String)> {
        match self {
            Self::Image(_) => vec![("PNG".into(), "*.png".into()), ("JPEG".into(), "*.jpg;*.jpeg".into())],
            Self::Project => vec![(tr("Проект RePlay", "RePlay project").into(), "*.replay.json".into())],
            Self::Render(ext) => vec![(ext.to_uppercase(), format!("*.{ext}"))],
        }
    }
    fn filter(self) -> u32 {
        if matches!(self, Self::Image(ShotFormat::Jpg)) { 2 } else { 1 }
    }

    fn validate(self, mut path: PathBuf, filter: u32) -> Result<PathBuf, String> {
        let invalid = || tr("Проверьте имя и расширение файла.", "Check the file name and extension.").to_owned();
        let name = path.file_name().ok_or_else(invalid)?.to_string_lossy().to_ascii_lowercase();
        if name.contains(':') || name.contains('\0') || name.ends_with([' ', '.']) || name.is_empty() {
            return Err(invalid());
        }
        let ext = if matches!(self, Self::Image(_)) && filter == 2 {
            "jpg"
        } else if matches!(self, Self::Image(_)) {
            "png"
        } else {
            self.extension()
        };
        if path.extension().is_none() {
            path.set_extension(ext);
        } else if matches!(self, Self::Project) && name.ends_with(".replay") {
            path = path.with_file_name(format!("{}.json", path.file_name().unwrap().to_string_lossy()));
        } else if !(match self {
            Self::Image(_) => image_type(&path).is_some(),
            _ => name.ends_with(&format!(".{ext}")) && name.len() > ext.len() + 1,
        }) {
            return Err(invalid());
        }
        if path.try_exists().map_err(|e| e.to_string())? {
            return Err(tr("Файл уже существует. Укажите другое имя для копии.", "File already exists. Choose a different name for the copy.").into());
        }
        Ok(path)
    }
}

pub(crate) fn image_type(path: &Path) -> Option<ShotFormat> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => Some(ShotFormat::Png),
        "jpg" | "jpeg" => Some(ShotFormat::Jpg),
        _ => None,
    }
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

fn dialog(folder: &Path, name: &str, format: Format) -> windows::core::Result<IFileSaveDialog> {
    unsafe {
        let d: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
        d.SetOptions(
            (d.GetOptions()? & !FOS_OVERWRITEPROMPT)
                | FOS_FORCEFILESYSTEM
                | FOS_PATHMUSTEXIST
                | FOS_NOCHANGEDIR
                | FOS_NOTESTFILECREATE
                | FOS_DONTADDTORECENT
                | FOS_STRICTFILETYPES,
        )?;
        d.SetTitle(&HSTRING::from(tr("Сохранить новую копию", "Save a new copy")))?;
        let entries: Vec<(HSTRING, HSTRING)> = format.filters().into_iter().map(|(n, w)| (n.into(), w.into())).collect();
        let filters = entries.iter().map(|n| COMDLG_FILTERSPEC { pszName: PCWSTR(n.0.as_ptr()), pszSpec: PCWSTR(n.1.as_ptr()) }).collect::<Vec<_>>();
        d.SetFileTypes(&filters)?;
        d.SetFileTypeIndex(format.filter())?;
        d.SetDefaultExtension(&HSTRING::from(format.extension()))?;
        if let Some(existing) = folder.ancestors().find(|p| p.is_dir())
            && let Ok(dir) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(existing), None)
        {
            let _ = d.SetFolder(&dir);
        }
        let suggested = files::free(folder, &files::clean(name), format.extension());
        let file = suggested.file_name().unwrap_or_default().to_string_lossy();
        let keep = file.strip_suffix(&format!(".{}", format.extension())).unwrap_or(&file);
        d.SetFileName(&HSTRING::from(keep))?;
        Ok(d)
    }
}

/// Must run on an STA worker. Cancellation is not an error.
pub(crate) fn choose(owner: Waker, folder: &Path, name: &str, format: Format) -> Result<Option<PathBuf>, String> {
    let select = || -> windows::core::Result<(PathBuf, u32)> {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
            let _apartment = Apartment;
            let d = dialog(folder, name, format)?;
            d.Show(Some(owner.handle()))?;
            let item = d.GetResult()?;
            let value = item.GetDisplayName(SIGDN_FILESYSPATH)?;
            let path = value.to_string().map(PathBuf::from);
            CoTaskMemFree(Some(value.0 as _));
            Ok((path?, d.GetFileTypeIndex()?))
        }
    };
    match select() {
        Ok((path, filter)) => format.validate(path, filter).map(Some),
        Err(e) if e.code() == HRESULT::from_win32(ERROR_CANCELLED.0) => Ok(None),
        Err(e) => Err(e.message()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_save_filters_use_real_extensions_and_leave_existing_files_untouched() {
        let root = std::env::temp_dir().join(format!("replay-choose-{}-{}", std::process::id(), files::unix_ms()));
        std::fs::create_dir(&root).unwrap();
        let original = root.join("Заказ.PNG");
        std::fs::write(&original, b"unchanged").unwrap();
        let image = Format::Image(ShotFormat::Png);
        for name in ["Заказ.PNG", "bad.exe", "one:stream.png", "x. "] {
            assert!(image.validate(root.join(name), 1).is_err());
        }
        assert_eq!(image.validate(root.join("кадр"), 2).unwrap(), root.join("кадр.jpg"));
        assert_eq!(image_type(&image.validate(root.join("кадр.JPEG"), 1).unwrap()), Some(ShotFormat::Jpg));
        assert!(Format::Render("mp4").validate(root.join("file.mkv"), 1).is_err());
        assert!(Format::Project.validate(root.join("config.json"), 1).is_err());
        for name in ["Копия", "Копия.replay", "Копия.replay.json"] {
            assert_eq!(Format::Project.validate(root.join(name), 1).unwrap(), root.join("Копия.replay.json"));
        }
        std::thread::spawn({
            let root = root.clone();
            move || unsafe {
                CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
                let _apartment = Apartment;
                for f in [image, Format::Image(ShotFormat::Jpg), Format::Project, Format::Render("gif")] {
                    let d = dialog(&root, "Файл", f).unwrap();
                    assert_eq!(d.GetFileTypeIndex().unwrap(), f.filter());
                    let flags = d.GetOptions().unwrap();
                    assert!(flags.contains(FOS_NOTESTFILECREATE));
                    assert!(!flags.contains(FOS_OVERWRITEPROMPT));
                }
            }
        })
        .join()
        .unwrap();
        assert_eq!(root.read_dir().unwrap().count(), 1);
        assert_eq!(std::fs::read(&original).unwrap(), b"unchanged");
        std::fs::remove_file(original).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
}
