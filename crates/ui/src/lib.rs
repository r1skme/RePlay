//! The windows of RePlay.

pub mod annotate;
pub mod app;
pub mod canvas;
pub mod clips;
mod destination;
pub mod editor;
pub mod home;
pub mod images;
pub mod inspect;
pub mod library;
pub mod link;
pub mod mini;
mod movie;
pub mod player;
pub mod region;
pub mod scroll;
pub mod settings;
pub mod ui;
pub mod updates;
pub mod window;

/// For work that can wait: lets games and everything else go first.
pub fn gently() {
    use windows::Win32::System::Threading::*;
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
}
