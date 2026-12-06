//! Download statistics: the numbers on yt-dlp's `[download]` progress line,
//! decoded so the queue can show speed, transferred size and time left, plus
//! the totals kept between runs.

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::history;

/// What one progress line says about a running download.
#[derive(Clone, Copy, Debug, Default)]
pub struct Progress {
    pub percent: f64,
    /// Bytes written so far, worked out from the percentage when yt-dlp does
    /// not print it directly.
    pub downloaded: u64,
    pub total: Option<u64>,
    /// Bytes per second, when yt-dlp reports a speed.
    pub speed: Option<f64>,
    /// Seconds left, when yt-dlp reports an ETA.
    pub eta: Option<u64>,
}

impl Progress {
    /// Whether a download is actually in flight.
    pub fn active(&self) -> bool {
        self.percent > 0.0 && self.percent < 100.0
    }
}

/// Totals that outlive a run, bumped once per finished job.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Lifetime {
    pub downloads: u64,
    pub failed: u64,
    pub bytes: u64,
    /// Unix seconds of the first recorded job; 0 on a fresh file.
    pub since: u64,
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

pub fn path() -> PathBuf {
    history::data_dir().join("stats.json")
}

pub fn load_lifetime() -> Lifetime {
    let Ok(text) = fs::read_to_string(path()) else {
        return Lifetime {
            since: now(),
            ..Lifetime::default()
        };
    };
    let mut lifetime: Lifetime = serde_json::from_str(&text).unwrap_or_default();
    if lifetime.since == 0 {
        lifetime.since = now();
    }
    lifetime
}

pub fn save_lifetime(lifetime: &Lifetime) {
    let file = path();
    if let Some(parent) = file.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string_pretty(lifetime) {
        let _ = fs::write(&file, text);
    }
}

/// Decodes a line such as
/// `[download]  42.3% of  123.45MiB at    1.23MiB/s ETA 00:42`.
pub fn parse_progress(line: &str) -> Option<Progress> {
    let rest = line.trim().strip_prefix("[download]")?.trim();
    let percent_at = rest.find('%')?;
    let percent: f64 = rest[..percent_at].trim().parse().ok()?;
    let tail = &rest[percent_at + 1..];

    let mut progress = Progress {
        percent,
        ..Progress::default()
    };

    if let Some(at) = tail.find("of ") {
        let after = &tail[at + 3..];
        if let Some(token) = after.split_whitespace().next() {
            progress.total = parse_size(token);
        }
        if let Some(total) = progress.total {
            progress.downloaded = ((total as f64) * percent / 100.0).round() as u64;
        }
    }

    if let Some(at) = tail.find(" at ") {
        let after = &tail[at + 4..];
        progress.speed = after.split_whitespace().next().and_then(parse_speed);
    }

    if let Some(at) = tail.find("ETA ") {
        progress.eta = parse_eta(&tail[at + 4..]);
    }

    Some(progress)
}

/// Stores a decoded line on the job's progress slot.
pub fn record(progress: &Arc<Mutex<Progress>>, line: &str) {
    if let Some(parsed) = parse_progress(line) {
        if let Ok(mut slot) = progress.lock() {
            *slot = parsed;
        }
    }
}

/// `1.23MiB` and friends, with or without the `~` that marks an estimate.
fn parse_size(token: &str) -> Option<u64> {
    let token = token
        .trim()
        .trim_start_matches('~')
        .trim_end_matches("/s");
    let end = token
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(token.len());
    let (number, unit) = token.split_at(end);
    let value: f64 = number.parse().ok()?;
    let factor = match unit.trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1.0,
        "k" | "kb" => 1_000.0,
        "kib" => 1_024.0,
        "m" | "mb" => 1_000_000.0,
        "mib" => 1_048_576.0,
        "g" | "gb" => 1_000_000_000.0,
        "gib" => 1_073_741_824.0,
        "t" | "tb" => 1_000_000_000_000.0,
        "tib" => 1_099_511_627_776.0,
        _ => return None,
    };
    Some((value * factor).round() as u64)
}

fn parse_speed(token: &str) -> Option<f64> {
    parse_size(token).map(|bytes| bytes as f64)
}

/// `00:42`, `01:02:03`, or nothing when yt-dlp says "Unknown".
fn parse_eta(text: &str) -> Option<u64> {
    let token = text.split_whitespace().next()?;
    let mut total = 0u64;
    let mut parts = 0usize;
    for part in token.split(':') {
        let value: u64 = part.parse().ok()?;
        total = total * 60 + value;
        parts += 1;
    }
    (parts > 0).then_some(total)
}

/// `512 B`, `12.3 MB`, `1.2 GB`.
pub fn size_text(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{} {}", bytes, UNITS[unit])
    } else {
        format!("{:.1} {}", value, UNITS[unit])
    }
}

pub fn speed_text(bytes_per_second: f64) -> String {
    format!("{}/s", size_text(bytes_per_second.max(0.0) as u64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_progress_line_gives_percent_size_speed_and_eta() {
        let progress =
            parse_progress("[download]  42.3% of  123.45MiB at    1.23MiB/s ETA 00:42").unwrap();
        assert!((progress.percent - 42.3).abs() < 0.001);
        assert_eq!(progress.total, Some(129_446_707));
        assert_eq!(progress.eta, Some(42));
        let speed = progress.speed.unwrap();
        assert!((speed - 1_289_748.0).abs() < 1000.0, "speed was {}", speed);
        assert!(progress.downloaded > 50_000_000);
        assert!(progress.active());
    }

    #[test]
    fn an_unknown_speed_and_eta_stay_unknown() {
        let progress =
            parse_progress("[download]  10.0% of   10.00MiB at  Unknown speed ETA Unknown").unwrap();
        assert_eq!(progress.speed, None);
        assert_eq!(progress.eta, None);
        assert_eq!(progress.total, Some(10_485_760));
    }

    #[test]
    fn a_finished_line_reports_the_total() {
        let progress = parse_progress("[download] 100% of 10.00MiB in 00:12").unwrap();
        assert_eq!(progress.percent, 100.0);
        assert_eq!(progress.downloaded, 10_485_760);
        assert!(!progress.active());
    }

    #[test]
    fn other_lines_are_not_progress() {
        assert!(parse_progress("[download] Destination: video.mp4").is_none());
        assert!(parse_progress("[youtube] abc: Downloading webpage").is_none());
    }

    #[test]
    fn sizes_use_the_binary_units_yt_dlp_prints() {
        assert_eq!(size_text(512), "512 B");
        assert_eq!(size_text(1024), "1.0 KB");
        assert_eq!(parse_size("1.50GiB"), Some(1_610_612_736));
    }

    #[test]
    fn an_eta_may_have_hours() {
        assert_eq!(parse_eta("01:02:03 rest"), Some(3_723));
    }
}
