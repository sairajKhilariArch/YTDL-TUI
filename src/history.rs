//! Download history: one record per finished queue job, kept on disk so it
//! survives restarts. Records are metadata only — removing one never touches
//! the downloaded file.

use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Keeps the file small; the oldest records fall off the end.
const LIMIT: usize = 500;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Entry {
    pub title: String,
    pub url: String,
    /// Folder the job wrote into.
    pub dir: String,
    /// Output template the job used, so a re-download repeats it.
    pub template: String,
    pub format: String,
    pub bitrate: String,
    /// Merge container the job used; empty on records written before it was
    /// stored, which fall back to the template's extension.
    #[serde(default)]
    pub container: String,
    /// Audio format when the job extracted audio, empty for a video download.
    #[serde(default)]
    pub audio_format: String,
    pub extras: usize,
    /// True when the job produced a file.
    pub ok: bool,
    /// The written file, when there is one.
    pub path: String,
    /// Why it failed, when it did.
    pub error: String,
    /// Unix seconds.
    pub when: u64,
}

impl Entry {
    /// Everything the filtered list looks at.
    pub fn matches(&self, needle: &str) -> bool {
        if needle.is_empty() {
            return true;
        }
        let needle = needle.to_lowercase();
        self.title.to_lowercase().contains(&needle)
            || self.path.to_lowercase().contains(&needle)
            || self.dir.to_lowercase().contains(&needle)
            || self.url.to_lowercase().contains(&needle)
    }

    /// Whether the record still has its file on disk.
    pub fn file_exists(&self) -> bool {
        !self.path.is_empty() && PathBuf::from(&self.path).is_file()
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

pub fn new_entry(
    title: String,
    url: String,
    dir: String,
    template: String,
    format: String,
    bitrate: String,
    container: String,
    audio_format: String,
    extras: usize,
    ok: bool,
    path: String,
    error: String,
) -> Entry {
    Entry {
        title,
        url,
        dir,
        template,
        format,
        bitrate,
        container,
        audio_format,
        extras,
        ok,
        path,
        error,
        when: now(),
    }
}

/// `~/.local/share/ytdl-tui/history.json` on Linux, the roaming profile on
/// Windows, the XDG variable when it is set.
/// The other modules keep their own JSON files in the same folder.
pub(crate) fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_DATA_HOME") {
        return PathBuf::from(dir).join("ytdl-tui");
    }
    if cfg!(windows) {
        if let Some(dir) = std::env::var_os("APPDATA") {
            return PathBuf::from(dir).join("YTDL-TUI");
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("ytdl-tui");
    }
    PathBuf::from(".")
}

pub fn path() -> PathBuf {
    data_dir().join("history.json")
}

pub fn load() -> Vec<Entry> {
    let Ok(text) = fs::read_to_string(path()) else {
        return Vec::new();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

pub fn save(entries: &[Entry]) {
    let file = path();
    if let Some(parent) = file.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let start = entries.len().saturating_sub(LIMIT);
    if let Ok(text) = serde_json::to_string_pretty(&entries[start..]) {
        let _ = fs::write(&file, text);
    }
}

/// "just now", "42m ago", "3h ago", "6d ago".
pub fn ago(when: u64) -> String {
    let diff = now().saturating_sub(when);
    match diff {
        0..=59 => "just now".to_string(),
        60..=3599 => format!("{}m ago", diff / 60),
        3600..=86399 => format!("{}h ago", diff / 3600),
        _ => format!("{}d ago", diff / 86400),
    }
}

/// Opens a folder in the desktop's file manager; the result is returned so the
/// UI can say whether it worked.
pub fn open_folder(dir: &str) -> Result<(), String> {
    if dir.is_empty() {
        return Err("no folder recorded".to_string());
    }
    let opener = if cfg!(target_os = "windows") {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    match std::process::Command::new(opener)
        .arg(dir)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        Ok(_) => Ok(()),
        Err(error) => Err(format!("could not run {}: {}", opener, error)),
    }
}
