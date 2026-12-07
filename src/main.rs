use std::fs::File;
use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

mod formats;
mod history;
mod prefs;
mod queue;
mod stats;
mod watch;

/// Resolved location of the yt-dlp executable (local file, next to the app, or
/// on PATH). Every call goes through this so downloads work no matter which
/// folder the TUI was started from.
static YTDLP_PATH: OnceLock<PathBuf> = OnceLock::new();

/// Resolved FFmpeg location. Filled by the startup check, which may install
/// a managed copy before anything asks for it.
static FFMPEG_PATH: OnceLock<Option<PathBuf>> = OnceLock::new();

fn ytdlp_binary_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "yt-dlp.exe"
    } else {
        "yt-dlp"
    }
}

fn ffmpeg_binary() -> &'static str {
    if cfg!(target_os = "windows") {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    }
}

fn ffprobe_binary() -> &'static str {
    if cfg!(target_os = "windows") {
        "ffprobe.exe"
    } else {
        "ffprobe"
    }
}

fn executable_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.to_path_buf()))
}

/// Android links against bionic instead of glibc, so the Linux builds this app
/// downloads do not run there. Inside Termux the dependencies come from `pkg`
/// instead, which needs no password.
fn on_android() -> bool {
    cfg!(target_os = "android")
}

/// Installs Termux packages. What came out is checked by the caller, so the
/// exit status is all this reports.
fn pkg_install(packages: &[&str]) -> bool {
    eprintln!(
        "Installing {} with pkg, this can take a while.",
        packages.join(" ")
    );
    let mut command = Command::new("pkg");
    command.args(["install", "-y"]);
    for package in packages {
        command.arg(package);
    }
    command
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn runs(path: &Path) -> bool {
    Command::new(path)
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn find_in_path(binary: &str) -> Option<PathBuf> {
    let file = if cfg!(target_os = "windows") {
        format!("{}.exe", binary)
    } else {
        binary.to_string()
    };
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|dir| dir.join(&file))
            .find(|candidate| candidate.is_file())
    })
}

/// FFmpeg merges video with audio, converts to MP3 and embeds thumbnails,
/// subtitles and chapters.
fn ffmpeg_location() -> Option<PathBuf> {
    FFMPEG_PATH.get_or_init(find_ffmpeg).clone()
}

/// Where FFmpeg is looked for: next to the app, in a `bin` folder beside it,
/// then on PATH. A copy beside the app needs `--ffmpeg-location`, because
/// yt-dlp only searches PATH by itself.
fn find_ffmpeg() -> Option<PathBuf> {
    let name = ffmpeg_binary();
    if let Some(dir) = executable_dir() {
        for candidate in [dir.join(name), dir.join("bin").join(name)] {
            if candidate.is_file() && provides_ffmpeg(&candidate) {
                return Some(candidate);
            }
        }
    }
    provides_ffmpeg(Path::new(name)).then(|| PathBuf::from(name))
}

/// Whether this ffmpeg build actually starts.
fn provides_ffmpeg(path: &Path) -> bool {
    Command::new(path)
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

/// YouTube needs a JavaScript runtime to solve its player challenges; without
/// one yt-dlp warns about missing formats. Deno is preferred, node and bun
/// also work.
fn js_runtime() -> Option<(&'static str, PathBuf)> {
    ["deno", "node", "bun"]
        .iter()
        .find_map(|name| find_in_path(name).map(|path| (*name, path)))
}

/// Older yt-dlp builds reject `--js-runtimes`, which would fail the whole
/// call, so the binary in use is asked first.
fn ytdlp_supports_js_runtimes() -> bool {
    static SUPPORTED: OnceLock<bool> = OnceLock::new();
    *SUPPORTED.get_or_init(|| {
        let binary = YTDLP_PATH
            .get()
            .cloned()
            .unwrap_or_else(|| PathBuf::from("yt-dlp"));
        Command::new(binary)
            .arg("--help")
            .output()
            .map(|out| String::from_utf8_lossy(&out.stdout).contains("--js-runtimes"))
            .unwrap_or(false)
    })
}

/// How the user asked yt-dlp to authenticate through the environment: a
/// browser profile (`YTDL_COOKIES_FROM_BROWSER=firefox`) or an exported
/// cookies file (`YTDL_COOKIES=/path/cookies.txt`). Only used when the in-app
/// picker is left on "No cookies".
fn cookie_env_args() -> Option<(&'static str, String)> {
    if let Ok(value) = std::env::var("YTDL_COOKIES_FROM_BROWSER") {
        let value = value.trim().to_string();
        if !value.is_empty() {
            return Some(("--cookies-from-browser", value));
        }
    }
    if let Ok(value) = std::env::var("YTDL_COOKIES") {
        let value = value.trim().to_string();
        if !value.is_empty() && Path::new(&value).is_file() {
            return Some(("--cookies", value));
        }
    }
    None
}

/// The JavaScript runtime flags, resolved once: neither the binary nor the
/// runtime changes while the app runs.
fn js_runtime_args() -> &'static Vec<String> {
    static ARGS: OnceLock<Vec<String>> = OnceLock::new();
    ARGS.get_or_init(|| {
        let mut args: Vec<String> = Vec::new();
        if ytdlp_supports_js_runtimes()
            && let Some((name, path)) = js_runtime() {
                args.push("--js-runtimes".to_string());
                args.push(format!("{}:{}", name, path.display()));
            }
        args
    })
}

/// Flags added to every yt-dlp call so metadata lookups and downloads behave
/// the same way. `choice` indexes `COOKIE_BROWSERS`.
fn yt_dlp_extras(choice: usize) -> Vec<String> {
    let mut args = js_runtime_args().clone();
    if let Some(path) = ffmpeg_location()
        && path.is_absolute() {
            args.push("--ffmpeg-location".to_string());
            args.push(path.display().to_string());
        }
    if let Some(browser) = COOKIE_BROWSERS.get(choice).copied().flatten() {
        args.push("--cookies-from-browser".to_string());
        args.push(browser.to_string());
    } else if let Some((flag, value)) = cookie_env_args() {
        args.push(flag.to_string());
        args.push(value);
    }
    args
}

/// The browser name for the footer chip.
fn cookie_label(choice: usize) -> &'static str {
    COOKIE_BROWSERS
        .get(choice)
        .copied()
        .flatten()
        .unwrap_or("none")
}

/// One line per extra, for the startup output and the session log.
fn yt_dlp_notes(choice: usize) -> Vec<String> {
    let mut notes = Vec::new();
    notes.push(match (js_runtime(), ytdlp_supports_js_runtimes()) {
        (Some((name, path)), true) => format!("JS runtime: {} ({})", name, path.display()),
        (Some(_), false) => "JS runtime: found, but this yt-dlp build cannot use it".to_string(),
        (None, _) => {
            "JS runtime: none found - install deno (YouTube then offers fewer formats)".to_string()
        }
    });
    notes.push(match ffmpeg_location() {
        Some(path) => format!("FFmpeg: {}", path.display()),
        None => "FFmpeg: not found - merging, MP3 and thumbnails need it (winget install Gyan.FFmpeg)".to_string(),
    });
    if let Some(browser) = COOKIE_BROWSERS.get(choice).copied().flatten() {
        notes.push(format!("Cookies: browser {}", browser));
    } else if let Some((flag, value)) = cookie_env_args() {
        let kind = if flag == "--cookies" {
            "file"
        } else {
            "browser"
        };
        notes.push(format!(
            "Cookies: {} {} (from the environment)",
            kind, value
        ));
    } else {
        notes.push("Cookies: none (press c in the app to use a browser's)".to_string());
    }
    notes
}

/// Where the app keeps its own copy of yt-dlp.
fn managed_ytdlp_path() -> PathBuf {
    executable_dir()
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."))
        .join(ytdlp_binary_name())
}

fn is_recent(path: &Path, max_age: Duration) -> bool {
    fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|modified| modified.elapsed().ok())
        .map(|age| age < max_age)
        .unwrap_or(false)
}

/// Fetch the latest release next to the app. Returns the path only when the
/// downloaded file actually runs, so a blocked or broken download never
/// replaces a working copy.
fn download_ytdlp(install_path: &Path) -> Option<PathBuf> {
    let url = if cfg!(target_os = "windows") {
        "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe"
    } else if cfg!(target_os = "macos") {
        "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp_macos"
    } else {
        "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp"
    };

    let mut bytes = Vec::new();
    let response = ureq::get(url).call().ok()?;
    response.into_reader().read_to_end(&mut bytes).ok()?;
    if bytes.is_empty() || bytes.starts_with(b"<") {
        return None;
    }

    if let Some(parent) = install_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    // Staged beside the target and moved into place only once it runs, so a
    // truncated download never replaces a working copy.
    let staged = install_path.with_extension("new");
    File::create(&staged).ok()?.write_all(&bytes).ok()?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&staged, fs::Permissions::from_mode(0o755));
    }

    if !runs(&staged) {
        let _ = fs::remove_file(&staged);
        return None;
    }
    fs::rename(&staged, install_path).ok()?;
    Some(install_path.to_path_buf())
}

/// Android has no glibc, so the published builds cannot run there; Termux's
/// package is the copy to use, installed on the first start when it is missing.
fn android_ytdlp() -> PathBuf {
    if let Some(found) = find_in_path("yt-dlp") {
        return found;
    }
    pkg_install(&["yt-dlp"]);
    find_in_path("yt-dlp").unwrap_or_else(|| PathBuf::from("yt-dlp"))
}

/// YouTube changes often and an outdated yt-dlp fails with HTTP 403, so the app
/// runs its own copy and refreshes it once a day. A system copy on PATH is only
/// used when that copy cannot be obtained.
fn ensure_ytdlp_exists() -> PathBuf {
    if on_android() {
        return android_ytdlp();
    }

    const MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);

    let managed = managed_ytdlp_path();
    let usable = managed.is_file() && runs(&managed);

    if usable && is_recent(&managed, MAX_AGE) {
        return managed;
    }

    if let Some(fresh) = download_ytdlp(&managed) {
        return fresh;
    }

    if usable {
        eprintln!("Could not refresh yt-dlp, using the existing copy.");
        return managed;
    }

    if find_in_path("yt-dlp").is_some() {
        eprintln!("Could not download yt-dlp, using the copy on PATH (it may be outdated).");
        return PathBuf::from("yt-dlp");
    }

    eprintln!("yt-dlp is missing and could not be downloaded. Install it and restart.");
    PathBuf::from("yt-dlp")
}

/// A dependency the app could not provide for itself, with the command that
/// installs it by hand.
struct MissingDep {
    name: &'static str,
    what: &'static str,
    install: &'static str,
}

/// The first of these commands that fits this platform.
fn install_hint(
    android: &'static str,
    windows: &'static str,
    macos: &'static str,
    linux: &'static str,
) -> &'static str {
    if on_android() {
        android
    } else if cfg!(target_os = "windows") {
        windows
    } else if cfg!(target_os = "macos") {
        macos
    } else {
        linux
    }
}

/// Everything still missing after the automatic install attempts.
fn missing_dependencies(ytdlp: &Path) -> Vec<MissingDep> {
    let mut missing = Vec::new();

    if !runs(ytdlp) {
        missing.push(MissingDep {
            name: "yt-dlp",
            what: "reads links, lists videos and downloads them",
            install: install_hint(
                "pkg install yt-dlp",
                "winget install yt-dlp",
                "brew install yt-dlp",
                "sudo apt install yt-dlp   (or: pip install yt-dlp)",
            ),
        });
    }
    if ffmpeg_location().is_none() {
        missing.push(MissingDep {
            name: "FFmpeg",
            what: "merges video with audio, converts to MP3, embeds thumbnails, subtitles and chapters",
            install: install_hint(
                "pkg install ffmpeg",
                "winget install Gyan.FFmpeg",
                "brew install ffmpeg",
                "sudo apt install ffmpeg",
            ),
        });
    }
    if js_runtime().is_none() {
        missing.push(MissingDep {
            name: "JavaScript runtime (optional)",
            what: "solves YouTube's player challenges; without one some formats are unavailable",
            install: install_hint(
                "pkg install nodejs",
                "winget install DenoLand.Deno",
                "brew install deno",
                "curl -fsSL https://deno.land/install.sh | sh",
            ),
        });
    }

    missing
}

/// The FFmpeg archive this platform can use. macOS has no static build the app
/// can rely on, so there it stays a `brew install`.
fn ffmpeg_archive() -> Option<&'static str> {
    if cfg!(target_os = "windows") {
        Some("https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip")
    } else if cfg!(target_os = "linux") {
        Some(
            "https://github.com/BtbN/FFmpeg-Builds/releases/latest/download/ffmpeg-master-latest-linux64-gpl.tar.xz",
        )
    } else {
        None
    }
}

/// Streams a URL into a file, one line per tenth of the download, so a large
/// fetch does not look frozen.
fn download_file(url: &str, into: &Path) -> bool {
    let response = match ureq::get(url).call() {
        Ok(response) => response,
        Err(error) => {
            eprintln!("  download failed: {}", error);
            return false;
        }
    };
    let total = response
        .header("content-length")
        .and_then(|value| value.parse::<u64>().ok());
    let mut reader = response.into_reader();
    let mut file = match File::create(into) {
        Ok(file) => file,
        Err(error) => {
            eprintln!("  could not write {}: {}", into.display(), error);
            return false;
        }
    };

    let mut written = 0u64;
    let mut tenth = 0u64;
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let read = match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) => {
                eprintln!("  download failed: {}", error);
                return false;
            }
        };
        if file.write_all(&chunk[..read]).is_err() {
            eprintln!("  could not write {}", into.display());
            return false;
        }
        written += read as u64;
        if let Some(total) = total {
            let done = written * 10 / total.max(1);
            if done > tenth {
                tenth = done;
                eprintln!("  {}% of {:.0} MB", done * 10, total as f64 / 1_048_576.0);
            }
        }
    }

    file.flush().is_ok() && written > 0
}

/// The first file called `name` under `root`, `depth` folders deep. A folder it
/// cannot read is skipped rather than ending the search.
fn find_file(root: &Path, name: &str, depth: usize) -> Option<PathBuf> {
    let mut pending = vec![(root.to_path_buf(), depth)];
    while let Some((folder, left)) = pending.pop() {
        if left == 0 {
            continue;
        }
        let entries = match fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push((path, left - 1));
            } else if path
                .file_name()
                .is_some_and(|file| file.to_string_lossy().eq_ignore_ascii_case(name))
            {
                return Some(path);
            }
        }
    }
    None
}

/// Unpacks an archive with the `tar` the system already has (bsdtar on Windows
/// 10+ reads zip too), then PowerShell on Windows. What came out is checked by
/// the caller, so the exit status is all this reports.
fn unpack(archive: &Path, into: &Path) -> bool {
    let _ = fs::create_dir_all(into);
    let tar = Command::new("tar")
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(into)
        .status()
        .map(|status| status.success())
        .unwrap_or(false);
    if tar || !cfg!(target_os = "windows") {
        return tar;
    }
    Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command"])
        .arg(format!(
            "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
            archive.display(),
            into.display()
        ))
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

#[cfg(unix)]
fn make_runnable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o755));
}

#[cfg(not(unix))]
fn make_runnable(_path: &Path) {}

/// Ensures FFmpeg is usable, downloading a managed copy next to the app when
/// none is found anywhere. Merging, MP3 conversion and thumbnails need it, so
/// it is fetched rather than left to the reader.
fn ensure_ffmpeg() -> Option<PathBuf> {
    if let Some(known) = FFMPEG_PATH.get() {
        return known.clone();
    }
    if let Some(found) = find_ffmpeg() {
        let _ = FFMPEG_PATH.set(Some(found.clone()));
        return Some(found);
    }

    if on_android() {
        pkg_install(&["ffmpeg"]);
        let found = find_ffmpeg();
        let _ = FFMPEG_PATH.set(found.clone());
        return found;
    }

    let url = ffmpeg_archive()?;
    let dir = executable_dir().or_else(|| std::env::current_dir().ok())?;
    let target = dir.join(ffmpeg_binary());
    let probe = dir.join(ffprobe_binary());

    eprintln!("FFmpeg is missing. Downloading a managed copy, this can take a while.");
    let work = std::env::temp_dir().join(format!("ytdl-tui-ffmpeg-{}", std::process::id()));
    let _ = fs::remove_dir_all(&work);
    let archive = work.join("ffmpeg-archive");

    let unpacked = fs::create_dir_all(&work).is_ok()
        && download_file(url, &archive)
        && unpack(&archive, &work);

    let mut wrote = false;
    if unpacked {
        if let Some(found) = find_file(&work, ffmpeg_binary(), 4) {
            wrote = fs::copy(&found, &target).is_ok();
            if wrote {
                make_runnable(&target);
            }
        }
        if wrote
            && let Some(found) = find_file(&work, ffprobe_binary(), 4)
                && fs::copy(&found, &probe).is_ok() {
                    make_runnable(&probe);
                }
    }
    let _ = fs::remove_dir_all(&work);

    if wrote && provides_ffmpeg(&target) {
        let _ = FFMPEG_PATH.set(Some(target.clone()));
        return Some(target);
    }

    // Only remove a copy this run wrote: a file the reader put there is left
    // alone even when it does not run.
    if wrote {
        let _ = fs::remove_file(&target);
    }
    eprintln!("FFmpeg could not be installed automatically.");
    None
}

fn format_duration(seconds: f64) -> String {
    let total = seconds.max(0.0) as u64;
    let (hours, minutes, secs) = (total / 3600, (total % 3600) / 60, total % 60);
    if hours > 0 {
        format!("{}:{:02}:{:02}", hours, minutes, secs)
    } else {
        format!("{}:{:02}", minutes, secs)
    }
}

/// Most recent error reported by a worker thread, used to explain why a lookup
/// produced nothing instead of leaving the user on an empty screen.
fn last_error(logs: &Arc<Mutex<Vec<String>>>) -> String {
    if let Ok(guard) = logs.lock() {
        for line in guard.iter().rev() {
            if let Some(rest) = line.strip_prefix("ERR: ") {
                return rest.to_string();
            }
        }
    }
    "No videos were found for this input. Check the link and try again.".to_string()
}

use crossterm::{
    event::{
        self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, MouseButton, MouseEvent,
        MouseEventKind,
    },
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use ratatui::{
    Terminal,
    backend::CrosstermBackend,
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, List, ListItem, Paragraph, Wrap},
};
use serde::Deserialize;
use std::{
    fs,
    io::{self, BufRead, BufReader},
    process::{ChildStderr, ChildStdout, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

#[derive(PartialEq, Clone, Copy)]
enum AppState {
    SelectDirectory,
    InputQuery,
    FetchingMetadata,
    SelectVideos,
    SelectFolderStructure,
    InputCustomFolder,
    SelectPrefixOption,
    SelectExtrasOption,
    SelectFormat,
    SelectQuality,
    SelectVideoCodec,
    SelectAudioCodec,
    /// Estimated size of what the chosen format would download.
    Estimate,
    /// The download queue: queued, running and finished jobs.
    Queue,
    /// Download history, reachable with `h`.
    History,
    /// Cookies picker, reachable from any screen with `c`.
    SelectCookies,
    /// Preferences: default folder, preferred format, theme, shortcuts, profiles.
    Prefs,
    /// Keyboard shortcut editor, opened from the preferences screen.
    Shortcuts,
    /// Naming a new download profile.
    ProfileName,
    /// Favourite channels and playlists, and the uploads found since.
    Monitor,
    /// Typing the link of a channel or playlist to watch.
    MonitorInput,
    /// Session and lifetime download statistics.
    Stats,
}

/// Something on screen the user can click.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Action {
    /// A list row, by index in the current list.
    Row(usize),
    Confirm,
    Back,
    Quit,
    SelectAll,
    SelectNone,
    /// The `cookies: …` chip in the footer.
    Cookies,
    /// The `history` chip in the footer.
    History,
    /// The top-bar chips that open the panels.
    Prefs,
    Stats,
    Monitor,
    HistoryOpen,
    HistoryRetry,
    HistoryRetryFailed,
    HistoryFilter,
    HistoryRemove,
    Cancel,
    Retry,
    MoveUp,
    MoveDown,
    MoreWorkers,
    FewerWorkers,
    MonitorCheck,
    MonitorAdd,
    MonitorDownload,
    MonitorView,
}

#[derive(Clone, Debug)]
struct VideoItem {
    title: String,
    uploader: String,
    duration: String,
    url: String,
    selected: bool,
}

#[derive(Deserialize, Debug)]
struct YtDlpJson {
    id: Option<String>,
    title: Option<String>,
    uploader: Option<String>,
    duration: Option<f64>,
    duration_string: Option<String>,
    webpage_url: Option<String>,
    original_url: Option<String>,
    url: Option<String>,
}

struct App {
    state: AppState,

    // Directory Picker
    current_dir: PathBuf,
    dir_entries: Vec<PathBuf>,
    dir_selected_index: usize,

    // Input & Shared Video Selection
    query_input: String,
    fetched_videos: Arc<Mutex<Vec<VideoItem>>>,
    video_selected_index: usize,

    // Folder Structure Options
    folder_structures: Vec<&'static str>,
    folder_structure_index: usize,
    custom_folder_input: String,

    // File Prefix Options
    prefix_options: Vec<&'static str>,
    prefix_option_index: usize,

    // Extras Options (Subtitles & Chapters)
    extras_options: Vec<&'static str>,
    extras_option_index: usize,

    // Format & Quality Options
    format_index: usize,
    quality_index: usize,
    formats: Vec<&'static str>,
    qualities: Vec<&'static str>,
    // Codec choices the current container accepts, and the highlight in each.
    vcodec_options: Vec<usize>,
    acodec_options: Vec<usize>,
    vcodec_index: usize,
    acodec_index: usize,
    /// Size estimates for the selected videos, filled in by a background probe.
    estimates: Arc<Mutex<Vec<Estimate>>>,

    // Progress & Logs
    logs: Arc<Mutex<Vec<String>>>,
    fetch_done: Arc<AtomicBool>,

    // The download queue, and which job is highlighted
    queue: queue::Queue,
    queue_selected: usize,

    // Download history: what was written, the search filter over it, and the
    // jobs already recorded so each one is stored once per final state
    history: Vec<history::Entry>,
    history_selected: usize,
    history_filter: String,
    history_only: usize,
    history_return: AppState,
    history_note: String,
    recorded: Vec<(usize, queue::JobState)>,

    // Dependencies still missing after the automatic install attempts, and
    // whether their panel has been dismissed
    missing_deps: Vec<MissingDep>,
    deps_open: bool,

    // Message shown on the input screen (errors, hints)
    status_message: String,

    // Frame counter used for the loading animation
    tick: u64,

    // Areas recorded while rendering, so mouse clicks can be mapped to actions
    hit_areas: Vec<(Rect, Action)>,
    hovered: Option<Action>,
    should_quit: bool,

    // Which browser to take YouTube cookies from, and where to return to after
    // the picker closes
    cookie_choice: usize,
    cookies_return: AppState,

    // Preferences, saved profiles, watched feeds and lifetime counters
    prefs: prefs::Prefs,
    prefs_selected: usize,
    prefs_note: String,
    profile_name_input: String,
    shortcut_selected: usize,
    capturing_shortcut: bool,
    /// The screen a panel was opened from, so `Esc` returns there.
    panel_return: AppState,
    /// The directory picker is choosing the default folder, not a destination.
    dir_purpose: bool,
    feeds: Vec<watch::Feed>,
    monitor_selected: usize,
    monitor_pending_selected: usize,
    monitor_view: usize,
    monitor_input: String,
    monitor_note: String,
    monitor_checking: Arc<AtomicBool>,
    monitor_result: Arc<Mutex<Option<FeedCheck>>>,
    lifetime: stats::Lifetime,
}

/// What a finished feed check reported, and the link it belongs to.
type FeedCheck = (String, Result<Vec<watch::Item>, String>);

impl App {
    fn new() -> Self {
        let current_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let prefs = prefs::load();
        let queue = queue::new_queue(prefs.workers);
        queue::start_supervisor(
            Arc::clone(&queue),
            YTDLP_PATH
                .get()
                .cloned()
                .unwrap_or_else(|| PathBuf::from("yt-dlp")),
        );
        let mut app = Self {
            state: AppState::SelectDirectory,
            current_dir,
            dir_entries: Vec::new(),
            dir_selected_index: 0,
            query_input: String::new(),
            fetched_videos: Arc::new(Mutex::new(Vec::new())),
            video_selected_index: 0,

            folder_structures: vec![
                "No Subfolder (Flat Destination)",
                "Organize by Playlist Title / Channel Name",
                "Organize by Artist / Uploader Name",
                "Organize by Upload Year",
                "Create Custom Named Subfolder",
            ],
            folder_structure_index: 0,
            custom_folder_input: String::new(),

            prefix_options: vec![
                "None (Title only)",
                "Add Track / Index Number (e.g., 01 - Title)",
                "Add Upload Date (e.g., 20240815_Title)",
            ],
            prefix_option_index: 0,

            extras_options: vec![
                "None (Standard Media Only)",
                "Embed Subtitles (Auto-generated EN)",
                "Embed Video Chapters",
                "Embed Both Subtitles & Chapters",
            ],
            extras_option_index: 0,

            format_index: 0,
            quality_index: 0,
            formats: formats::CONTAINERS.to_vec(),
            qualities: formats::RESOLUTIONS.to_vec(),
            vcodec_options: formats::video_codec_options(0),
            acodec_options: formats::audio_codec_options(0),
            vcodec_index: 0,
            acodec_index: 0,
            estimates: Arc::new(Mutex::new(Vec::new())),

            logs: Arc::new(Mutex::new(Vec::new())),
            fetch_done: Arc::new(AtomicBool::new(false)),
            queue,
            queue_selected: 0,
            history: history::load(),
            history_selected: 0,
            history_filter: String::new(),
            history_only: 0,
            history_return: AppState::SelectDirectory,
            history_note: String::new(),
            recorded: Vec::new(),
            missing_deps: Vec::new(),
            deps_open: false,
            status_message: String::new(),
            tick: 0,
            hit_areas: Vec::new(),
            hovered: None,
            should_quit: false,
            cookie_choice: 0,
            cookies_return: AppState::SelectDirectory,
            prefs,
            prefs_selected: 0,
            prefs_note: String::new(),
            profile_name_input: String::new(),
            shortcut_selected: 0,
            capturing_shortcut: false,
            panel_return: AppState::SelectDirectory,
            dir_purpose: false,
            feeds: watch::load(),
            monitor_selected: 0,
            monitor_pending_selected: 0,
            monitor_view: 0,
            monitor_input: String::new(),
            monitor_note: String::new(),
            monitor_checking: Arc::new(AtomicBool::new(false)),
            monitor_result: Arc::new(Mutex::new(None)),
            lifetime: stats::load_lifetime(),
        };
        app.apply_prefs();
        app.refresh_directory();
        app
    }

    fn refresh_directory(&mut self) {
        self.dir_entries.clear();
        if let Ok(entries) = fs::read_dir(&self.current_dir) {
            for entry in entries.flatten() {
                if let Ok(ft) = entry.file_type()
                    && ft.is_dir() {
                        self.dir_entries.push(entry.path());
                    }
            }
        }
        self.dir_entries.sort();
        self.dir_selected_index = 0;
    }

    fn go_back(&mut self) {
        self.state = match self.state {
            AppState::SelectDirectory => AppState::SelectDirectory,
            AppState::InputQuery => AppState::SelectDirectory,
            AppState::FetchingMetadata => AppState::InputQuery,
            AppState::SelectVideos => AppState::InputQuery,
            AppState::SelectFolderStructure => AppState::SelectVideos,
            AppState::InputCustomFolder => AppState::SelectFolderStructure,
            AppState::SelectPrefixOption => AppState::SelectFolderStructure,
            AppState::SelectExtrasOption => AppState::SelectPrefixOption,
            AppState::SelectFormat => AppState::SelectExtrasOption,
            AppState::SelectQuality => AppState::SelectFormat,
            AppState::SelectVideoCodec => AppState::SelectQuality,
            AppState::SelectAudioCodec => AppState::SelectVideoCodec,
            AppState::Estimate => {
                if formats::is_audio(self.format_index) {
                    AppState::SelectQuality
                } else {
                    AppState::SelectAudioCodec
                }
            }
            AppState::Queue => AppState::SelectQuality,
            AppState::History => self.history_return,
            AppState::SelectCookies => self.cookies_return,
            AppState::Prefs => self.panel_return,
            AppState::Shortcuts | AppState::ProfileName => AppState::Prefs,
            AppState::Monitor => self.panel_return,
            AppState::MonitorInput => AppState::Monitor,
            AppState::Stats => self.panel_return,
        };
    }

    /// The clickable area under a screen position, if there is one.
    fn hit(&self, column: u16, row: u16) -> Option<Action> {
        self.hit_areas
            .iter()
            .rev()
            .find(|(rect, _)| {
                column >= rect.x
                    && column < rect.x + rect.width
                    && row >= rect.y
                    && row < rect.y + rect.height
            })
            .map(|(_, action)| *action)
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // The interface paints the alternate screen and reads its keys from the
    // terminal, so with a pipe or a redirected handle it would draw nowhere and
    // then wait for input that never arrives. Say what is wrong and stop.
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        eprintln!(
            "YTDL-TUI needs a real terminal: it draws a full-screen interface and reads its keys from one."
        );
        eprintln!(
            "Run it directly in Windows Terminal, PowerShell, cmd or another console - not through a pipe or a redirect."
        );
        std::process::exit(1);
    }

    let ytdlp_path = ensure_ytdlp_exists();
    println!("Using yt-dlp: {}", ytdlp_path.display());
    let _ = YTDLP_PATH.set(ytdlp_path.clone());
    ensure_ffmpeg();
    for note in yt_dlp_notes(0) {
        println!("{}", note);
    }
    let missing = missing_dependencies(&ytdlp_path);

    // The alternate screen and raw mode outlive a panic otherwise, leaving the
    // terminal with no echo and no cursor.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen, DisableMouseCapture);
        default_hook(info);
    }));

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let mut app = App::new();
    app.deps_open = !missing.is_empty();
    app.missing_deps = missing;
    let res = run_app(&mut terminal, &mut app);

    disable_raw_mode()?;
    execute!(
        terminal.backend_mut(),
        LeaveAlternateScreen,
        DisableMouseCapture
    )?;
    terminal.show_cursor()?;

    if let Err(err) = res {
        println!("Error: {:?}", err);
    }

    Ok(())
}

fn run_app<B: ratatui::backend::Backend>(
    terminal: &mut Terminal<B>,
    app: &mut App,
) -> io::Result<()> {
    loop {
        record_finished_jobs(app);
        poll_monitor(app);
        terminal.draw(|f| ui(f, app))?;

        if event::poll(Duration::from_millis(100))? {
            let event = event::read()?;

            if let Event::Mouse(mouse) = &event {
                handle_mouse(app, *mouse);
                if app.should_quit {
                    return Ok(());
                }
                continue;
            }
            if let Event::Key(key) = event {
                if key.kind != crossterm::event::KeyEventKind::Press {
                    continue;
                }

                if key.modifiers.contains(event::KeyModifiers::CONTROL)
                    && key.code == KeyCode::Char('c')
                {
                    return Ok(());
                }

                // A missing dependency is more urgent than the screen
                // behind it, so it takes the first key press.
                if app.deps_open {
                    if matches!(
                        key.code,
                        KeyCode::Enter | KeyCode::Esc | KeyCode::Char(' ') | KeyCode::Char('q')
                    ) {
                        app.deps_open = false;
                    }
                    continue;
                }

                // Panels open from any screen except the ones that take
                // typed text, where the letter belongs to the field.
                if key.modifiers.is_empty() && app.shortcuts_allowed()
                    && let KeyCode::Char(c) = key.code
                        && let Some(shortcut) = app.prefs.shortcuts.action_for(c) {
                            open_shortcut(app, shortcut);
                            continue;
                        }

                if key.modifiers.contains(event::KeyModifiers::CONTROL)
                    && key.code == KeyCode::Char('r')
                    && app.state == AppState::History
                {
                    history_retry(app);
                    continue;
                }

                if key.modifiers.contains(event::KeyModifiers::CONTROL)
                    && key.code == KeyCode::Char('t')
                    && app.state == AppState::History
                {
                    history_retry_failed(app);
                    continue;
                }

                if key.code == KeyCode::Tab && app.state == AppState::History {
                    app.history_only = (app.history_only + 1) % HISTORY_ONLY.len();
                    app.history_selected = 0;
                    continue;
                }

                if key.code == KeyCode::Tab && app.state == AppState::Monitor {
                    app.monitor_view = (app.monitor_view + 1) % 2;
                    app.monitor_selected = 0;
                    app.monitor_pending_selected = 0;
                    continue;
                }

                // The shortcut editor takes every key, so it runs before the
                // screens handle anything themselves.
                if app.state == AppState::Shortcuts {
                    match key.code {
                        KeyCode::Esc => {
                            if app.capturing_shortcut {
                                app.capturing_shortcut = false;
                            } else {
                                app.go_back();
                            }
                        }
                        KeyCode::Up => move_selection(app, false),
                        KeyCode::Down => move_selection(app, true),
                        KeyCode::Enter => app.capturing_shortcut = !app.capturing_shortcut,
                        KeyCode::Delete => reset_shortcut(app),
                        KeyCode::Char(c) if app.capturing_shortcut => bind_shortcut(app, c),
                        _ => {}
                    }
                    continue;
                }

                match key.code {
                    KeyCode::Esc => {
                        if app.state == AppState::SelectDirectory {
                            if app.dir_purpose {
                                app.dir_purpose = false;
                                app.state = AppState::Prefs;
                            } else {
                                return Ok(());
                            }
                        } else {
                            app.go_back();
                        }
                    }
                    KeyCode::Backspace => match app.state {
                        AppState::InputQuery => {
                            app.query_input.pop();
                        }
                        AppState::InputCustomFolder => {
                            app.custom_folder_input.pop();
                        }
                        AppState::History => {
                            app.history_filter.pop();
                            app.history_selected = 0;
                        }
                        AppState::MonitorInput => {
                            app.monitor_input.pop();
                        }
                        AppState::ProfileName => {
                            app.profile_name_input.pop();
                        }
                        _ => {}
                    },
                    KeyCode::Delete => match app.state {
                        AppState::History => history_remove(app),
                        AppState::Prefs => prefs_remove_profile(app),
                        AppState::Monitor => monitor_forget(app),
                        _ => {}
                    },
                    KeyCode::Char(c) => match app.state {
                        AppState::InputQuery => {
                            app.query_input.push(c);
                        }
                        AppState::InputCustomFolder => {
                            app.custom_folder_input.push(c);
                        }
                        AppState::SelectVideos => match c {
                            ' ' => {
                                if let Ok(mut videos) = app.fetched_videos.lock()
                                    && !videos.is_empty() {
                                        let idx = app.video_selected_index;
                                        if idx < videos.len() {
                                            videos[idx].selected = !videos[idx].selected;
                                        }
                                    }
                            }
                            'a' | 'A' => {
                                if let Ok(mut videos) = app.fetched_videos.lock() {
                                    for v in videos.iter_mut() {
                                        v.selected = true;
                                    }
                                }
                            }
                            'n' | 'N' => {
                                if let Ok(mut videos) = app.fetched_videos.lock() {
                                    for v in videos.iter_mut() {
                                        v.selected = false;
                                    }
                                }
                            }
                            _ => {}
                        },
                        AppState::Queue => match c {
                            'x' | 'X' => queue::cancel(&app.queue, app.queue_selected),
                            'r' | 'R' => queue::retry(&app.queue, app.queue_selected),
                            'k' => {
                                if queue::move_job(&app.queue, app.queue_selected, true) {
                                    app.queue_selected = app.queue_selected.saturating_sub(1);
                                }
                            }
                            'j' => {
                                let last = app
                                    .queue
                                    .lock()
                                    .map(|state| state.jobs.len().saturating_sub(1))
                                    .unwrap_or(0);
                                if queue::move_job(&app.queue, app.queue_selected, false) {
                                    app.queue_selected = (app.queue_selected + 1).min(last);
                                }
                            }
                            '+' | '=' => adjust_max(app, true),
                            '-' | '_' => adjust_max(app, false),
                            _ => {}
                        },
                        AppState::History => {
                            app.history_filter.push(c);
                            app.history_selected = 0;
                        }
                        AppState::MonitorInput => app.monitor_input.push(c),
                        AppState::ProfileName => app.profile_name_input.push(c),
                        AppState::Monitor => match c {
                            ' ' => monitor_toggle(app),
                            'd' | 'D' => monitor_download(app),
                            'a' | 'A' => {
                                app.monitor_input.clear();
                                app.state = AppState::MonitorInput;
                            }
                            'x' | 'X' => monitor_forget(app),
                            _ => {}
                        },
                        _ => {}
                    },
                    KeyCode::Left => {
                        if app.state == AppState::SelectDirectory
                            && let Some(parent) = app.current_dir.parent().map(|p| p.to_path_buf())
                            {
                                app.current_dir = parent;
                                app.refresh_directory();
                            }
                    }
                    KeyCode::Right => {
                        if app.state == AppState::SelectDirectory && !app.dir_entries.is_empty() {
                            app.current_dir = app.dir_entries[app.dir_selected_index].clone();
                            app.refresh_directory();
                        }
                    }
                    KeyCode::Down => move_selection(app, true),
                    KeyCode::Up => move_selection(app, false),
                    KeyCode::Enter => {
                        if app.state == AppState::Queue {
                            toggle_pause(app);
                        } else if app.state == AppState::History {
                            history_open_folder(app);
                        } else if app.state == AppState::Monitor {
                            monitor_open(app);
                        } else if confirm_state(app) {
                            return Ok(());
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

/// Advances the current screen, exactly like pressing Enter. Returns true when
/// the app should exit.
fn confirm_state(app: &mut App) -> bool {
    match app.state {
        AppState::SelectDirectory => {
            if app.dir_purpose {
                // The picker was opened to choose the default folder.
                app.prefs.default_dir = app.current_dir.display().to_string();
                prefs::save(&app.prefs);
                app.prefs_note = format!("New downloads start in {}", app.current_dir.display());
                app.dir_purpose = false;
                app.state = AppState::Prefs;
            } else {
                // Enter confirms the folder currently shown as the destination;
                // → opens the highlighted subfolder.
                app.status_message.clear();
                app.state = AppState::InputQuery;
            }
        }
        AppState::InputQuery => {
            if !app.query_input.trim().is_empty() {
                app.state = AppState::FetchingMetadata;
                start_fetch_metadata_thread(app);
            }
        }
        AppState::SelectVideos => {
            let any_selected = app
                .fetched_videos
                .lock()
                .map(|videos| videos.iter().any(|video| video.selected))
                .unwrap_or(false);
            if any_selected {
                app.state = AppState::SelectFolderStructure;
            }
        }
        AppState::SelectFolderStructure => {
            if app.folder_structure_index == 4 {
                app.state = AppState::InputCustomFolder;
            } else {
                app.state = AppState::SelectPrefixOption;
            }
        }
        AppState::InputCustomFolder => {
            if !app.custom_folder_input.trim().is_empty() {
                app.state = AppState::SelectPrefixOption;
            }
        }
        AppState::SelectPrefixOption => app.state = AppState::SelectExtrasOption,
        AppState::SelectExtrasOption => app.state = AppState::SelectFormat,
        AppState::SelectFormat => {
            apply_container_choice(app);
            app.state = AppState::SelectQuality;
        }
        AppState::SelectQuality => {
            if formats::is_audio(app.format_index) {
                start_estimate(app);
            } else {
                app.state = AppState::SelectVideoCodec;
            }
        }
        AppState::SelectVideoCodec => app.state = AppState::SelectAudioCodec,
        AppState::SelectAudioCodec => start_estimate(app),
        AppState::Estimate => enqueue_selected(app),
        AppState::SelectCookies => app.state = app.cookies_return,
        AppState::Prefs => prefs_activate_current(app),
        AppState::Shortcuts => app.capturing_shortcut = !app.capturing_shortcut,
        AppState::ProfileName => save_profile(app),
        AppState::MonitorInput => monitor_add(app),
        AppState::FetchingMetadata
        | AppState::Queue
        | AppState::History
        | AppState::Monitor
        | AppState::Stats => {}
    }

    false
}

/// Queues every selected video with the settings chosen in the wizard.
fn enqueue_selected(app: &mut App) {
    let videos: Vec<VideoItem> = app
        .fetched_videos
        .lock()
        .map(|all| all.iter().filter(|video| video.selected).cloned().collect())
        .unwrap_or_default();

    if videos.is_empty() {
        return;
    }

    let specs: Vec<queue::JobSpec> = videos
        .iter()
        .enumerate()
        .map(|(index, video)| job_spec(app, &video.title, &video.url, index))
        .collect();

    app.queue_selected = queue::enqueue(&app.queue, specs);
    app.state = AppState::Queue;
}

/// Enter on the queue: pause a running job, resume a paused one, retry a
/// finished one.
fn toggle_pause(app: &mut App) {
    let state = app
        .queue
        .lock()
        .ok()
        .and_then(|queue| queue.jobs.get(app.queue_selected).map(|job| job.state));

    match state {
        Some(queue::JobState::Queued) | Some(queue::JobState::Running) => {
            queue::pause(&app.queue, app.queue_selected)
        }
        Some(queue::JobState::Paused) => queue::resume(&app.queue, app.queue_selected),
        Some(queue::JobState::Failed) | Some(queue::JobState::Canceled) => {
            queue::retry(&app.queue, app.queue_selected)
        }
        _ => {}
    }
}

/// Changes how many downloads may run at once, and keeps the choice for the
/// next run.
fn adjust_max(app: &mut App, more: bool) {
    let current = app
        .queue
        .lock()
        .map(|queue| queue.max_concurrent)
        .unwrap_or(app.prefs.workers.max(1));
    let next = if more {
        current + 1
    } else {
        current.saturating_sub(1)
    };
    queue::set_max_concurrent(&app.queue, next);
    let clamped = app
        .queue
        .lock()
        .map(|queue| queue.max_concurrent)
        .unwrap_or(next);
    if clamped != app.prefs.workers {
        app.prefs.workers = clamped;
        prefs::save(&app.prefs);
    }
}

/// What the history list is limited to: everything, downloads that produced a
/// file, or the failed ones.
const HISTORY_ONLY: [&str; 3] = ["all", "downloaded", "failed"];

fn history_only_label(index: usize) -> &'static str {
    HISTORY_ONLY.get(index).copied().unwrap_or("all")
}

#[derive(Clone, Debug)]
struct Estimate {
    title: String,
    bytes: Option<u64>,
    done: bool,
}

fn format_choice(app: &App) -> formats::Choice {
    formats::Choice {
        container: app.format_index,
        quality: app.quality_index,
        vcodec: app
            .vcodec_options
            .get(app.vcodec_index)
            .copied()
            .unwrap_or(0),
        acodec: app
            .acodec_options
            .get(app.acodec_index)
            .copied()
            .unwrap_or(0),
    }
}

fn quality_descriptions(app: &App) -> Vec<&'static str> {
    if formats::is_audio(app.format_index) {
        formats::BITRATE_DESCRIPTIONS.to_vec()
    } else {
        formats::RESOLUTION_DESCRIPTIONS.to_vec()
    }
}

/// Keeps the screens after the container in step with it: an audio format has
/// bitrates instead of resolutions, and only the codecs it can hold.
fn apply_container_choice(app: &mut App) {
    let options = if formats::is_audio(app.format_index) {
        formats::BITRATES.to_vec()
    } else {
        formats::RESOLUTIONS.to_vec()
    };
    if app.qualities != options {
        app.qualities = options;
        app.quality_index = 0;
    }

    let video = app
        .vcodec_options
        .get(app.vcodec_index)
        .copied()
        .unwrap_or(0);
    let audio = app
        .acodec_options
        .get(app.acodec_index)
        .copied()
        .unwrap_or(0);
    app.vcodec_options = formats::video_codec_options(app.format_index);
    app.acodec_options = formats::audio_codec_options(app.format_index);
    app.vcodec_index = app
        .vcodec_options
        .iter()
        .position(|index| *index == video)
        .unwrap_or(0);
    app.acodec_index = app
        .acodec_options
        .iter()
        .position(|index| *index == audio)
        .unwrap_or(0);
}

/// Asks yt-dlp how large the chosen format would be, without downloading it.
fn yt_dlp_estimate(ytdlp: &Path, url: &str, format: &str, cookies: usize) -> Option<u64> {
    let output = Command::new(ytdlp)
        .args(["--simulate", "--no-playlist", "--no-warnings"])
        .args(["-f", format])
        .arg("-j")
        .args(yt_dlp_extras(cookies))
        .arg(url)
        .output()
        .ok()?;
    estimate_from_json(&String::from_utf8_lossy(&output.stdout))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_the_parts_of_a_merged_download() {
        let json =
            r#"{"id":"x","requested_formats":[{"filesize":1000000},{"filesize_approx":250000}]}"#;
        assert_eq!(estimate_from_json(json), Some(1250000));
    }

    #[test]
    fn falls_back_to_the_single_format_size() {
        let json = r#"{"id":"x","filesize_approx":4200}"#;
        assert_eq!(estimate_from_json(json), Some(4200));
    }

    #[test]
    fn unknown_sizes_stay_unknown() {
        let json = r#"{"id":"x","requested_formats":[{"filesize":null},{"filesize_approx":null}]}"#;
        assert_eq!(estimate_from_json(json), None);
    }

    #[test]
    fn a_plan_puts_the_container_first_and_keeps_the_fallbacks() {
        let plan = formats::plan(formats::Choice {
            container: 2,
            quality: 4,
            vcodec: 3,
            acodec: 2,
        });
        assert_eq!(plan.container, "webm");
        assert!(
            plan.format
                .starts_with("bestvideo[ext=webm][height<=720][vcodec^=vp9]")
        );
        assert!(plan.format.ends_with("/best"));
        assert!(plan.audio_format.is_none());
    }

    #[test]
    fn an_audio_plan_extracts_at_the_chosen_bitrate() {
        let plan = formats::plan(formats::Choice {
            container: 3,
            quality: 1,
            ..Default::default()
        });
        assert_eq!(plan.container, "mp3");
        assert_eq!(plan.audio_format, Some("mp3"));
        assert_eq!(plan.bitrate, "320K");
    }
}

/// The size of the selected formats: a merged video+audio download is the sum
/// of its parts, and either exact or approximate sizes will do.
fn estimate_from_json(text: &str) -> Option<u64> {
    #[derive(Deserialize)]
    struct Part {
        filesize: Option<u64>,
        filesize_approx: Option<u64>,
    }

    #[derive(Deserialize)]
    struct Info {
        filesize: Option<u64>,
        filesize_approx: Option<u64>,
        requested_formats: Option<Vec<Part>>,
    }

    for line in text.lines() {
        let Ok(info) = serde_json::from_str::<Info>(line) else {
            continue;
        };
        if let Some(parts) = info.requested_formats {
            let mut total = 0u64;
            let mut known = false;
            for part in parts {
                if let Some(size) = part.filesize.or(part.filesize_approx) {
                    total += size;
                    known = true;
                }
            }
            if known {
                return Some(total);
            }
        }
        return info.filesize.or(info.filesize_approx);
    }

    None
}

/// Opens the estimate screen and probes every selected video in the
/// background, so the wizard never freezes on a slow lookup.
fn start_estimate(app: &mut App) {
    let plan = formats::plan(format_choice(app));
    let videos: Vec<VideoItem> = app
        .fetched_videos
        .lock()
        .map(|all| all.iter().filter(|video| video.selected).cloned().collect())
        .unwrap_or_default();

    {
        let mut guard = app.estimates.lock().unwrap_or_else(|e| e.into_inner());
        guard.clear();
        for video in &videos {
            guard.push(Estimate {
                title: video.title.clone(),
                bytes: None,
                done: false,
            });
        }
    }

    let estimates = Arc::clone(&app.estimates);
    let cookies = app.cookie_choice;
    let ytdlp = YTDLP_PATH
        .get()
        .cloned()
        .unwrap_or_else(|| PathBuf::from("yt-dlp"));

    thread::spawn(move || {
        for (index, video) in videos.iter().enumerate() {
            let bytes = yt_dlp_estimate(&ytdlp, &video.url, &plan.format, cookies);
            if let Ok(mut guard) = estimates.lock()
                && let Some(slot) = guard.get_mut(index) {
                    slot.bytes = bytes;
                    slot.done = true;
                }
        }
    });

    app.state = AppState::Estimate;
}

/// Indices into `app.history` that pass the text and status filters, in
/// display order.
fn filtered_history(app: &App) -> Vec<usize> {
    let needle = app.history_filter.trim();
    app.history
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.matches(needle))
        .filter(|(_, entry)| match app.history_only {
            1 => entry.ok,
            2 => !entry.ok,
            _ => true,
        })
        .map(|(index, _)| index)
        .collect()
}

fn spec_from_history(app: &App, entry: &history::Entry) -> queue::JobSpec {
    queue::JobSpec {
        title: entry.title.clone(),
        url: entry.url.clone(),
        dir: PathBuf::from(&entry.dir),
        template: if entry.template.is_empty() {
            "%(title)s.mp4".to_string()
        } else {
            entry.template.clone()
        },
        format: if entry.format.is_empty() {
            "bestvideo+bestaudio/best".to_string()
        } else {
            entry.format.clone()
        },
        bitrate: entry.bitrate.clone(),
        container: if entry.container.is_empty() {
            // Records written before the container was stored: the template's
            // extension says what it was.
            Path::new(&entry.template)
                .extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or("mp4")
                .to_string()
        } else {
            entry.container.clone()
        },
        audio_format: entry.audio_format.clone(),
        extras: entry.extras,
        cookies: app.cookie_choice,
    }
}

fn open_history(app: &mut App) {
    if app.state == AppState::History {
        return;
    }
    app.history_return = app.state;
    app.history_filter.clear();
    app.history_note.clear();
    app.history_selected = 0;
    app.state = AppState::History;
}

fn history_open_folder(app: &mut App) {
    let Some(index) = filtered_history(app).get(app.history_selected).copied() else {
        return;
    };
    let dir = app.history[index].dir.clone();
    app.history_note = match history::open_folder(&dir) {
        Ok(()) => format!("Opened {}", dir),
        Err(error) => error,
    };
}

/// Queues the recorded download again, with the settings it used.
fn history_retry(app: &mut App) {
    let Some(index) = filtered_history(app).get(app.history_selected).copied() else {
        return;
    };
    let entry = app.history[index].clone();
    let spec = spec_from_history(app, &entry);
    app.queue_selected = queue::enqueue(&app.queue, vec![spec]);
    app.history_note = format!("Queued {}", entry.title);
    app.state = AppState::Queue;
}

/// Queues every failed download in the history at once.
fn history_retry_failed(app: &mut App) {
    let entries: Vec<history::Entry> = app
        .history
        .iter()
        .filter(|entry| !entry.ok)
        .cloned()
        .collect();

    if entries.is_empty() {
        app.history_note = "No failed downloads in history".to_string();
        return;
    }

    let count = entries.len();
    let specs: Vec<queue::JobSpec> = entries
        .iter()
        .map(|entry| spec_from_history(app, entry))
        .collect();
    app.queue_selected = queue::enqueue(&app.queue, specs);
    app.history_note = format!("Queued {} failed download(s)", count);
    app.state = AppState::Queue;
}

/// Drops the record; the downloaded file stays on disk.
fn history_remove(app: &mut App) {
    let Some(index) = filtered_history(app).get(app.history_selected).copied() else {
        return;
    };
    let removed = app.history.remove(index);
    history::save(&app.history);
    app.history_note = format!("Removed \"{}\" from history (file kept)", removed.title);
    if app.history_selected > 0 {
        app.history_selected -= 1;
    }
}

/// Stores every job that reached a final state since the last frame, so the
/// history survives restarts without the queue knowing about it.
fn record_finished_jobs(app: &mut App) {
    let mut fresh: Vec<(usize, queue::JobState, history::Entry)> = Vec::new();
    {
        let state = match app.queue.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        };
        for job in state.jobs.iter() {
            if !job.state.is_terminal() {
                continue;
            }
            if app
                .recorded
                .iter()
                .any(|(id, recorded)| *id == job.id && *recorded == job.state)
            {
                continue;
            }
            let entry = history::Entry {
                title: job.spec.title.clone(),
                url: job.spec.url.clone(),
                dir: job.spec.dir.display().to_string(),
                template: job.spec.template.clone(),
                format: job.spec.format.clone(),
                bitrate: job.spec.bitrate.clone(),
                container: job.spec.container.clone(),
                audio_format: job.spec.audio_format.clone(),
                extras: job.spec.extras,
                ok: job.state == queue::JobState::Done,
                path: job
                    .output
                    .as_ref()
                    .map(|path| path.display().to_string())
                    .unwrap_or_default(),
                error: job.error.clone(),
                when: history::now(),
            };
            fresh.push((job.id, job.state, entry));
        }
    }

    if fresh.is_empty() {
        return;
    }

    for (id, state, entry) in fresh {
        app.recorded.retain(|(recorded_id, _)| *recorded_id != id);
        app.recorded.push((id, state));
        match state {
            queue::JobState::Done => {
                app.lifetime.downloads += 1;
                app.lifetime.bytes += fs::metadata(&entry.path)
                    .map(|meta| meta.len())
                    .unwrap_or(0);
            }
            queue::JobState::Failed => app.lifetime.failed += 1,
            _ => {}
        }
        app.history.push(entry);
    }
    history::save(&app.history);
    stats::save_lifetime(&app.lifetime);
}

fn next_index(current: usize, total: usize, forward: bool) -> usize {
    if total == 0 {
        return 0;
    }
    if forward {
        (current + 1) % total
    } else if current == 0 {
        total - 1
    } else {
        current - 1
    }
}

/// Moves the highlight on list screens, or scrolls the log while downloading.
fn move_selection(app: &mut App, forward: bool) {
    match app.state {
        AppState::SelectDirectory => {
            let total = app.dir_entries.len();
            app.dir_selected_index = next_index(app.dir_selected_index, total, forward);
        }
        AppState::SelectVideos => {
            let total = app
                .fetched_videos
                .lock()
                .map(|videos| videos.len())
                .unwrap_or(0);
            app.video_selected_index = next_index(app.video_selected_index, total, forward);
        }
        AppState::SelectFolderStructure => {
            app.folder_structure_index = next_index(
                app.folder_structure_index,
                app.folder_structures.len(),
                forward,
            );
        }
        AppState::SelectPrefixOption => {
            app.prefix_option_index =
                next_index(app.prefix_option_index, app.prefix_options.len(), forward);
        }
        AppState::SelectExtrasOption => {
            app.extras_option_index =
                next_index(app.extras_option_index, app.extras_options.len(), forward);
        }
        AppState::SelectFormat => {
            app.format_index = next_index(app.format_index, app.formats.len(), forward);
        }
        AppState::SelectQuality => {
            app.quality_index = next_index(app.quality_index, app.qualities.len(), forward);
        }
        AppState::SelectVideoCodec => {
            app.vcodec_index = next_index(app.vcodec_index, app.vcodec_options.len(), forward);
        }
        AppState::SelectAudioCodec => {
            app.acodec_index = next_index(app.acodec_index, app.acodec_options.len(), forward);
        }
        AppState::SelectCookies => {
            app.cookie_choice = next_index(app.cookie_choice, COOKIE_OPTIONS.len(), forward);
        }
        AppState::Queue => {
            let total = app.queue.lock().map(|state| state.jobs.len()).unwrap_or(0);
            app.queue_selected = next_index(app.queue_selected, total, forward);
        }
        AppState::History => {
            let total = filtered_history(app).len();
            app.history_selected = next_index(app.history_selected, total, forward);
        }
        AppState::Prefs => {
            let total = prefs_rows(app).len();
            app.prefs_selected = next_index(app.prefs_selected, total, forward);
        }
        AppState::Shortcuts => {
            app.shortcut_selected = next_index(
                app.shortcut_selected,
                prefs::Shortcut::ALL.len(),
                forward,
            );
        }
        AppState::Monitor => {
            let total = if app.monitor_view == 0 {
                app.feeds.len()
            } else {
                app.feeds
                    .get(app.monitor_selected)
                    .map(|feed| feed.pending.len())
                    .unwrap_or(0)
            };
            if app.monitor_view == 0 {
                app.monitor_selected = next_index(app.monitor_selected, total, forward);
            } else {
                app.monitor_pending_selected =
                    next_index(app.monitor_pending_selected, total, forward);
            }
        }
        AppState::InputQuery
        | AppState::FetchingMetadata
        | AppState::InputCustomFolder
        | AppState::MonitorInput
        | AppState::ProfileName
        | AppState::Stats
        | AppState::Estimate => {}
    }
}

fn option_index(app: &App) -> usize {
    match app.state {
        AppState::SelectFolderStructure => app.folder_structure_index,
        AppState::SelectPrefixOption => app.prefix_option_index,
        AppState::SelectExtrasOption => app.extras_option_index,
        AppState::SelectFormat => app.format_index,
        AppState::SelectQuality => app.quality_index,
        AppState::SelectVideoCodec => app.vcodec_index,
        AppState::SelectAudioCodec => app.acodec_index,
        AppState::SelectCookies => app.cookie_choice,
        _ => 0,
    }
}

fn set_option_index(app: &mut App, index: usize) {
    match app.state {
        AppState::SelectFolderStructure => app.folder_structure_index = index,
        AppState::SelectPrefixOption => app.prefix_option_index = index,
        AppState::SelectExtrasOption => app.extras_option_index = index,
        AppState::SelectFormat => app.format_index = index,
        AppState::SelectQuality => app.quality_index = index,
        AppState::SelectVideoCodec => app.vcodec_index = index,
        AppState::SelectAudioCodec => app.acodec_index = index,
        AppState::SelectCookies => app.cookie_choice = index,
        _ => {}
    }
}

fn set_all_selected(app: &mut App, selected: bool) {
    if let Ok(mut videos) = app.fetched_videos.lock() {
        for video in videos.iter_mut() {
            video.selected = selected;
        }
    }
}

/// Opens the cookies picker over whatever screen is showing.
fn open_cookies(app: &mut App) {
    if app.state == AppState::SelectCookies {
        return;
    }
    app.cookies_return = app.state;
    app.state = AppState::SelectCookies;
}

fn handle_mouse(app: &mut App, mouse: MouseEvent) {
    match mouse.kind {
        MouseEventKind::Moved => app.hovered = app.hit(mouse.column, mouse.row),
        MouseEventKind::ScrollUp => move_selection(app, false),
        MouseEventKind::ScrollDown => move_selection(app, true),
        MouseEventKind::Down(MouseButton::Left) => {
            if let Some(action) = app.hit(mouse.column, mouse.row) {
                run_action(app, action);
            }
        }
        MouseEventKind::Down(MouseButton::Right) => run_action(app, Action::Back),
        _ => {}
    }
}

fn run_action(app: &mut App, action: Action) {
    match action {
        Action::Confirm => {
            if confirm_state(app) {
                app.should_quit = true;
            }
        }
        Action::Back => app.go_back(),
        Action::Quit => {
            if app.dir_purpose {
                app.dir_purpose = false;
                app.state = AppState::Prefs;
            } else {
                app.should_quit = true;
            }
        }
        Action::Cookies => open_cookies(app),
        Action::Cancel => queue::cancel(&app.queue, app.queue_selected),
        Action::Retry => queue::retry(&app.queue, app.queue_selected),
        Action::MoveUp => {
            if queue::move_job(&app.queue, app.queue_selected, true) {
                app.queue_selected = app.queue_selected.saturating_sub(1);
            }
        }
        Action::MoveDown => {
            let last = app
                .queue
                .lock()
                .map(|state| state.jobs.len().saturating_sub(1))
                .unwrap_or(0);
            if queue::move_job(&app.queue, app.queue_selected, false) {
                app.queue_selected = (app.queue_selected + 1).min(last);
            }
        }
        Action::MoreWorkers => adjust_max(app, true),
        Action::FewerWorkers => adjust_max(app, false),
        Action::History => open_history(app),
        Action::Prefs => open_panel(app, AppState::Prefs),
        Action::Stats => open_panel(app, AppState::Stats),
        Action::Monitor => open_panel(app, AppState::Monitor),
        Action::HistoryOpen => history_open_folder(app),
        Action::HistoryRetry => history_retry(app),
        Action::HistoryRetryFailed => history_retry_failed(app),
        Action::HistoryFilter => {
            app.history_only = (app.history_only + 1) % HISTORY_ONLY.len();
            app.history_selected = 0;
        }
        Action::HistoryRemove => history_remove(app),
        Action::SelectAll => set_all_selected(app, true),
        Action::SelectNone => set_all_selected(app, false),
        Action::MonitorAdd => {
            app.monitor_input.clear();
            app.state = AppState::MonitorInput;
        }
        Action::MonitorCheck => {
            let index = app.monitor_selected;
            check_feed(app, index);
        }
        Action::MonitorDownload => monitor_download(app),
        Action::MonitorView => {
            app.monitor_view = (app.monitor_view + 1) % 2;
            app.monitor_selected = 0;
            app.monitor_pending_selected = 0;
        }
        Action::Row(index) => match app.state {
            AppState::SelectDirectory => {
                if app.dir_selected_index == index {
                    if let Some(path) = app.dir_entries.get(index).cloned() {
                        app.current_dir = path;
                        app.refresh_directory();
                    }
                } else {
                    app.dir_selected_index = index;
                }
            }
            AppState::SelectVideos => {
                if let Ok(mut videos) = app.fetched_videos.lock()
                    && let Some(video) = videos.get_mut(index) {
                        video.selected = !video.selected;
                    }
                app.video_selected_index = index;
            }
            AppState::Prefs => {
                if app.prefs_selected == index {
                    prefs_activate_index(app, index);
                } else {
                    app.prefs_selected = index;
                }
            }
            AppState::Shortcuts => {
                if app.shortcut_selected == index {
                    app.capturing_shortcut = true;
                } else {
                    app.shortcut_selected = index;
                }
            }
            AppState::Monitor => {
                if app.monitor_view == 0 {
                    if app.monitor_selected == index {
                        check_feed(app, index);
                    } else {
                        app.monitor_selected = index;
                    }
                } else {
                    app.monitor_pending_selected = index;
                    monitor_toggle(app);
                }
            }
            AppState::SelectFolderStructure
            | AppState::SelectPrefixOption
            | AppState::SelectExtrasOption
            | AppState::SelectFormat
            | AppState::SelectQuality
            | AppState::SelectVideoCodec
            | AppState::SelectAudioCodec
            | AppState::SelectCookies => {
                if option_index(app) == index {
                    if confirm_state(app) {
                        app.should_quit = true;
                    }
                } else {
                    set_option_index(app, index);
                }
            }
            _ => {}
        },
    }
}

fn start_fetch_metadata_thread(app: &mut App) {
    let input = app.query_input.trim().to_string();
    let logs = Arc::clone(&app.logs);
    let fetched_videos = Arc::clone(&app.fetched_videos);
    let fetch_done = Arc::clone(&app.fetch_done);
    let cookies = app.cookie_choice;

    if let Ok(mut videos) = fetched_videos.lock() {
        videos.clear();
    }
    if let Ok(mut guard) = logs.lock() {
        guard.clear();
    }
    fetch_done.store(false, Ordering::Relaxed);

    thread::spawn(move || {
        let mut targets = Vec::new();

        if !input.starts_with("http://") && !input.starts_with("https://") {
            targets.push(format!("ytsearch15:{}", input));
        } else {
            for part in input.split(',') {
                let trimmed = part.trim();
                if !trimmed.is_empty() {
                    targets.push(trimmed.to_string());
                }
            }
        }

        let ytdlp_bin = YTDLP_PATH
            .get()
            .cloned()
            .unwrap_or_else(|| PathBuf::from("yt-dlp"));

        let mut items = Vec::new();
        let mut errors = Vec::new();

        for target in targets {
            // YouTube answers part of the requests from a busy address with
            // 429 / "confirm you're not a bot"; the same request usually gets
            // through a moment later, so the lookup is retried before the user
            // is told the link could not be read.
            let mut output = None;
            for attempt in 0..3u8 {
                if attempt > 0 {
                    log_line(&logs, format!("  metadata retry {}/2", attempt));
                    thread::sleep(Duration::from_secs(2));
                }

                let result = Command::new(&ytdlp_bin)
                    .arg("-j")
                    .arg("--flat-playlist")
                    .arg("--no-warnings")
                    .args(yt_dlp_extras(cookies))
                    .arg(&target)
                    .output();

                let worked = matches!(
                    &result,
                    Ok(out) if out.stdout.iter().any(|byte| !byte.is_ascii_whitespace())
                );
                output = Some(result);
                if worked {
                    break;
                }
            }

            match output.expect("the retry loop runs at least once") {
                Ok(out) => {
                    let stdout_str = String::from_utf8_lossy(&out.stdout);
                    let mut found = 0usize;

                    for line in stdout_str.lines() {
                        if let Ok(parsed) = serde_json::from_str::<YtDlpJson>(line) {
                            let id = parsed.id.unwrap_or_default();
                            let title = parsed.title.unwrap_or_else(|| "Unknown Title".into());
                            let uploader = parsed.uploader.unwrap_or_else(|| "YouTube".into());

                            let duration = match parsed.duration_string {
                                Some(d) => d,
                                None => match parsed.duration {
                                    Some(sec) => format_duration(sec),
                                    None => "--:--".into(),
                                },
                            };

                            let url = if let Some(wp) = parsed.webpage_url {
                                wp
                            } else if let Some(u) = parsed.original_url {
                                u
                            } else if let Some(u) = parsed.url {
                                if u.starts_with("http") {
                                    u
                                } else {
                                    format!("https://www.youtube.com/watch?v={}", u)
                                }
                            } else if !id.is_empty() {
                                format!("https://www.youtube.com/watch?v={}", id)
                            } else {
                                target.clone()
                            };

                            items.push(VideoItem {
                                title,
                                uploader,
                                duration,
                                url,
                                selected: true,
                            });
                            found += 1;
                        }
                    }

                    if found == 0 {
                        let stderr_str = String::from_utf8_lossy(&out.stderr);
                        let reason = stderr_str
                            .lines()
                            .rev()
                            .find(|line| !line.trim().is_empty())
                            .map(|line| line.trim().to_string())
                            .unwrap_or_else(|| "yt-dlp returned no media for this link".to_string());
                        errors.push(format!("{} -> {}", target, reason));
                    }
                }
                Err(e) => errors.push(format!(
                    "could not run yt-dlp at {}: {}. Install yt-dlp or place the binary next to the app.",
                    ytdlp_bin.display(),
                    e
                )),
            }
        }

        let count = items.len();
        if let Ok(mut guard) = fetched_videos.lock() {
            *guard = items;
        }

        if let Ok(mut guard) = logs.lock() {
            if count == 0 {
                guard.push("ERR: No videos were found for the given input.".to_string());
                for err in errors {
                    guard.push(format!("ERR: {}", err));
                }
            } else {
                guard.push(format!(
                    "Metadata fetch completed. ({} item{})",
                    count,
                    if count == 1 { "" } else { "s" }
                ));
            }
        }

        fetch_done.store(true, Ordering::Relaxed);
    });
}

fn log_line(logs: &Arc<Mutex<Vec<String>>>, line: impl Into<String>) {
    if let Ok(mut guard) = logs.lock() {
        guard.push(line.into());
    }
}

/// Progress arrives many times a second and from both streams. Each update
/// replaces the previous one, so the session log keeps a single live line
/// instead of hundreds of copies of the same percentage.
fn log_progress(logs: &Arc<Mutex<Vec<String>>>, line: String) {
    if let Ok(mut guard) = logs.lock() {
        let merge = guard
            .last()
            .map(|last| last.starts_with("[download] ") && last.contains('%'))
            .unwrap_or(false);
        if merge {
            if let Some(last) = guard.last_mut() {
                *last = line;
            }
        } else {
            guard.push(line);
        }
    }
}

fn is_progress_line(line: &str) -> bool {
    line.starts_with("[download] ") && line.contains('%')
}

/// Forwards yt-dlp output to the log and returns the files it reports as written.
fn read_stdout(
    stream: ChildStdout,
    logs: &Arc<Mutex<Vec<String>>>,
    progress: &Arc<Mutex<stats::Progress>>,
) -> Vec<PathBuf> {
    let mut written = Vec::new();
    for line in BufReader::new(stream).lines().map_while(Result::ok) {
        match line.strip_prefix("FILE::") {
            Some(path) => {
                let path = PathBuf::from(path.trim());
                log_line(logs, format!("written: {}", path.display()));
                written.push(path);
            }
            None => {
                if is_progress_line(&line) {
                    stats::record(progress, &line);
                    log_progress(logs, line);
                } else {
                    log_line(logs, line);
                }
            }
        }
    }
    written
}

/// yt-dlp reports progress and warnings on stderr too, so only ERROR lines are
/// errors. Returns the last one: the reason this attempt produced nothing.
fn read_stderr(
    stream: ChildStderr,
    logs: &Arc<Mutex<Vec<String>>>,
    progress: &Arc<Mutex<stats::Progress>>,
) -> Option<String> {
    let mut last_error = None;
    for line in BufReader::new(stream).lines().map_while(Result::ok) {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line.contains("ERROR:") {
            log_line(logs, format!("ERR: {}", line));
            last_error = Some(line.to_string());
        } else if line.contains("WARNING:") {
            log_line(logs, format!("WARN: {}", line));
        } else if is_progress_line(line) {
            stats::record(progress, line);
            log_progress(logs, line.to_string());
        } else {
            log_line(logs, line);
        }
    }
    last_error
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

/// Every colour on screen comes from the theme chosen in the preferences.
fn accent() -> Color {
    prefs::palette().accent
}

fn accent_soft() -> Color {
    prefs::palette().accent_soft
}

fn ok_colour() -> Color {
    prefs::palette().ok
}

fn warn_colour() -> Color {
    prefs::palette().warn
}

fn muted() -> Color {
    prefs::palette().muted
}

fn text_colour() -> Color {
    prefs::palette().text
}

fn chip_bg() -> Color {
    prefs::palette().chip_bg
}

fn hover_bg() -> Color {
    prefs::palette().hover_bg
}

fn border_colour() -> Color {
    prefs::palette().border
}

/// Clickable areas collected while rendering one frame.
struct UiHits {
    areas: Vec<(Rect, Action)>,
    hovered: Option<Action>,
}

impl UiHits {
    fn add(&mut self, rect: Rect, action: Action) {
        self.areas.push((rect, action));
    }

    fn is_hovered(&self, action: Action) -> bool {
        self.hovered == Some(action)
    }
}

const STEP_NAMES: [&str; 11] = [
    "Destination",
    "Input",
    "Select videos",
    "Folder layout",
    "Filename",
    "Extras",
    "Container",
    "Quality",
    "Codecs",
    "Size",
    "Download",
];

const FOLDER_DESCRIPTIONS: [&str; 5] = [
    "Everything is saved straight into the destination folder.",
    "One subfolder per playlist title; single videos fall back to the channel name.",
    "One subfolder per channel / uploader.",
    "One subfolder per upload year, for example 2026/.",
    "One subfolder using the custom name typed on the next screen.",
];

const PREFIX_DESCRIPTIONS: [&str; 3] = [
    "Files are named after the video title only.",
    "Numbered in the order you selected them, e.g. 01 - Title.",
    "Prefixed with the upload date, e.g. 20260815_Title.",
];

const EXTRAS_DESCRIPTIONS: [&str; 4] = [
    "Media file only, nothing embedded.",
    "Auto-generated English subtitles are embedded into the file.",
    "Video chapters are embedded as markers.",
    "Subtitles and chapters are both embedded.",
];

/// Browsers the cookies may come from, in the order the picker lists them.
const COOKIE_OPTIONS: [&str; 6] = [
    "No cookies (anonymous request)",
    "Google Chrome",
    "Chromium",
    "Mozilla Firefox",
    "Brave",
    "Microsoft Edge",
];

/// The value handed to `--cookies-from-browser`; index 0 means no cookies.
const COOKIE_BROWSERS: [Option<&str>; 6] = [
    None,
    Some("chrome"),
    Some("chromium"),
    Some("firefox"),
    Some("brave"),
    Some("edge"),
];

const COOKIE_DESCRIPTIONS: [&str; 6] = [
    "Ask YouTube anonymously. If a download fails with `Sign in to confirm you're not a bot` or `HTTP Error 429`, pick the browser you are signed in to YouTube with instead.",
    "Read the YouTube session from Google Chrome and send it with every request, which is what gets past the bot check. Chrome can stay open.",
    "Read cookies from Chromium.",
    "Read cookies from Mozilla Firefox. Works whether Firefox is running or not.",
    "Read cookies from the Brave browser.",
    "Read cookies from Microsoft Edge.",
];

fn step_index(state: AppState) -> usize {
    match state {
        AppState::SelectDirectory => 0,
        AppState::InputQuery | AppState::FetchingMetadata => 1,
        AppState::SelectVideos => 2,
        AppState::SelectFolderStructure | AppState::InputCustomFolder => 3,
        AppState::SelectPrefixOption => 4,
        AppState::SelectExtrasOption => 5,
        AppState::SelectFormat => 6,
        AppState::SelectQuality => 7,
        AppState::SelectVideoCodec | AppState::SelectAudioCodec => 8,
        AppState::Estimate => 9,
        AppState::Queue => 10,
        // The picker is not a step of its own; it borrows the bar of the
        // screen it was opened from.
        AppState::SelectCookies => 1,
        AppState::History => 1,
        // Panels borrow the bar of the screen they were opened from; these
        // values only stand in when there is no screen underneath.
        AppState::Prefs
        | AppState::Shortcuts
        | AppState::ProfileName
        | AppState::Monitor
        | AppState::MonitorInput
        | AppState::Stats => 1,
    }
}

fn panel(title: String) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border_colour()))
        .title(Span::styled(
            format!(" {} ", title),
            Style::default()
                .fg(accent_soft())
                .add_modifier(Modifier::BOLD),
        ))
}

fn key_hint(label: &str, text: &str) -> Vec<Span<'static>> {
    vec![
        Span::styled(
            format!(" {} ", label),
            Style::default()
                .fg(Color::Black)
                .bg(accent())
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!(" {} ", text), Style::default().fg(muted())),
    ]
}

fn render_top_bar(f: &mut ratatui::Frame, area: Rect, app: &App, ui: &mut UiHits) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border_colour()))
        .title(Line::from(vec![
            Span::styled(
                " YTDL-TUI ",
                Style::default()
                    .fg(Color::Black)
                    .bg(accent())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(" v{} ", env!("CARGO_PKG_VERSION")),
                Style::default().fg(accent_soft()),
            ),
        ]));
    let inner = block.inner(area);
    f.render_widget(block, area);

    let parts = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(24), Constraint::Length(26)])
        .split(inner);

    // A panel borrows the bar of the screen it was opened from.
    let bar_state = match app.state {
        AppState::SelectCookies => app.cookies_return,
        AppState::History => app.history_return,
        AppState::Prefs
        | AppState::Shortcuts
        | AppState::ProfileName
        | AppState::Monitor
        | AppState::MonitorInput
        | AppState::Stats => app.panel_return,
        other => other,
    };
    let current = step_index(bar_state);
    let mut chips: Vec<Span> = Vec::new();
    for (index, name) in STEP_NAMES.iter().enumerate() {
        let style = if index == current {
            Style::default()
                .fg(Color::Black)
                .bg(accent())
                .add_modifier(Modifier::BOLD)
        } else if index < current {
            Style::default().fg(ok_colour())
        } else {
            Style::default().fg(muted())
        };
        let label = if index == current {
            format!(" {} {} ", index + 1, name)
        } else {
            format!(" {} ", index + 1)
        };
        chips.push(Span::styled(label, style));
        if index + 1 < STEP_NAMES.len() {
            chips.push(Span::styled("›", Style::default().fg(border_colour())));
        }
    }
    f.render_widget(Paragraph::new(Line::from(chips)), parts[0]);

    // The panels that open from anywhere, with the keys bound to them, so the
    // mouse can reach them as well as the keyboard.
    let controls = [
        (
            app.prefs.shortcuts.get(prefs::Shortcut::Stats),
            "stats",
            Action::Stats,
        ),
        (
            app.prefs.shortcuts.get(prefs::Shortcut::Prefs),
            "prefs",
            Action::Prefs,
        ),
        (
            app.prefs.shortcuts.get(prefs::Shortcut::Monitor),
            "watch",
            Action::Monitor,
        ),
    ];
    let widths: Vec<u16> = controls
        .iter()
        .map(|(_, label, _)| label.chars().count() as u16 + 2)
        .collect();
    let total: u16 = widths.iter().sum::<u16>() + controls.len().saturating_sub(1) as u16;
    let mut x = parts[1].x + parts[1].width.saturating_sub(total);

    for ((key, label, action), width) in controls.iter().zip(widths.iter()) {
        let rect = Rect {
            x,
            y: parts[1].y,
            width: *width,
            height: 1,
        };
        let style = if ui.is_hovered(*action) {
            Style::default()
                .fg(Color::Black)
                .bg(accent())
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(muted())
        };
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!("{} {}", key, label),
                style,
            ))),
            rect,
        );
        ui.add(rect, *action);
        x = x.saturating_add(width + 1);
    }
}

fn render_footer(f: &mut ratatui::Frame, area: Rect, app: &App, ui: &mut UiHits) {
    let state = app.state;
    let hints: &[(&str, &str)] = match state {
        AppState::SelectDirectory => &[
            ("↑↓", "move"),
            ("→", "open folder"),
            ("←", "folder up"),
            ("Enter", "use this folder"),
            ("Esc", "quit"),
            ("c", "cookies"),
        ],
        AppState::InputQuery => &[
            ("Enter", "fetch videos"),
            ("Esc", "back"),
            ("c", "cookies"),
            ("^C", "quit"),
        ],
        AppState::FetchingMetadata => &[("Esc", "cancel and edit"), ("^C", "quit")],
        AppState::SelectVideos => &[
            ("↑↓", "move"),
            ("Space", "toggle"),
            ("A", "all"),
            ("N", "none"),
            ("Enter", "confirm"),
            ("Esc", "back"),
            ("c", "cookies"),
        ],
        AppState::SelectFolderStructure
        | AppState::SelectPrefixOption
        | AppState::SelectExtrasOption
        | AppState::SelectFormat
        | AppState::SelectQuality
        | AppState::SelectVideoCodec
        | AppState::SelectAudioCodec
        | AppState::SelectCookies => &[("↑↓", "choose"), ("Enter", "select"), ("Esc", "back")],
        AppState::Estimate => &[
            ("Enter", "download"),
            ("Esc", "change format"),
            ("^C", "quit"),
        ],
        AppState::InputCustomFolder => &[("Enter", "confirm"), ("Esc", "back")],
        AppState::Queue => &[
            ("↑↓", "select"),
            ("Enter", "pause/resume"),
            ("x", "cancel"),
            ("r", "retry"),
            ("k/j", "move"),
            ("+/-", "workers"),
            ("Esc", "back"),
        ],
        AppState::History => &[
            ("↑↓", "select"),
            ("Enter", "open folder"),
            ("^R", "re-download"),
            ("^T", "retry failed"),
            ("Tab", "filter"),
            ("Del", "remove"),
            ("Esc", "close"),
        ],
        AppState::Prefs => &[
            ("↑↓", "move"),
            ("←→", "change"),
            ("Enter", "open"),
            ("Del", "remove profile"),
            ("Esc", "close"),
        ],
        AppState::Shortcuts => &[("Enter", "rebind"), ("Del", "reset"), ("Esc", "back")],
        AppState::ProfileName => &[("Enter", "save profile"), ("Esc", "back")],
        AppState::Monitor => &[
            ("↑↓", "move"),
            ("Enter", "check / tick"),
            ("Space", "tick"),
            ("d", "download"),
            ("a", "add feed"),
            ("x", "forget"),
            ("Tab", "new videos"),
            ("Esc", "close"),
        ],
        AppState::MonitorInput => &[("Enter", "watch this link"), ("Esc", "back")],
        AppState::Stats => &[("Esc", "close")],
    };

    let mut buttons: Vec<(String, Action)> = Vec::new();
    if !matches!(state, AppState::Queue | AppState::FetchingMetadata) {
        buttons.push((
            format!("cookies: {}", cookie_label(app.cookie_choice)),
            Action::Cookies,
        ));
    }
    let per_state: Vec<(&str, Action)> = match state {
        AppState::SelectDirectory => {
            if app.dir_purpose {
                vec![("cancel", Action::Quit), ("use folder", Action::Confirm)]
            } else {
                vec![("quit", Action::Quit), ("use folder", Action::Confirm)]
            }
        }
        AppState::InputQuery => vec![("back", Action::Back), ("fetch", Action::Confirm)],
        AppState::FetchingMetadata => vec![("cancel", Action::Back)],
        AppState::SelectVideos => vec![
            ("all", Action::SelectAll),
            ("none", Action::SelectNone),
            ("back", Action::Back),
            ("continue", Action::Confirm),
        ],
        AppState::SelectFolderStructure
        | AppState::SelectPrefixOption
        | AppState::SelectExtrasOption
        | AppState::SelectFormat
        | AppState::SelectQuality
        | AppState::SelectVideoCodec
        | AppState::SelectAudioCodec
        | AppState::InputCustomFolder
        | AppState::SelectCookies => {
            vec![("back", Action::Back), ("continue", Action::Confirm)]
        }
        AppState::Estimate => vec![("back", Action::Back), ("download", Action::Confirm)],
        AppState::Queue => vec![
            ("pause", Action::Confirm),
            ("cancel", Action::Cancel),
            ("retry", Action::Retry),
            ("up", Action::MoveUp),
            ("down", Action::MoveDown),
            ("-", Action::FewerWorkers),
            ("+", Action::MoreWorkers),
            ("back", Action::Back),
        ],
        AppState::History => vec![
            ("open folder", Action::HistoryOpen),
            ("re-download", Action::HistoryRetry),
            ("retry failed", Action::HistoryRetryFailed),
            ("filter", Action::HistoryFilter),
            ("remove", Action::HistoryRemove),
            ("close", Action::Back),
        ],
        AppState::Prefs => vec![("close", Action::Back)],
        AppState::Shortcuts => vec![("back", Action::Back)],
        AppState::ProfileName => vec![("back", Action::Back), ("save", Action::Confirm)],
        AppState::Monitor => vec![
            ("add feed", Action::MonitorAdd),
            ("check", Action::MonitorCheck),
            ("new videos", Action::MonitorView),
            ("download", Action::MonitorDownload),
            ("close", Action::Back),
        ],
        AppState::MonitorInput => vec![("back", Action::Back), ("add", Action::Confirm)],
        AppState::Stats => vec![("close", Action::Back)],
    };
    if !matches!(
        state,
        AppState::History
            | AppState::Queue
            | AppState::FetchingMetadata
            | AppState::Prefs
            | AppState::Stats
            | AppState::Monitor
            | AppState::Shortcuts
            | AppState::ProfileName
            | AppState::MonitorInput
    ) {
        buttons.push(("history".to_string(), Action::History));
    }
    buttons.extend(
        per_state
            .into_iter()
            .map(|(label, action)| (label.to_string(), action)),
    );

    let row = Rect {
        x: area.x,
        y: area.y + 1,
        width: area.width,
        height: 1,
    };

    f.render_widget(
        Block::default()
            .borders(Borders::TOP)
            .border_style(Style::default().fg(border_colour())),
        area,
    );

    let widths: Vec<u16> = buttons
        .iter()
        .map(|(label, _)| label.chars().count() as u16 + 2)
        .collect();
    let buttons_width: u16 = widths.iter().sum::<u16>() + buttons.len().saturating_sub(1) as u16;
    let mut x = row.x + row.width.saturating_sub(buttons_width);

    for ((label, action), width) in buttons.iter().zip(widths.iter()) {
        let rect = Rect {
            x,
            y: row.y,
            width: *width,
            height: 1,
        };
        let style = if ui.is_hovered(*action) {
            Style::default()
                .fg(Color::Black)
                .bg(accent())
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(accent_soft()).bg(chip_bg())
        };
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(format!(" {} ", label), style))),
            rect,
        );
        ui.add(rect, *action);
        x = x.saturating_add(width + 1);
    }

    let mut spans: Vec<Span> = Vec::new();
    for (label, text) in hints {
        spans.extend(key_hint(label, text));
        spans.push(Span::raw(" "));
    }
    let hints_area = Rect {
        x: row.x,
        y: row.y,
        width: row.width.saturating_sub(buttons_width + 1),
        height: 1,
    };
    f.render_widget(Paragraph::new(Line::from(spans)), hints_area);
}

/// First and last visible row for a windowed list.
fn window(selected: usize, total: usize, height: usize) -> (usize, usize) {
    if height == 0 || total == 0 {
        return (0, 0);
    }
    if total <= height {
        return (0, total);
    }
    let start = selected.saturating_sub(height / 2).min(total - height);
    (start, start + height)
}

fn render_rows(
    f: &mut ratatui::Frame,
    area: Rect,
    title: String,
    right_title: Option<String>,
    rows: Vec<Line<'static>>,
    selected: Option<usize>,
    ui: &mut UiHits,
) {
    let mut block = panel(title);
    if let Some(right) = right_title {
        block = block.title(
            Line::from(Span::styled(
                format!("{} ", right),
                Style::default().fg(muted()),
            ))
            .alignment(Alignment::Right),
        );
    }
    let inner = block.inner(area);
    let total = rows.len();

    let mut items: Vec<ListItem> = Vec::new();
    if total == 0 {
        items.push(ListItem::new(Line::from(Span::styled(
            "  nothing here yet",
            Style::default().fg(muted()),
        ))));
    } else {
        let sel = selected.unwrap_or(0);
        let (start, end) = window(sel, total, (inner.height as usize).max(1));
        for (offset, row) in rows[start..end].iter().enumerate() {
            let index = start + offset;
            let is_selected = selected == Some(index);
            let row_rect = Rect {
                x: inner.x,
                y: inner.y + offset as u16,
                width: inner.width,
                height: 1,
            };
            ui.add(row_rect, Action::Row(index));

            let mut spans: Vec<Span> = Vec::with_capacity(row.spans.len() + 1);
            spans.push(Span::styled(
                if is_selected { "▸ " } else { "  " },
                Style::default().fg(accent()),
            ));
            spans.extend(row.spans.iter().cloned());

            let mut item = ListItem::new(Line::from(spans));
            if is_selected {
                item = item.style(Style::default().bg(chip_bg()));
            } else if ui.is_hovered(Action::Row(index)) {
                item = item.style(Style::default().bg(hover_bg()));
            }
            items.push(item);
        }
    }

    f.render_widget(List::new(items).block(block), area);
}

fn render_options(
    f: &mut ratatui::Frame,
    area: Rect,
    title: &str,
    options: &[&str],
    descriptions: &[&str],
    selected: usize,
    ui: &mut UiHits,
) {
    let parts = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(4), Constraint::Length(3)])
        .split(area);

    let rows: Vec<Line<'static>> = options
        .iter()
        .enumerate()
        .map(|(index, label)| {
            let active = index == selected;
            Line::from(vec![
                Span::styled(
                    if active { "● " } else { "○ " },
                    Style::default().fg(if active { accent() } else { muted() }),
                ),
                Span::styled(
                    (*label).to_string(),
                    if active {
                        Style::default().fg(text_colour()).add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(muted())
                    },
                ),
            ])
        })
        .collect();

    let right = format!("{}/{}", selected + 1, options.len());
    render_rows(
        f,
        parts[0],
        title.to_string(),
        Some(right),
        rows,
        Some(selected),
        ui,
    );

    let description = descriptions.get(selected).copied().unwrap_or_default();
    let detail = Paragraph::new(Line::from(vec![
        Span::styled(" why · ", Style::default().fg(accent_soft())),
        Span::styled(description.to_string(), Style::default().fg(muted())),
    ]))
    .wrap(Wrap { trim: false })
    .block(panel(" Selection detail ".to_string()));
    f.render_widget(detail, parts[1]);
}

fn render_input_panel(
    f: &mut ratatui::Frame,
    area: Rect,
    title: &str,
    value: &str,
    placeholder: &str,
) {
    let line = if value.is_empty() {
        Line::from(vec![
            Span::styled(
                placeholder.to_string(),
                Style::default().fg(muted()).add_modifier(Modifier::ITALIC),
            ),
            Span::styled("▏", Style::default().fg(accent())),
        ])
    } else {
        Line::from(vec![
            Span::styled(value.to_string(), Style::default().fg(text_colour())),
            Span::styled("▏", Style::default().fg(accent())),
        ])
    };

    f.render_widget(Paragraph::new(line).block(panel(title.to_string())), area);
}

fn ui(f: &mut ratatui::Frame, app: &mut App) {
    ui_frame(f, app);
    if app.deps_open {
        render_missing_deps(f, app);
    }
}

/// The missing-dependency panel: what is absent, what it is for, and the
/// command that installs it. Drawn over the whole interface so it cannot be
/// missed, and dismissed with Enter before anything else works.
fn render_missing_deps(f: &mut ratatui::Frame, app: &App) {
    let screen = f.size();
    let width = screen.width.saturating_sub(8).clamp(30, 88);
    let wanted = (app.missing_deps.len() as u16) * 4 + 7;
    let height = wanted.min(screen.height.saturating_sub(2)).max(7);
    let area = Rect {
        x: screen.x + screen.width.saturating_sub(width) / 2,
        y: screen.y + screen.height.saturating_sub(height) / 2,
        width,
        height,
    };
    f.render_widget(Clear, area);

    let mut lines: Vec<Line<'static>> = vec![
        Line::from(Span::styled(
            "Some dependencies are missing",
            Style::default()
                .fg(warn_colour())
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            "They could not be installed automatically. Install them, then restart.",
            Style::default().fg(muted()),
        )),
    ];
    for dep in &app.missing_deps {
        lines.push(Line::from(""));
        lines.push(Line::from(vec![
            Span::styled("! ", Style::default().fg(warn_colour())),
            Span::styled(
                dep.name,
                Style::default()
                    .fg(text_colour())
                    .add_modifier(Modifier::BOLD),
            ),
        ]));
        lines.push(Line::from(Span::styled(
            format!("  {}", dep.what),
            Style::default().fg(muted()),
        )));
        lines.push(Line::from(vec![
            Span::styled("  run: ", Style::default().fg(muted())),
            Span::styled(dep.install, Style::default().fg(ok_colour())),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "Press Enter to carry on anyway",
        Style::default().fg(muted()),
    )));

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(warn_colour()))
        .title(Span::styled(
            " dependencies ",
            Style::default()
                .fg(warn_colour())
                .add_modifier(Modifier::BOLD),
        ));
    f.render_widget(
        Paragraph::new(lines)
            .block(block)
            .wrap(Wrap { trim: false }),
        area,
    );
}

fn ui_frame(f: &mut ratatui::Frame, app: &mut App) {
    app.tick = app.tick.wrapping_add(1);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .margin(1)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(8),
            Constraint::Length(2),
        ])
        .split(f.size());

    let mut ui_hits = UiHits {
        areas: Vec::new(),
        hovered: app.hovered,
    };
    render_top_bar(f, chunks[0], app, &mut ui_hits);
    let body = chunks[1];

    match app.state {
        AppState::SelectDirectory => {
            let rows: Vec<Line<'static>> = app
                .dir_entries
                .iter()
                .map(|path| {
                    let name = path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string();
                    Line::from(vec![
                        Span::styled("dir  ", Style::default().fg(border_colour())),
                        Span::styled(format!("{}/", name), Style::default().fg(text_colour())),
                    ])
                })
                .collect();

            let total = rows.len();
            let selected = if total == 0 {
                None
            } else {
                Some(app.dir_selected_index)
            };
            let title = if app.dir_purpose {
                format!(" Default download folder: {} ", app.current_dir.display())
            } else {
                format!(" Save files to: {} ", app.current_dir.display())
            };
            render_rows(
                f,
                body,
                title,
                Some(format!("{} folders", total)),
                rows,
                selected,
                &mut ui_hits,
            );
        }
        AppState::History => {
            let parts = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(3), Constraint::Min(4)])
                .split(body);

            let status = history_only_label(app.history_only);
            let title = if app.history_note.is_empty() {
                format!(" Search history · showing {} ", status)
            } else {
                format!(
                    " Search history · {} · showing {} ",
                    app.history_note, status
                )
            };
            render_input_panel(
                f,
                parts[0],
                &title,
                &app.history_filter,
                "type to filter by title, file or folder",
            );

            let indices = filtered_history(app);
            let rows: Vec<Line<'static>> = indices
                .iter()
                .map(|index| {
                    let entry = &app.history[*index];
                    let (mark, colour) = if entry.ok {
                        ("✓ ", ok_colour())
                    } else {
                        ("✗ ", accent())
                    };
                    let detail = if entry.ok {
                        if entry.file_exists() {
                            entry.path.clone()
                        } else {
                            format!("{} (file no longer on disk)", entry.path)
                        }
                    } else {
                        entry.error.clone()
                    };
                    Line::from(vec![
                        Span::styled(mark, Style::default().fg(colour)),
                        Span::styled(entry.title.clone(), Style::default().fg(text_colour())),
                        Span::styled(format!("  {}", detail), Style::default().fg(muted())),
                        Span::styled(
                            format!("  {}", history::ago(entry.when)),
                            Style::default().fg(accent_soft()),
                        ),
                    ])
                })
                .collect();

            let total = rows.len();
            let selected = if total == 0 {
                None
            } else {
                Some(app.history_selected.min(total - 1))
            };
            render_rows(
                f,
                parts[1],
                format!(" {} matching entries ", total),
                Some(format!("{} in history", app.history.len())),
                rows,
                selected,
                &mut ui_hits,
            );
        }
        AppState::SelectCookies => render_options(
            f,
            body,
            "Send YouTube cookies from which browser?",
            &COOKIE_OPTIONS,
            &COOKIE_DESCRIPTIONS,
            app.cookie_choice,
            &mut ui_hits,
        ),
        AppState::InputQuery => {
            let parts = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(3), Constraint::Min(4)])
                .split(body);

            render_input_panel(
                f,
                parts[0],
                " Video / playlist URL or search term ",
                &app.query_input,
                "paste a link, or type something to search",
            );

            let has_error = !app.status_message.is_empty();
            let text = if has_error {
                app.status_message.clone()
            } else {
                format!(
                    "Saving to {}\nSeveral links can be comma separated. One playlist link is expanded into selectable items.",
                    app.current_dir.display()
                )
            };
            let status = Paragraph::new(text)
                .wrap(Wrap { trim: true })
                .style(if has_error {
                    Style::default().fg(accent())
                } else {
                    Style::default().fg(muted())
                })
                .block(panel(
                    if has_error { " Error " } else { " Ready " }.to_string(),
                ));
            f.render_widget(status, parts[1]);
        }
        AppState::FetchingMetadata => {
            if app.fetch_done.load(Ordering::Relaxed) {
                let count = app.fetched_videos.lock().map(|v| v.len()).unwrap_or(0);
                if count == 0 {
                    app.status_message = last_error(&app.logs);
                    app.state = AppState::InputQuery;
                } else {
                    app.video_selected_index = 0;
                    app.status_message.clear();
                    app.state = AppState::SelectVideos;
                }
            }

            let frames = ["◐", "◓", "◑", "◒"];
            let frame = frames[((app.tick / 4) % 4) as usize];
            let parts = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Percentage(40),
                    Constraint::Length(3),
                    Constraint::Percentage(40),
                ])
                .split(body);
            let info = Paragraph::new(Line::from(vec![
                Span::styled(format!(" {} ", frame), Style::default().fg(accent())),
                Span::styled(
                    "asking yt-dlp what is behind this link…",
                    Style::default().fg(text_colour()),
                ),
            ]))
            .block(panel(" Metadata lookup ".to_string()));
            f.render_widget(info, parts[1]);
        }
        AppState::SelectVideos => {
            let mut rows: Vec<Line<'static>> = Vec::new();
            let mut total = 0usize;
            let mut selected_count = 0usize;

            if let Ok(videos) = app.fetched_videos.lock() {
                total = videos.len();
                selected_count = videos.iter().filter(|v| v.selected).count();
                rows = videos
                    .iter()
                    .map(|video| {
                        Line::from(vec![
                            Span::styled(
                                if video.selected { "✓ " } else { "· " },
                                Style::default().fg(if video.selected { ok_colour() } else { muted() }),
                            ),
                            Span::styled(video.title.clone(), Style::default().fg(text_colour())),
                            Span::styled(
                                format!("   {}", video.uploader),
                                Style::default().fg(muted()),
                            ),
                            Span::styled(
                                format!("  {}", video.duration),
                                Style::default().fg(accent_soft()),
                            ),
                        ])
                    })
                    .collect();
            }

            let selected = if total == 0 {
                None
            } else {
                Some(app.video_selected_index)
            };
            render_rows(
                f,
                body,
                format!(" Videos · {} of {} selected ", selected_count, total),
                Some(format!("{} items", total)),
                rows,
                selected,
                &mut ui_hits,
            );
        }
        AppState::SelectFolderStructure => render_options(
            f,
            body,
            "How should folders be organised?",
            &app.folder_structures,
            &FOLDER_DESCRIPTIONS,
            app.folder_structure_index,
            &mut ui_hits,
        ),
        AppState::InputCustomFolder => {
            let parts = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(3), Constraint::Min(4)])
                .split(body);

            render_input_panel(
                f,
                parts[0],
                " Custom subfolder name ",
                &app.custom_folder_input,
                "type a folder name",
            );

            let preview = format!("{}/<title>.mp4", app.custom_folder_input.trim());
            let note = Paragraph::new(Line::from(vec![
                Span::styled(" path preview · ", Style::default().fg(accent_soft())),
                Span::styled(preview, Style::default().fg(muted())),
            ]))
            .wrap(Wrap { trim: true })
            .block(panel(" Where the files land ".to_string()));
            f.render_widget(note, parts[1]);
        }
        AppState::SelectPrefixOption => render_options(
            f,
            body,
            "Add something in front of the title?",
            &app.prefix_options,
            &PREFIX_DESCRIPTIONS,
            app.prefix_option_index,
            &mut ui_hits,
        ),
        AppState::SelectExtrasOption => render_options(
            f,
            body,
            "Subtitles and chapters",
            &app.extras_options,
            &EXTRAS_DESCRIPTIONS,
            app.extras_option_index,
            &mut ui_hits,
        ),
        AppState::SelectFormat => render_options(
            f,
            body,
            "Container / audio format",
            &app.formats,
            &formats::CONTAINER_DESCRIPTIONS,
            app.format_index,
            &mut ui_hits,
        ),
        AppState::SelectQuality => render_options(
            f,
            body,
            if formats::is_audio(app.format_index) {
                "Audio bitrate"
            } else {
                "Resolution"
            },
            &app.qualities,
            &quality_descriptions(app),
            app.quality_index,
            &mut ui_hits,
        ),
        AppState::SelectVideoCodec => {
            let labels: Vec<&'static str> = app
                .vcodec_options
                .iter()
                .map(|index| formats::VIDEO_CODECS[*index])
                .collect();
            let descriptions: Vec<&'static str> = app
                .vcodec_options
                .iter()
                .map(|index| formats::VIDEO_CODEC_DESCRIPTIONS[*index])
                .collect();
            render_options(
                f,
                body,
                "Video codec",
                &labels,
                &descriptions,
                app.vcodec_index,
                &mut ui_hits,
            );
        }
        AppState::SelectAudioCodec => {
            let labels: Vec<&'static str> = app
                .acodec_options
                .iter()
                .map(|index| formats::AUDIO_CODECS[*index])
                .collect();
            let descriptions: Vec<&'static str> = app
                .acodec_options
                .iter()
                .map(|index| formats::AUDIO_CODEC_DESCRIPTIONS[*index])
                .collect();
            render_options(
                f,
                body,
                "Audio codec",
                &labels,
                &descriptions,
                app.acodec_index,
                &mut ui_hits,
            );
        }
        AppState::Estimate => {
            let choice = format_choice(app);
            let plan = formats::plan(choice);
            let (rows, total) = {
                let guard = app.estimates.lock().unwrap_or_else(|e| e.into_inner());
                let mut rows = Vec::new();
                let mut total = 0u64;
                let mut known = false;
                let mut pending = 0usize;
                for estimate in guard.iter() {
                    let detail = if !estimate.done {
                        pending += 1;
                        "asking yt-dlp...".to_string()
                    } else if let Some(bytes) = estimate.bytes {
                        total += bytes;
                        known = true;
                        format!("~{}", stats::size_text(bytes))
                    } else {
                        "size unknown".to_string()
                    };
                    rows.push(Line::from(vec![
                        Span::styled(estimate.title.clone(), Style::default().fg(text_colour())),
                        Span::styled(format!("  {}", detail), Style::default().fg(muted())),
                    ]));
                }
                let total = if known {
                    if pending > 0 {
                        format!(
                            "known so far ~{} · {} still asking",
                            stats::size_text(total),
                            pending
                        )
                    } else {
                        format!("total ~{}", stats::size_text(total))
                    }
                } else if pending > 0 {
                    "measuring...".to_string()
                } else {
                    "total unknown".to_string()
                };
                (rows, total)
            };
            render_rows(
                f,
                body,
                format!(" Estimated size · {} ", plan.summary(&choice)),
                Some(total),
                rows,
                None,
                &mut ui_hits,
            );
        }
        AppState::Queue => {
            let (rows, total, running, max_concurrent, done, failed, log_rows, log_lines) = {
                let state = app.queue.lock().unwrap_or_else(|e| e.into_inner());
                let total = state.jobs.len();
                let running = state
                    .jobs
                    .iter()
                    .filter(|job| job.state == queue::JobState::Running)
                    .count();
                let done = state
                    .jobs
                    .iter()
                    .filter(|job| job.state == queue::JobState::Done)
                    .count();
                let failed = state
                    .jobs
                    .iter()
                    .filter(|job| {
                        matches!(
                            job.state,
                            queue::JobState::Failed | queue::JobState::Canceled
                        )
                    })
                    .count();

                let rows: Vec<Line<'static>> = state
                    .jobs
                    .iter()
                    .map(|job| {
                        let (colour, mark) = match job.state {
                            queue::JobState::Queued => (muted(), "· "),
                            queue::JobState::Running => (accent(), "▶ "),
                            queue::JobState::Paused => (accent_soft(), "‖ "),
                            queue::JobState::Done => (ok_colour(), "✓ "),
                            queue::JobState::Failed => (accent(), "✗ "),
                            queue::JobState::Canceled => (muted(), "× "),
                        };
                        Line::from(vec![
                            Span::styled(mark, Style::default().fg(colour)),
                            Span::styled(
                                format!("{:<8}", job.state.label()),
                                Style::default().fg(colour),
                            ),
                            Span::styled(job.spec.title.clone(), Style::default().fg(text_colour())),
                            Span::styled(
                                format!("  {}", job.summary()),
                                Style::default().fg(muted()),
                            ),
                        ])
                    })
                    .collect();

                let selected_log = state
                    .jobs
                    .get(app.queue_selected)
                    .map(|job| Arc::clone(&job.log));
                let (log_rows, log_lines) = match selected_log {
                    Some(log) => {
                        let lines = log.lock().unwrap_or_else(|e| e.into_inner());
                        let rows: Vec<Line<'static>> = lines
                            .iter()
                            .rev()
                            .take(300)
                            .rev()
                            .map(|line| {
                                let style = if line.starts_with("ERR:") {
                                    Style::default().fg(accent())
                                } else if line.starts_with("WARN:") {
                                    Style::default().fg(warn_colour())
                                } else if line.starts_with("[download]") {
                                    Style::default().fg(muted())
                                } else if line.starts_with('[') {
                                    Style::default().fg(accent_soft())
                                } else {
                                    Style::default().fg(text_colour())
                                };
                                Line::from(Span::styled(line.clone(), style))
                            })
                            .collect();
                        (rows, lines.len())
                    }
                    None => (Vec::new(), 0),
                };

                (
                    rows,
                    total,
                    running,
                    state.max_concurrent,
                    done,
                    failed,
                    log_rows,
                    log_lines,
                )
            };

            let parts = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Percentage(55), Constraint::Min(5)])
                .split(body);

            let selected = if total == 0 {
                None
            } else {
                Some(app.queue_selected)
            };
            render_rows(
                f,
                parts[0],
                format!(
                    " Queue · {} jobs · {} running (max {}) ",
                    total, running, max_concurrent
                ),
                Some(format!("{} done · {} failed", done, failed)),
                rows,
                selected,
                &mut ui_hits,
            );
            render_rows(
                f,
                parts[1],
                " Selected job log ".to_string(),
                Some(format!("{} lines", log_lines)),
                log_rows,
                None,
                &mut ui_hits,
            );
        }
        AppState::Prefs => {
            let lines = prefs_lines(app);
            let rows: Vec<Line<'static>> = lines
                .iter()
                .map(|line| {
                    Line::from(vec![
                        Span::styled(format!("{:<18}", line.label), Style::default().fg(muted())),
                        Span::styled(
                            line.value.clone(),
                            Style::default()
                                .fg(text_colour())
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(format!("   {}", line.note), Style::default().fg(muted())),
                    ])
                })
                .collect();
            let total = rows.len();
            let selected = if total == 0 {
                None
            } else {
                Some(app.prefs_selected.min(total - 1))
            };
            let parts = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(4), Constraint::Length(3)])
                .split(body);
            render_rows(
                f,
                parts[0],
                format!(" Preferences · saved to {} ", prefs::path().display()),
                Some(format!("{}/{}", selected.unwrap_or(0) + 1, total)),
                rows,
                selected,
                &mut ui_hits,
            );
            let note = if app.prefs_note.is_empty() {
                "←/→ change a value · Enter opens the row · Del removes a profile".to_string()
            } else {
                app.prefs_note.clone()
            };
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(note, Style::default().fg(muted()))))
                    .wrap(Wrap { trim: true })
                    .block(panel(" Notes ".to_string())),
                parts[1],
            );
        }
        AppState::Shortcuts => {
            let rows: Vec<Line<'static>> = prefs::Shortcut::ALL
                .iter()
                .map(|shortcut| {
                    Line::from(vec![
                        Span::styled(
                            format!(" {} ", app.prefs.shortcuts.get(*shortcut)),
                            Style::default()
                                .fg(Color::Black)
                                .bg(accent())
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            format!("  {:<22}", shortcut.label()),
                            Style::default().fg(text_colour()),
                        ),
                        Span::styled(
                            format!(" default {}", shortcut.default_key()),
                            Style::default().fg(muted()),
                        ),
                    ])
                })
                .collect();
            let total = prefs::Shortcut::ALL.len();
            let selected = app.shortcut_selected.min(total - 1);
            let parts = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(4), Constraint::Length(3)])
                .split(body);
            let title = if app.capturing_shortcut {
                " Keyboard shortcuts · press the new key… ".to_string()
            } else {
                " Keyboard shortcuts · Enter to rebind ".to_string()
            };
            render_rows(
                f,
                parts[0],
                title,
                Some(format!("{}/{}", selected + 1, total)),
                rows,
                Some(selected),
                &mut ui_hits,
            );
            let note = if app.prefs_note.is_empty() {
                "A key opens its panel from any screen except where text is being typed."
                    .to_string()
            } else {
                app.prefs_note.clone()
            };
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(note, Style::default().fg(muted()))))
                    .wrap(Wrap { trim: true })
                    .block(panel(" Keys ".to_string())),
                parts[1],
            );
        }
        AppState::ProfileName => {
            let parts = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(3), Constraint::Min(4)])
                .split(body);
            render_input_panel(
                f,
                parts[0],
                " Name the profile ",
                &app.profile_name_input,
                "type a profile name",
            );
            let choice = format_choice(app);
            let plan = formats::plan(choice);
            let note = format!(
                "{} · {} · {}",
                plan.summary(&choice),
                app.folder_structures
                    .get(app.folder_structure_index)
                    .copied()
                    .unwrap_or("No subfolder"),
                app.extras_options
                    .get(app.extras_option_index)
                    .copied()
                    .unwrap_or("None"),
            );
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(note, Style::default().fg(muted()))))
                    .wrap(Wrap { trim: true })
                    .block(panel(" What the profile stores ".to_string())),
                parts[1],
            );
        }
        AppState::Monitor => {
            let parts = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(4), Constraint::Length(3)])
                .split(body);

            if app.monitor_view == 0 {
                let rows: Vec<Line<'static>> = app
                    .feeds
                    .iter()
                    .map(|feed| {
                        let new = feed.pending.len();
                        let when = if feed.last_check == 0 {
                            "never checked".to_string()
                        } else {
                            format!("checked {}", history::ago(feed.last_check))
                        };
                        let detail = if feed.last_error.is_empty() {
                            format!("{} · {} new", feed.kind, new)
                        } else {
                            feed.last_error.clone()
                        };
                        Line::from(vec![
                            Span::styled(
                                if new > 0 { "● " } else { "○ " },
                                Style::default().fg(if new > 0 { accent() } else { muted() }),
                            ),
                            Span::styled(feed.name.clone(), Style::default().fg(text_colour())),
                            Span::styled(
                                format!("  {}", detail),
                                Style::default().fg(if feed.last_error.is_empty() {
                                    muted()
                                } else {
                                    accent()
                                }),
                            ),
                            Span::styled(format!("  {}", when), Style::default().fg(accent_soft())),
                        ])
                    })
                    .collect();
                let total = rows.len();
                let selected = if total == 0 {
                    None
                } else {
                    Some(app.monitor_selected.min(total - 1))
                };
                render_rows(
                    f,
                    parts[0],
                    format!(
                        " Watching · {} feed{} ",
                        total,
                        if total == 1 { "" } else { "s" }
                    ),
                    Some(if app.monitor_checking.load(Ordering::Relaxed) {
                        "checking…".to_string()
                    } else {
                        "Enter checks".to_string()
                    }),
                    rows,
                    selected,
                    &mut ui_hits,
                );
            } else {
                let feed = app.feeds.get(app.monitor_selected);
                let mut rows: Vec<Line<'static>> = Vec::new();
                if let Some(feed) = feed {
                    for video in &feed.pending {
                        let already = already_downloaded(&app.history, &app.queue, &video.url, &video.title);
                        rows.push(Line::from(vec![
                            Span::styled(
                                if video.selected { "✓ " } else { "· " },
                                Style::default().fg(if video.selected {
                                    ok_colour()
                                } else {
                                    muted()
                                }),
                            ),
                            Span::styled(video.title.clone(), Style::default().fg(text_colour())),
                            Span::styled(
                                format!("  found {}", history::ago(video.found)),
                                Style::default().fg(accent_soft()),
                            ),
                            Span::styled(
                                if already {
                                    "  already downloaded".to_string()
                                } else {
                                    String::new()
                                },
                                Style::default().fg(ok_colour()),
                            ),
                        ]));
                    }
                }
                let total = rows.len();
                let selected = if total == 0 {
                    None
                } else {
                    Some(app.monitor_pending_selected.min(total - 1))
                };
                render_rows(
                    f,
                    parts[0],
                    format!(
                        " New uploads · {} ",
                        feed.map(|feed| feed.name.clone()).unwrap_or_default()
                    ),
                    Some(format!("{} new", total)),
                    rows,
                    selected,
                    &mut ui_hits,
                );
            }

            let note = if app.monitor_note.is_empty() {
                "Enter checks the highlighted feed · Tab lists the uploads it found".to_string()
            } else {
                app.monitor_note.clone()
            };
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(note, Style::default().fg(muted()))))
                    .wrap(Wrap { trim: true })
                    .block(panel(" Watch list ".to_string())),
                parts[1],
            );
        }
        AppState::MonitorInput => {
            let parts = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(3), Constraint::Min(4)])
                .split(body);
            render_input_panel(
                f,
                parts[0],
                " Channel or playlist link to watch ",
                &app.monitor_input,
                "paste a channel, playlist or feed link",
            );
            let note = "Checking a feed only lists its uploads; nothing downloads until you ask.";
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    note.to_string(),
                    Style::default().fg(muted()),
                )))
                .wrap(Wrap { trim: true })
                .block(panel(" Watch list ".to_string())),
                parts[1],
            );
        }
        AppState::Stats => {
            let rows = stats_lines(app);
            let total = rows.len();
            render_rows(
                f,
                body,
                " Download statistics ".to_string(),
                Some(format!("{} lines", total)),
                rows,
                None,
                &mut ui_hits,
            );
        }
    }

    render_footer(f, chunks[2], app, &mut ui_hits);
    app.hit_areas = ui_hits.areas;
}

// ---------------------------------------------------------------------------
// Preferences, profiles and shortcuts
// ---------------------------------------------------------------------------

impl App {
    /// Keys are only shortcuts where nothing is being typed.
    fn shortcuts_allowed(&self) -> bool {
        !matches!(
            self.state,
            AppState::InputQuery
                | AppState::InputCustomFolder
                | AppState::FetchingMetadata
                | AppState::History
                | AppState::MonitorInput
                | AppState::Shortcuts
        )
    }

    /// Applies the saved defaults: theme, start folder, format and extras.
    fn apply_prefs(&mut self) {
        prefs::set_theme(self.prefs.theme);
        if !self.prefs.default_dir.is_empty() {
            let dir = PathBuf::from(&self.prefs.default_dir);
            if dir.is_dir() {
                self.current_dir = dir;
            }
        }
        self.format_index = self.prefs.container.min(self.formats.len().saturating_sub(1));
        apply_container_choice(self);
        self.quality_index = self
            .prefs
            .quality
            .min(self.qualities.len().saturating_sub(1));
        self.vcodec_index = self
            .vcodec_options
            .iter()
            .position(|codec| *codec == self.prefs.vcodec)
            .unwrap_or(0);
        self.acodec_index = self
            .acodec_options
            .iter()
            .position(|codec| *codec == self.prefs.acodec)
            .unwrap_or(0);
        self.extras_option_index = self
            .prefs
            .extras
            .min(self.extras_options.len().saturating_sub(1));
    }
}

/// Panels are not steps of the wizard; opening one leaves the screen below it
/// where it was.
fn is_panel(state: AppState) -> bool {
    matches!(state, AppState::Prefs | AppState::Stats | AppState::Monitor)
}

fn open_shortcut(app: &mut App, shortcut: prefs::Shortcut) {
    match shortcut {
        prefs::Shortcut::Cookies => {
            if app.state == AppState::SelectCookies {
                app.go_back();
            } else {
                open_cookies(app);
            }
        }
        prefs::Shortcut::History => open_history(app),
        prefs::Shortcut::Prefs => open_panel(app, AppState::Prefs),
        prefs::Shortcut::Stats => open_panel(app, AppState::Stats),
        prefs::Shortcut::Monitor => open_panel(app, AppState::Monitor),
    }
}

fn open_panel(app: &mut App, panel: AppState) {
    if app.state == panel {
        app.go_back();
        return;
    }
    if !is_panel(app.state) {
        app.panel_return = app.state;
    }
    app.state = panel;
    match panel {
        AppState::Prefs => {
            app.prefs_selected = 0;
            app.prefs_note.clear();
        }
        AppState::Monitor => {
            app.monitor_selected = 0;
            app.monitor_pending_selected = 0;
            app.monitor_view = 0;
            app.monitor_note.clear();
        }
        _ => {}
    }
}

fn bind_shortcut(app: &mut App, key: char) {
    let key = key.to_ascii_lowercase();
    let Some(action) = prefs::Shortcut::ALL.get(app.shortcut_selected).copied() else {
        return;
    };
    if let Some(owner) = app.prefs.shortcuts.action_for(key)
        && owner != action {
            app.prefs_note = format!("{} already opens {}", key, owner.label());
            app.capturing_shortcut = false;
            return;
        }
    app.prefs.shortcuts.set(action, key);
    prefs::save(&app.prefs);
    app.prefs_note = format!("{} now opens {}", key, action.label());
    app.capturing_shortcut = false;
}

fn reset_shortcut(app: &mut App) {
    let Some(action) = prefs::Shortcut::ALL.get(app.shortcut_selected).copied() else {
        return;
    };
    let default = action.default_key();
    app.prefs.shortcuts.set(action, default);
    prefs::save(&app.prefs);
    app.prefs_note = format!("{} is back on {}", action.label(), default);
}

/// One row of the preferences screen.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PrefsRow {
    DefaultDir,
    Container,
    Quality,
    VideoCodec,
    AudioCodec,
    Extras,
    Theme,
    Shortcuts,
    SaveProfile,
    Profile(usize),
}

fn prefs_rows(app: &App) -> Vec<PrefsRow> {
    let mut rows = vec![
        PrefsRow::DefaultDir,
        PrefsRow::Container,
        PrefsRow::Quality,
    ];
    if !formats::is_audio(app.format_index) {
        rows.push(PrefsRow::VideoCodec);
        rows.push(PrefsRow::AudioCodec);
    }
    rows.push(PrefsRow::Extras);
    rows.push(PrefsRow::Theme);
    rows.push(PrefsRow::Shortcuts);
    rows.push(PrefsRow::SaveProfile);
    for index in 0..app.prefs.profiles.len() {
        rows.push(PrefsRow::Profile(index));
    }
    rows
}

/// What one line of the preferences screen shows.
struct PrefsLine {
    label: &'static str,
    value: String,
    note: String,
}

fn prefs_lines(app: &App) -> Vec<PrefsLine> {
    prefs_rows(app)
        .into_iter()
        .map(|row| match row {
            PrefsRow::DefaultDir => PrefsLine {
                label: "Download folder",
                value: if app.prefs.default_dir.is_empty() {
                    "ask every run".to_string()
                } else {
                    app.prefs.default_dir.clone()
                },
                note: "Enter picks the folder new downloads start in".to_string(),
            },
            PrefsRow::Container => PrefsLine {
                label: "Format",
                value: formats::CONTAINERS
                    .get(app.format_index)
                    .copied()
                    .unwrap_or("MP4")
                    .to_string(),
                note: "MP4, MKV, WebM or an audio-only format".to_string(),
            },
            PrefsRow::Quality => PrefsLine {
                label: if formats::is_audio(app.format_index) {
                    "Bitrate"
                } else {
                    "Resolution"
                },
                value: app
                    .qualities
                    .get(app.quality_index)
                    .copied()
                    .unwrap_or("Best available")
                    .to_string(),
                note: "Used by every new download".to_string(),
            },
            PrefsRow::VideoCodec => PrefsLine {
                label: "Video codec",
                value: formats::VIDEO_CODECS
                    .get(app.vcodec_options.get(app.vcodec_index).copied().unwrap_or(0))
                    .copied()
                    .unwrap_or("Any codec")
                    .to_string(),
                note: "Only the codecs this container can hold".to_string(),
            },
            PrefsRow::AudioCodec => PrefsLine {
                label: "Audio codec",
                value: formats::AUDIO_CODECS
                    .get(app.acodec_options.get(app.acodec_index).copied().unwrap_or(0))
                    .copied()
                    .unwrap_or("Any codec")
                    .to_string(),
                note: "Only the codecs this container can hold".to_string(),
            },
            PrefsRow::Extras => PrefsLine {
                label: "Extras",
                value: app
                    .extras_options
                    .get(app.extras_option_index)
                    .copied()
                    .unwrap_or("None")
                    .to_string(),
                note: "Subtitles and chapters, embedded on every download".to_string(),
            },
            PrefsRow::Theme => PrefsLine {
                label: "Theme",
                value: prefs::theme_name(app.prefs.theme).to_string(),
                note: "Colours of the whole interface".to_string(),
            },
            PrefsRow::Shortcuts => PrefsLine {
                label: "Keyboard shortcuts",
                value: "customize".to_string(),
                note: "The keys that open each panel".to_string(),
            },
            PrefsRow::SaveProfile => PrefsLine {
                label: "Save as profile",
                value: "new profile".to_string(),
                note: "Stores the current format, layout and extras under a name".to_string(),
            },
            PrefsRow::Profile(index) => {
                let profile = &app.prefs.profiles[index];
                let choice = formats::Choice {
                    container: profile.container,
                    quality: profile.quality,
                    vcodec: profile.vcodec,
                    acodec: profile.acodec,
                };
                PrefsLine {
                    label: "Profile",
                    value: profile.name.clone(),
                    note: formats::plan(choice).summary(&choice),
                }
            }
        })
        .collect()
}

fn prefs_activate_current(app: &mut App) {
    let index = app.prefs_selected;
    prefs_activate_index(app, index);
}

fn prefs_activate_index(app: &mut App, index: usize) {
    let Some(row) = prefs_rows(app).get(index).copied() else {
        return;
    };
    prefs_activate(app, row);
}

fn prefs_activate(app: &mut App, row: PrefsRow) {
    match row {
        PrefsRow::DefaultDir => {
            app.dir_purpose = true;
            app.prefs_note = "Pick the folder new downloads start in".to_string();
            app.state = AppState::SelectDirectory;
        }
        PrefsRow::Shortcuts => {
            app.shortcut_selected = 0;
            app.capturing_shortcut = false;
            app.state = AppState::Shortcuts;
        }
        PrefsRow::SaveProfile => {
            app.profile_name_input.clear();
            app.state = AppState::ProfileName;
        }
        PrefsRow::Profile(index) => apply_profile(app, index),
        change => prefs_cycle(app, change, true),
    }
}

fn prefs_cycle(app: &mut App, row: PrefsRow, forward: bool) {
    match row {
        PrefsRow::Container => {
            app.format_index = next_index(app.format_index, app.formats.len(), forward);
            apply_container_choice(app);
        }
        PrefsRow::Quality => {
            app.quality_index = next_index(app.quality_index, app.qualities.len(), forward);
        }
        PrefsRow::VideoCodec => {
            app.vcodec_index = next_index(app.vcodec_index, app.vcodec_options.len(), forward);
        }
        PrefsRow::AudioCodec => {
            app.acodec_index = next_index(app.acodec_index, app.acodec_options.len(), forward);
        }
        PrefsRow::Extras => {
            app.extras_option_index =
                next_index(app.extras_option_index, app.extras_options.len(), forward);
        }
        PrefsRow::Theme => {
            app.prefs.theme = next_index(app.prefs.theme, prefs::THEMES.len(), forward);
            prefs::set_theme(app.prefs.theme);
        }
        _ => return,
    }
    sync_prefs_from_wizard(app);
    prefs::save(&app.prefs);
}

/// Copies the wizard's picks into the saved preferences, so the next run starts
/// with the same format.
fn sync_prefs_from_wizard(app: &mut App) {
    app.prefs.container = app.format_index;
    app.prefs.quality = app.quality_index;
    app.prefs.vcodec = app
        .vcodec_options
        .get(app.vcodec_index)
        .copied()
        .unwrap_or(0);
    app.prefs.acodec = app
        .acodec_options
        .get(app.acodec_index)
        .copied()
        .unwrap_or(0);
    app.prefs.extras = app.extras_option_index;
    prefs::save(&app.prefs);
}

fn apply_profile(app: &mut App, index: usize) {
    let Some(profile) = app.prefs.profiles.get(index).cloned() else {
        return;
    };
    let choice = formats::Choice {
        container: profile.container,
        quality: profile.quality,
        vcodec: profile.vcodec,
        acodec: profile.acodec,
    };
    let summary = formats::plan(choice).summary(&choice);

    app.format_index = profile.container.min(app.formats.len().saturating_sub(1));
    apply_container_choice(app);
    app.quality_index = profile
        .quality
        .min(app.qualities.len().saturating_sub(1));
    app.vcodec_index = app
        .vcodec_options
        .iter()
        .position(|codec| *codec == profile.vcodec)
        .unwrap_or(0);
    app.acodec_index = app
        .acodec_options
        .iter()
        .position(|codec| *codec == profile.acodec)
        .unwrap_or(0);
    app.extras_option_index = profile.extras.min(app.extras_options.len().saturating_sub(1));
    app.folder_structure_index = profile
        .folder_structure
        .min(app.folder_structures.len().saturating_sub(1));
    app.prefix_option_index = profile.prefix.min(app.prefix_options.len().saturating_sub(1));
    sync_prefs_from_wizard(app);
    app.prefs_note = format!("Applied \"{}\" · {}", profile.name, summary);
}

fn save_profile(app: &mut App) {
    let name = app.profile_name_input.trim().to_string();
    if name.is_empty() {
        return;
    }
    let profile = prefs::Profile {
        name: name.clone(),
        container: app.format_index,
        quality: app.quality_index,
        vcodec: app
            .vcodec_options
            .get(app.vcodec_index)
            .copied()
            .unwrap_or(0),
        acodec: app
            .acodec_options
            .get(app.acodec_index)
            .copied()
            .unwrap_or(0),
        extras: app.extras_option_index,
        folder_structure: app.folder_structure_index,
        prefix: app.prefix_option_index,
    };
    if let Some(existing) = app
        .prefs
        .profiles
        .iter_mut()
        .find(|saved| saved.name.eq_ignore_ascii_case(&name))
    {
        *existing = profile;
    } else {
        app.prefs.profiles.push(profile);
    }
    prefs::save(&app.prefs);
    app.prefs_note = format!("Saved profile \"{}\"", name);
    app.profile_name_input.clear();
    let last = prefs_rows(app).len().saturating_sub(1);
    app.prefs_selected = last;
    app.state = AppState::Prefs;
}

fn prefs_remove_profile(app: &mut App) {
    let Some(PrefsRow::Profile(index)) = prefs_rows(app).get(app.prefs_selected).copied() else {
        app.prefs_note = "Highlight a profile to remove it".to_string();
        return;
    };
    if index < app.prefs.profiles.len() {
        let removed = app.prefs.profiles.remove(index);
        prefs::save(&app.prefs);
        app.prefs_note = format!("Removed profile \"{}\"", removed.name);
        app.prefs_selected = app.prefs_selected.saturating_sub(1);
    }
}

// ---------------------------------------------------------------------------
// Watch list
// ---------------------------------------------------------------------------

/// The queue entry for one video, using the wizard's current settings.
fn job_spec(app: &App, title: &str, url: &str, index: usize) -> queue::JobSpec {
    let plan = formats::plan(format_choice(app));
    let file_prefix = match app.prefix_option_index {
        1 => format!("{:02} - ", index + 1),
        2 => "%(upload_date)s_".to_string(),
        _ => String::new(),
    };
    let custom_folder_name = app.custom_folder_input.trim().to_string();
    let folder_prefix = match app.folder_structure_index {
        1 => "%(playlist_title,uploader)s/".to_string(),
        2 => "%(uploader)s/".to_string(),
        3 => "%(upload_date>%Y)s/".to_string(),
        4 if !custom_folder_name.is_empty() => format!("{}/", custom_folder_name),
        _ => String::new(),
    };

    queue::JobSpec {
        title: title.to_string(),
        url: url.to_string(),
        dir: app.current_dir.clone(),
        template: format!(
            "{}{}%(title)s.{}",
            folder_prefix, file_prefix, plan.container
        ),
        format: plan.format.clone(),
        container: plan.container.to_string(),
        audio_format: plan.audio_format.unwrap_or("").to_string(),
        bitrate: plan.bitrate.clone(),
        extras: app.extras_option_index,
        cookies: app.cookie_choice,
    }
}

/// Whether this link already has a file on disk, or a job working on it.
fn already_downloaded(
    history: &[history::Entry],
    queue: &queue::Queue,
    url: &str,
    title: &str,
) -> bool {
    let on_disk = history.iter().any(|entry| {
        entry.ok
            && entry.file_exists()
            && (entry.url == url || (!title.is_empty() && entry.title == title))
    });
    let in_queue = queue
        .lock()
        .map(|state| {
            state.jobs.iter().any(|job| {
                job.spec.url == url
                    && !matches!(
                        job.state,
                        queue::JobState::Failed | queue::JobState::Canceled
                    )
            })
        })
        .unwrap_or(false);
    on_disk || in_queue
}

fn check_feed(app: &mut App, index: usize) {
    if app.monitor_checking.load(Ordering::Relaxed) {
        app.monitor_note = "A check is already running…".to_string();
        return;
    }
    let Some((url, name)) = app
        .feeds
        .get(index)
        .map(|feed| (feed.url.clone(), feed.name.clone()))
    else {
        return;
    };

    app.monitor_checking.store(true, Ordering::Relaxed);
    if let Ok(mut slot) = app.monitor_result.lock() {
        *slot = None;
    }
    app.monitor_note = format!("Checking {}…", name);

    let ytdlp = YTDLP_PATH
        .get()
        .cloned()
        .unwrap_or_else(|| PathBuf::from("yt-dlp"));
    let cookies = app.cookie_choice;
    let result = Arc::clone(&app.monitor_result);
    let checking = Arc::clone(&app.monitor_checking);
    let link = url.clone();

    thread::spawn(move || {
        let listed = watch::list_items(&url, &ytdlp, cookies);
        if let Ok(mut slot) = result.lock() {
            *slot = Some((link, listed));
        }
        checking.store(false, Ordering::Relaxed);
    });
}

/// Moves a finished check into the feed it belongs to.
fn poll_monitor(app: &mut App) {
    let finished = app
        .monitor_result
        .lock()
        .ok()
        .and_then(|mut slot| slot.take());
    let Some((link, listed)) = finished else {
        return;
    };

    // Matched by link: a check still in flight when the watch list changed
    // must not report its uploads under a different feed.
    let Some(index) = app.feeds.iter().position(|feed| feed.url == link) else {
        return;
    };

    let mut note = String::new();
    if let Some(feed) = app.feeds.get_mut(index) {
        match listed {
            Ok(items) => {
                let new = feed.absorb(items);
                feed.last_check = watch::now();
                feed.last_error.clear();
                note = if new == 0 {
                    format!("{} · no new uploads", feed.name)
                } else {
                    format!(
                        "{} · {} new upload{}",
                        feed.name,
                        new,
                        if new == 1 { "" } else { "s" }
                    )
                };
            }
            Err(error) => {
                feed.last_check = watch::now();
                feed.last_error = error.clone();
                note = error;
            }
        }
    }

    if !note.is_empty() {
        watch::save(&app.feeds);
        app.monitor_note = note;
    }
}

fn monitor_add(app: &mut App) {
    let url = app.monitor_input.trim().to_string();
    if url.is_empty() {
        app.monitor_note = "Type a channel or playlist link first".to_string();
        app.state = AppState::Monitor;
        return;
    }
    if app.feeds.iter().any(|feed| feed.url == url) {
        app.monitor_note = "That link is already on the watch list".to_string();
        app.state = AppState::Monitor;
        return;
    }

    let name = watch::name_of(&url);
    let kind = watch::kind_of(&url).to_string();
    app.feeds.push(watch::Feed {
        name: name.clone(),
        url,
        kind,
        ..watch::Feed::default()
    });
    watch::save(&app.feeds);
    app.monitor_input.clear();
    app.monitor_view = 0;
    app.monitor_pending_selected = 0;
    app.monitor_selected = app.feeds.len().saturating_sub(1);
    app.monitor_note = format!("Watching {} · Enter checks it for new uploads", name);
    app.state = AppState::Monitor;
}

/// Enter on the watch list: check a feed, or tick an upload in the new list.
fn monitor_open(app: &mut App) {
    if app.monitor_view == 0 {
        let index = app.monitor_selected;
        check_feed(app, index);
    } else {
        monitor_toggle(app);
    }
}

fn monitor_toggle(app: &mut App) {
    if app.monitor_view == 0 {
        return;
    }
    let feed_index = app.monitor_selected;
    let cursor = app.monitor_pending_selected;
    if let Some(feed) = app.feeds.get_mut(feed_index)
        && let Some(video) = feed.pending.get_mut(cursor) {
            video.selected = !video.selected;
        }
}

fn monitor_forget(app: &mut App) {
    if app.monitor_view == 0 {
        let index = app.monitor_selected;
        if index < app.feeds.len() {
            let removed = app.feeds.remove(index);
            watch::save(&app.feeds);
            app.monitor_note = format!("Stopped watching {}", removed.name);
            app.monitor_selected = index.min(app.feeds.len().saturating_sub(1));
        }
        return;
    }

    let feed_index = app.monitor_selected;
    let cursor = app.monitor_pending_selected;
    let mut removed = None;
    if let Some(feed) = app.feeds.get_mut(feed_index)
        && cursor < feed.pending.len() {
            let video = feed.pending.remove(cursor);
            app.monitor_pending_selected = cursor.min(feed.pending.len().saturating_sub(1));
            removed = Some(video.title);
        }
    if let Some(title) = removed {
        watch::save(&app.feeds);
        app.monitor_note = format!("Forgot \"{}\"", title);
    }
}

/// Queues the ticked uploads with the wizard's settings, skipping anything that
/// is already downloaded or queued.
fn monitor_download(app: &mut App) {
    if app.monitor_view == 0 {
        app.monitor_note = "Open the new videos view with Tab to download".to_string();
        return;
    }

    let feed_index = app.monitor_selected;
    let chosen: Vec<watch::NewVideo> = app
        .feeds
        .get(feed_index)
        .map(|feed| {
            feed.pending
                .iter()
                .filter(|video| video.selected)
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    if chosen.is_empty() {
        app.monitor_note = "Nothing selected: Space ticks a video".to_string();
        return;
    }

    let mut specs = Vec::new();
    let mut handled = Vec::new();
    let mut skipped = 0usize;
    for (index, video) in chosen.iter().enumerate() {
        if already_downloaded(&app.history, &app.queue, &video.url, &video.title) {
            skipped += 1;
            handled.push(video.id.clone());
            continue;
        }
        specs.push(job_spec(app, &video.title, &video.url, index));
        handled.push(video.id.clone());
    }

    let queued = specs.len();
    if !specs.is_empty() {
        app.queue_selected = queue::enqueue(&app.queue, specs);
    }
    if let Some(feed) = app.feeds.get_mut(feed_index) {
        feed.pending.retain(|video| !handled.contains(&video.id));
    }
    watch::save(&app.feeds);
    app.monitor_pending_selected = 0;
    app.monitor_note = if skipped > 0 {
        format!("Queued {} · skipped {} already downloaded", queued, skipped)
    } else {
        format!(
            "Queued {} new upload{}",
            queued,
            if queued == 1 { "" } else { "s" }
        )
    };
    if queued > 0 {
        app.state = AppState::Queue;
    }
}

// ---------------------------------------------------------------------------
// Statistics
// ---------------------------------------------------------------------------

fn stats_lines(app: &App) -> Vec<Line<'static>> {
    let mut rows: Vec<Line<'static>> = Vec::new();

    let mut done = 0usize;
    let mut failed = 0usize;
    let mut canceled = 0usize;
    let mut running = 0usize;
    let mut speed = 0.0f64;
    let mut got = 0u64;
    let mut total = 0u64;
    let mut per_job: Vec<(String, stats::Progress)> = Vec::new();
    {
        let state = app.queue.lock().unwrap_or_else(|error| error.into_inner());
        for job in state.jobs.iter() {
            match job.state {
                queue::JobState::Done => done += 1,
                queue::JobState::Failed => failed += 1,
                queue::JobState::Canceled => canceled += 1,
                queue::JobState::Running => {
                    running += 1;
                    let progress = job.progress.lock().map(|slot| *slot).unwrap_or_default();
                    speed += progress.speed.unwrap_or(0.0);
                    got += progress.downloaded;
                    if let Some(size) = progress.total {
                        total += size;
                    }
                    per_job.push((job.spec.title.clone(), progress));
                }
                _ => {}
            }
        }
    }

    rows.push(section("This session"));
    rows.push(field(
        "downloads",
        format!("{} done · {} failed · {} canceled", done, failed, canceled),
    ));
    if running == 0 {
        rows.push(field("in flight", "nothing running".to_string()));
    } else {
        let size = if total > 0 {
            format!("{} of {}", stats::size_text(got), stats::size_text(total))
        } else {
            stats::size_text(got)
        };
        let eta = per_job
            .iter()
            .filter_map(|(_, progress)| progress.eta)
            .max();
        rows.push(field(
            "in flight",
            format!(
                "{} running · {} · {}{}",
                running,
                stats::speed_text(speed),
                size,
                eta.map(|seconds| format!(
                    " · about {} left",
                    format_duration(seconds as f64)
                ))
                .unwrap_or_default()
            ),
        ));
    }

    rows.push(section("Lifetime"));
    rows.push(field("since", date_text(app.lifetime.since)));
    rows.push(field(
        "downloads",
        format!(
            "{} done · {} failed",
            app.lifetime.downloads, app.lifetime.failed
        ),
    ));
    rows.push(field("written", stats::size_text(app.lifetime.bytes)));

    if !per_job.is_empty() {
        rows.push(section("Running now"));
        for (title, progress) in per_job {
            let speed = if progress.active() {
                progress.speed.map(stats::speed_text)
            } else {
                None
            };
            let total_text = progress
                .total
                .map(stats::size_text)
                .unwrap_or_else(|| "unknown".to_string());
            rows.push(Line::from(vec![
                Span::styled(
                    format!("  {:<28}", truncate(&title, 28)),
                    Style::default().fg(text_colour()),
                ),
                Span::styled(
                    format!("{:>5.1}%", progress.percent),
                    Style::default().fg(accent()),
                ),
                Span::styled(
                    format!(
                        "  {} · {} of {}{}",
                        speed.unwrap_or_else(|| "—".to_string()),
                        stats::size_text(progress.downloaded),
                        total_text,
                        progress
                            .eta
                            .map(|seconds| format!(
                                " · {} left",
                                format_duration(seconds as f64)
                            ))
                            .unwrap_or_default()
                    ),
                    Style::default().fg(muted()),
                ),
            ]));
        }
    }

    rows
}

fn section(title: &str) -> Line<'static> {
    Line::from(Span::styled(
        format!(" {} ", title.to_ascii_uppercase()),
        Style::default()
            .fg(accent_soft())
            .add_modifier(Modifier::BOLD),
    ))
}

fn field(label: &str, value: String) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!(" {:<12}", label), Style::default().fg(muted())),
        Span::styled(value, Style::default().fg(text_colour())),
    ])
}

fn truncate(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_string();
    }
    let mut short: String = text.chars().take(width.saturating_sub(1)).collect();
    short.push('…');
    short
}

/// `2026-12-06`, from Unix seconds, without pulling in a date library.
fn date_text(unix: u64) -> String {
    let days = (unix / 86_400) as i64;
    let z = days + 719_468;
    let era = (if z >= 0 { z } else { z - 146_096 }) / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    format!("{:04}-{:02}-{:02}", year, month, day)
}
