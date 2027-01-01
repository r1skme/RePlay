//! What RePlay knows without asking Windows for pictures or sound: settings, timing, the replay buffer, texts.

pub mod config;
pub mod files;
pub mod guide;
pub mod i18n;
pub mod ipc;
pub mod log;
pub mod moment;
pub mod pacer;
pub mod paths;
pub mod ring;

/// Times are 100 ns units of the Windows performance counter.
pub const SECOND: i64 = 10_000_000;

pub use i18n::tr;

/// Keep the patch number for fixes, omit a trailing zero in the Windows UI.
pub fn version() -> &'static str {
    let version = env!("CARGO_PKG_VERSION");
    version.strip_suffix(".0").unwrap_or(version)
}
