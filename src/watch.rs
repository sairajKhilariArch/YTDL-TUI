//! Favourite channels and playlists. Each feed remembers which upload ids it
//! has already reported, so a check lists only what appeared since, and keeps
//! those until they are downloaded or dismissed. Nothing is downloaded without
//! being asked for.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::history;

/// Ids remembered per feed; older ones fall off so the file stays small.
const SEEN_LIMIT: usize = 5000;
/// Uploads kept per feed until they are downloaded or dismissed.
const PENDING_LIMIT: usize = 100;

/// One upload found by a check.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct NewVideo {
    pub id: String,
    pub title: String,
    pub url: String,
    /// Unix seconds the check found it.
    pub found: u64,
    /// Tick box in the new-videos view; not stored.
    #[serde(skip)]
    pub selected: bool,
}

/// A channel or playlist being watched.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Feed {
    pub name: String,
    pub url: String,
    /// "Channel", "Playlist" or "Feed", worked out from the link.
    pub kind: String,
    /// Upload ids already reported by a check.
    pub seen: Vec<String>,
    /// Uploads found since, newest first.
    pub pending: Vec<NewVideo>,
    /// Unix seconds of the last check; 0 means it has never run.
    pub last_check: u64,
    pub last_error: String,
}

/// One entry as yt-dlp lists it.
pub struct Item {
    pub id: String,
    pub title: String,
    pub url: String,
}

impl Feed {
    /// Records every listed upload and returns how many were new. Only new
    /// ones become pending; the rest were reported by an earlier check.
    pub fn absorb(&mut self, items: Vec<Item>) -> usize {
        let mut found = 0;
        for item in items {
            if self.seen.iter().any(|seen| *seen == item.id) {
                continue;
            }
            self.seen.push(item.id.clone());
            self.pending.insert(
                0,
                NewVideo {
                    id: item.id,
                    title: item.title,
                    url: item.url,
                    found: now(),
                    selected: true,
                },
            );
            found += 1;
        }
        if self.pending.len() > PENDING_LIMIT {
            self.pending.truncate(PENDING_LIMIT);
        }
        if self.seen.len() > SEEN_LIMIT {
            let drop = self.seen.len() - SEEN_LIMIT;
            self.seen.drain(0..drop);
        }
        found
    }
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

pub fn path() -> PathBuf {
    history::data_dir().join("feeds.json")
}

pub fn load() -> Vec<Feed> {
    let Ok(text) = fs::read_to_string(path()) else {
        return Vec::new();
    };
    let mut feeds: Vec<Feed> = serde_json::from_str(&text).unwrap_or_default();
    // Pending uploads start ticked after a restart, like fetched videos do.
    for feed in feeds.iter_mut() {
        for video in feed.pending.iter_mut() {
            video.selected = true;
        }
    }
    feeds
}

pub fn save(feeds: &[Feed]) {
    let file = path();
    if let Some(parent) = file.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string_pretty(feeds) {
        let _ = fs::write(&file, text);
    }
}

/// A readable name for a feed: the last piece of the link, without the @.
pub fn name_of(url: &str) -> String {
    let trimmed = url.trim().trim_end_matches('/');
    let tail = trimmed.rsplit('/').next().unwrap_or(trimmed);
    let name = tail
        .split(['?', '&'])
        .next()
        .unwrap_or(tail)
        .trim_start_matches('@');
    if name.is_empty() {
        url.trim().to_string()
    } else {
        name.to_string()
    }
}

/// What kind of feed a link points at, for the list.
pub fn kind_of(url: &str) -> &'static str {
    if url.contains("list=") || url.contains("/playlist") || url.contains("/sets/") {
        "Playlist"
    } else if url.contains("/@")
        || url.contains("/channel/")
        || url.contains("/c/")
        || url.contains("/user/")
    {
        "Channel"
    } else {
        "Feed"
    }
}

/// Asks yt-dlp for the uploads a channel or playlist currently lists, newest
/// first. Only metadata is fetched, never a video.
pub fn list_items(url: &str, ytdlp: &Path, cookies: usize) -> Result<Vec<Item>, String> {
    let output = Command::new(ytdlp)
        .args(["-j", "--flat-playlist", "--playlist-end", "20", "--no-warnings"])
        .args(crate::yt_dlp_extras(cookies))
        .arg(url)
        .output()
        .map_err(|error| format!("could not run yt-dlp: {}", error))?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut items = Vec::new();
    for line in stdout.lines() {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let id = value
            .get("id")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string();
        if id.is_empty() {
            continue;
        }
        let title = value
            .get("title")
            .and_then(|value| value.as_str())
            .unwrap_or("Untitled")
            .to_string();
        let url = value
            .get("webpage_url")
            .and_then(|value| value.as_str())
            .map(str::to_string)
            .or_else(|| {
                value
                    .get("url")
                    .and_then(|value| value.as_str())
                    .filter(|url| url.starts_with("http"))
                    .map(str::to_string)
            })
            .unwrap_or_else(|| format!("https://www.youtube.com/watch?v={}", id));
        items.push(Item { id, title, url });
    }

    if items.is_empty() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let reason = stderr
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .map(|line| line.trim().to_string())
            .unwrap_or_else(|| "yt-dlp listed nothing for this link".to_string());
        return Err(reason);
    }

    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str) -> Item {
        Item {
            id: id.to_string(),
            title: format!("Video {}", id),
            url: format!("https://www.youtube.com/watch?v={}", id),
        }
    }

    #[test]
    fn a_check_reports_only_uploads_it_has_not_seen() {
        let mut feed = Feed::default();
        assert_eq!(feed.absorb(vec![item("a"), item("b")]), 2);
        assert_eq!(feed.pending.len(), 2);
        assert_eq!(feed.absorb(vec![item("b"), item("c")]), 1);
        assert_eq!(feed.pending.len(), 3);
        assert_eq!(feed.absorb(vec![item("c")]), 0);
    }

    #[test]
    fn undownloaded_uploads_stay_pending() {
        let mut feed = Feed::default();
        feed.absorb(vec![item("a")]);
        feed.absorb(vec![item("b")]);
        assert!(feed.pending.iter().any(|video| video.id == "a"));
    }

    #[test]
    fn links_are_labelled_by_kind_and_name() {
        assert_eq!(kind_of("https://www.youtube.com/@sairaj"), "Channel");
        assert_eq!(kind_of("https://www.youtube.com/playlist?list=PL1"), "Playlist");
        assert_eq!(name_of("https://www.youtube.com/@sairaj/videos"), "videos");
        assert_eq!(name_of("https://www.youtube.com/playlist?list=PL1"), "playlist");
    }
}
