//! A live DXGI recorder already owns the only duplication interface this
//! process may open on its display. A one-shot worker in the *same app*
//! can still acquire a native-resolution SDR/HDR frame without touching
//! the live source or turning on a second compositor capture.
//! The request and BGRA reply only travel over inherited anonymous pipes.
use super::{Shot, receive, select::selected, send, take};
use crate::{capture::Wanted, gpu};
use replay_core::{config::Crop, ipc::Selection, tr};
use std::{
    io::Read,
    path::Path,
    process::{Command, Stdio},
    sync::mpsc,
    time::Duration,
};
use windows::Win32::Graphics::Gdi::HMONITOR;

type Request = (Selection, String, bool, bool);

fn changed() -> String {
    tr("Экран изменился. Выделите область заново.", "Display changed. Select the area again.").into()
}
fn validate(selection: Selection, name: &str) -> Result<HMONITOR, String> {
    let monitor = selected(&selection)?;
    if gpu::info(monitor).is_none_or(|(_, id, _)| id != name) {
        return Err(changed());
    }
    Ok(monitor)
}

pub fn serve() -> Result<(), String> {
    let _pixels = gpu::physical_pixels();
    let (selection, name, crop, cursor): Request = serde_json::from_reader(std::io::stdin().lock().take(2048)).map_err(|e| e.to_string())?;
    let monitor = validate(selection, &name)?;
    let wanted = if crop {
        let mask = Crop { display: selection.size, area: selection.area };
        if !mask.valid_for(selection.size) {
            return Err(changed());
        }
        Wanted::Region(monitor, mask)
    } else {
        if selection.area != (0, 0, selection.size.0, selection.size.1) {
            return Err(changed());
        }
        Wanted::Screen(monitor)
    };
    let frame = take(wanted, cursor).map_err(|e| e.message())?;
    if validate(selection, &name)? != monitor || (frame.width, frame.height) != (selection.area.2, selection.area.3) {
        return Err(changed());
    }
    send(std::io::stdout().lock(), &frame, selection.origin).map_err(|e| e.to_string())
}

pub fn request(exe: &Path, wanted: Wanted, cursor: bool) -> Result<Shot, String> {
    let _pixels = gpu::physical_pixels();
    let monitor = wanted.monitor();
    let (r, name, _) = gpu::info(monitor).ok_or_else(changed)?;
    let size = ((r.right - r.left) as u32, (r.bottom - r.top) as u32);
    let (area, crop) = match wanted {
        Wanted::Window(_) => return Err(changed()),
        Wanted::Screen(_) => ((0, 0, size.0, size.1), false),
        Wanted::Region(_, mask) if mask.valid_for(size) => (mask.area, true),
        Wanted::Region(..) => return Err(changed()),
    };
    let selection = Selection { origin: (r.left, r.top), size, area };
    let io = |e: std::io::Error| e.to_string();
    let mut child = Command::new(exe).arg("--display-frame").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().map_err(io)?;
    let mut transfer = || -> Result<Shot, String> {
        let input = child.stdin.take().ok_or_else(changed)?;
        let output = child.stdout.take().ok_or_else(changed)?;
        serde_json::to_writer(input, &(selection, &name, crop, cursor)).map_err(|e| e.to_string())?;
        let (tx, rx) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("one frame".into())
            .spawn(move || {
                let _ = tx.send(receive(output));
            })
            .map_err(io)?;
        let (shot, origin) = rx.recv_timeout(Duration::from_secs(5)).map_err(|_| tr("Нет ответа от захвата", "Capture timed out").to_owned())?.map_err(io)?;
        if origin != selection.origin || (shot.width, shot.height) != (area.2, area.3) || validate(selection, &name)? != monitor {
            return Err(changed());
        }
        Ok(shot)
    };
    let result = transfer();
    if result.is_err() {
        let _ = child.kill();
    }
    let _ = child.wait();
    result
}
