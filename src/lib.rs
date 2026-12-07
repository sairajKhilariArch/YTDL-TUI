//! The parts of YTDL that are not the terminal itself: the format choices, the
//! download queue, history, preferences, the watch list, statistics and the
//! tool plumbing in [`engine`].
//!
//! The terminal front end (`src/main.rs`) and the Slint GUI (`gui/`) both build
//! on this, so a download behaves the same way whichever one started it.

pub mod engine;
pub mod formats;
pub mod history;
pub mod prefs;
pub mod queue;
pub mod stats;
pub mod watch;
