use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Resolved location of the yt-dlp executable (local file, next to the app, or
/// on PATH). Every call goes through this so downloads work no matter which
/// folder the TUI was started from.
static YTDLP_PATH: OnceLock<PathBuf> = OnceLock::new();

fn ytdlp_binary_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "yt-dlp.exe"
    } else {
        "yt-dlp"
    }
}

fn executable_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.to_path_buf()))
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
        if ytdlp_supports_js_runtimes() {
            if let Some((name, path)) = js_runtime() {
                args.push("--js-runtimes".to_string());
                args.push(format!("{}:{}", name, path.display()));
            }
        }
        args
    })
}

/// Flags added to every yt-dlp call so metadata lookups and downloads behave
/// the same way. `choice` indexes `COOKIE_BROWSERS`.
fn yt_dlp_extras(choice: usize) -> Vec<String> {
    let mut args = js_runtime_args().clone();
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
    File::create(install_path).ok()?.write_all(&bytes).ok()?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(install_path, fs::Permissions::from_mode(0o755));
    }

    runs(install_path).then(|| install_path.to_path_buf())
}

/// YouTube changes often and an outdated yt-dlp fails with HTTP 403, so the app
/// runs its own copy and refreshes it once a day. A system copy on PATH is only
/// used when that copy cannot be obtained.
fn ensure_ytdlp_exists() -> PathBuf {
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

    if is_in_path("yt-dlp") {
        eprintln!("Could not download yt-dlp, using the copy on PATH (it may be outdated).");
        return PathBuf::from("yt-dlp");
    }

    eprintln!("yt-dlp is missing and could not be downloaded. Install it and restart.");
    PathBuf::from("yt-dlp")
}

fn is_in_path(cmd: &str) -> bool {
    Command::new(cmd)
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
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
    widgets::{Block, Borders, Gauge, List, ListItem, Paragraph, Wrap},
};
use regex::Regex;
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
    Downloading,
    Finished,
    /// Cookies picker, reachable from any screen with `c`.
    SelectCookies,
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
}

#[derive(Clone, Debug)]
struct VideoItem {
    id: String,
    title: String,
    uploader: String,
    duration: String,
    url: String,
    selected: bool,
}

#[derive(Default)]
struct DownloadStats {
    total: usize,
    done: usize,
    failed: usize,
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

    // Progress & Logs
    logs: Arc<Mutex<Vec<String>>>,
    log_scroll: usize,
    download_active: Arc<AtomicBool>,
    fetch_done: Arc<AtomicBool>,
    stats: Arc<Mutex<DownloadStats>>,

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
}

impl App {
    fn new() -> Self {
        let current_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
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
            formats: vec!["MP4 (Video + Audio)", "MP3 (Audio Only)"],
            qualities: vec![
                "Best Available",
                "1080p (or 320kbps MP3)",
                "720p (or 256kbps MP3)",
                "480p (or 192kbps MP3)",
                "360p (or 128kbps MP3)",
            ],

            logs: Arc::new(Mutex::new(Vec::new())),
            log_scroll: 0,
            download_active: Arc::new(AtomicBool::new(false)),
            fetch_done: Arc::new(AtomicBool::new(false)),
            stats: Arc::new(Mutex::new(DownloadStats::default())),
            status_message: String::new(),
            tick: 0,
            hit_areas: Vec::new(),
            hovered: None,
            should_quit: false,
            cookie_choice: 0,
            cookies_return: AppState::SelectDirectory,
        };
        app.refresh_directory();
        app
    }

    fn refresh_directory(&mut self) {
        self.dir_entries.clear();
        if let Ok(entries) = fs::read_dir(&self.current_dir) {
            for entry in entries.flatten() {
                if let Ok(ft) = entry.file_type() {
                    if ft.is_dir() {
                        self.dir_entries.push(entry.path());
                    }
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
            AppState::Downloading => AppState::SelectQuality,
            AppState::Finished => AppState::Finished,
            AppState::SelectCookies => self.cookies_return,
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
    let ytdlp_path = ensure_ytdlp_exists();
    println!("Using yt-dlp: {}", ytdlp_path.display());
    let _ = YTDLP_PATH.set(ytdlp_path);
    for note in yt_dlp_notes(0) {
        println!("{}", note);
    }
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let mut app = App::new();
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
        terminal.draw(|f| ui(f, app))?;

        if app.state == AppState::Downloading && !app.download_active.load(Ordering::Relaxed) {
            app.state = AppState::Finished;
        }

        if event::poll(Duration::from_millis(100))? {
            let event = event::read()?;
            if let Event::Mouse(mouse) = &event {
                handle_mouse(app, mouse.clone());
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

                // Screens that take typed text must keep the letter, so the
                // shortcut only applies elsewhere.
                if key.code == KeyCode::Char('c')
                    && key.modifiers.is_empty()
                    && !matches!(
                        app.state,
                        AppState::InputQuery
                            | AppState::InputCustomFolder
                            | AppState::FetchingMetadata
                            | AppState::Downloading
                    )
                {
                    if app.state == AppState::SelectCookies {
                        app.state = app.cookies_return;
                    } else {
                        open_cookies(app);
                    }
                    continue;
                }

                match key.code {
                    KeyCode::Esc => {
                        if app.state == AppState::SelectDirectory || app.state == AppState::Finished
                        {
                            return Ok(());
                        } else if app.state != AppState::Downloading {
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
                                if let Ok(mut videos) = app.fetched_videos.lock() {
                                    if !videos.is_empty() {
                                        let idx = app.video_selected_index;
                                        if idx < videos.len() {
                                            videos[idx].selected = !videos[idx].selected;
                                        }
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
                        _ => {}
                    },
                    KeyCode::Left => {
                        if app.state == AppState::SelectDirectory {
                            if let Some(parent) = app.current_dir.parent().map(|p| p.to_path_buf())
                            {
                                app.current_dir = parent;
                                app.refresh_directory();
                            }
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
                        if confirm_state(app) {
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
            // Enter confirms the folder currently shown as the destination;
            // → opens the highlighted subfolder.
            app.status_message.clear();
            app.state = AppState::InputQuery;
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
        AppState::SelectFormat => app.state = AppState::SelectQuality,
        AppState::SelectQuality => {
            app.state = AppState::Downloading;
            start_batch_download_thread(app);
        }
        AppState::SelectCookies => app.state = app.cookies_return,
        AppState::Finished => return true,
        AppState::FetchingMetadata | AppState::Downloading => {}
    }

    false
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
        AppState::SelectCookies => {
            app.cookie_choice = next_index(app.cookie_choice, COOKIE_OPTIONS.len(), forward);
        }
        AppState::Downloading | AppState::Finished => {
            app.log_scroll = if forward {
                app.log_scroll.saturating_add(1)
            } else {
                app.log_scroll.saturating_sub(1)
            };
        }
        AppState::InputQuery | AppState::FetchingMetadata | AppState::InputCustomFolder => {}
    }
}

fn option_index(app: &App) -> usize {
    match app.state {
        AppState::SelectFolderStructure => app.folder_structure_index,
        AppState::SelectPrefixOption => app.prefix_option_index,
        AppState::SelectExtrasOption => app.extras_option_index,
        AppState::SelectFormat => app.format_index,
        AppState::SelectQuality => app.quality_index,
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
        Action::Back => {
            if app.state != AppState::Downloading && app.state != AppState::Finished {
                app.go_back();
            }
        }
        Action::Quit => app.should_quit = true,
        Action::Cookies => open_cookies(app),
        Action::SelectAll => set_all_selected(app, true),
        Action::SelectNone => set_all_selected(app, false),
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
                if let Ok(mut videos) = app.fetched_videos.lock() {
                    if let Some(video) = videos.get_mut(index) {
                        video.selected = !video.selected;
                    }
                }
                app.video_selected_index = index;
            }
            AppState::SelectFolderStructure
            | AppState::SelectPrefixOption
            | AppState::SelectExtrasOption
            | AppState::SelectFormat
            | AppState::SelectQuality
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
                                id,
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

fn bump_stat(stats: &Arc<Mutex<DownloadStats>>, succeeded: bool) {
    if let Ok(mut stats) = stats.lock() {
        if succeeded {
            stats.done += 1;
        } else {
            stats.failed += 1;
        }
    }
}

/// Settings shared by every item in one batch.
struct DownloadSettings<'a> {
    ytdlp: &'a Path,
    target_dir: &'a Path,
    format: &'a str,
    bitrate: &'a str,
    is_mp3: bool,
    extras: usize,
    cookies: usize,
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
fn read_stdout(stream: ChildStdout, logs: &Arc<Mutex<Vec<String>>>) -> Vec<PathBuf> {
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
fn read_stderr(stream: ChildStderr, logs: &Arc<Mutex<Vec<String>>>) -> Option<String> {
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
            log_progress(logs, line.to_string());
        } else {
            log_line(logs, line);
        }
    }
    last_error
}

/// Downloads one item, escalating when YouTube rejects a request: the chosen
/// settings, then other YouTube clients, then a bare download without
/// post-processing. Returns the written file (or `None` when nothing needed to
/// be written) and the error of the final attempt on failure.
fn download_item(
    settings: &DownloadSettings,
    template: &str,
    url: &str,
    logs: &Arc<Mutex<Vec<String>>>,
) -> Result<Option<PathBuf>, String> {
    let mut last_error = String::new();

    for attempt in 0..4u8 {
        if attempt > 0 {
            log_line(
                logs,
                format!("  retry {}/3 - previous attempt: {}", attempt, last_error),
            );
            // A 429 or the bot check is YouTube throttling this address, which
            // clears within seconds; waiting instead of hammering is what makes
            // the next attempt work.
            let throttle = last_error.contains("429")
                || last_error.contains("Sign in to confirm")
                || last_error.contains("not a bot");
            thread::sleep(Duration::from_secs(if throttle {
                4 * u64::from(attempt)
            } else {
                1
            }));
        }

        let format = if attempt >= 2 {
            if settings.is_mp3 { "ba/b" } else { "bv*+ba/b" }
        } else {
            settings.format
        };

        let mut cmd = Command::new(settings.ytdlp);
        cmd.arg("-P").arg(settings.target_dir);
        cmd.args(["-f", format]);
        // Each item is downloaded individually, so a video that also belongs to
        // a playlist must not drag the whole playlist in.
        cmd.args(["--no-playlist", "--ignore-errors", "--no-overwrites"]);
        cmd.args(yt_dlp_extras(settings.cookies));
        cmd.args([
            "--retries",
            "10",
            "--fragment-retries",
            "10",
            "--retry-sleep",
            "1",
        ]);

        if attempt > 0 {
            // The default client answers 403 for many videos; these keep serving
            // the same media.
            cmd.args([
                "--extractor-args",
                "youtube:player_client=android_vr,tv,web_safari",
            ]);
        }

        if attempt < 2 {
            cmd.args([
                "--embed-thumbnail",
                "--add-metadata",
                "--convert-thumbnails",
                "jpg",
            ]);
            if settings.extras == 1 || settings.extras == 3 {
                cmd.args(["--write-auto-subs", "--embed-subs", "--sub-langs", "en.*"]);
            }
            if settings.extras == 2 || settings.extras == 3 {
                cmd.arg("--embed-chapters");
            }
        }

        if settings.is_mp3 {
            cmd.args([
                "-x",
                "--audio-format",
                "mp3",
                "--audio-quality",
                settings.bitrate,
            ]);
        } else {
            cmd.args(["--merge-output-format", "mp4"]);
        }

        cmd.arg("-o")
            .arg(template)
            .args(["--print", "after_move:FILE::%(filepath)s"])
            .args(["--newline", "--progress"])
            .arg(url)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(e) => return Err(format!("could not start yt-dlp: {}", e)),
        };

        let stdout_logs = Arc::clone(logs);
        let stderr_logs = Arc::clone(logs);
        let stdout_thread = child
            .stdout
            .take()
            .map(|out| thread::spawn(move || read_stdout(out, &stdout_logs)));
        let stderr_thread = child
            .stderr
            .take()
            .map(|err| thread::spawn(move || read_stderr(err, &stderr_logs)));

        let finished_cleanly = child.wait().map(|status| status.success()).unwrap_or(false);

        let written = stdout_thread
            .and_then(|handle| handle.join().ok())
            .unwrap_or_default();
        let error = stderr_thread
            .and_then(|handle| handle.join().ok())
            .flatten();

        if let Some(path) = written.into_iter().find(|path| path.is_file()) {
            return Ok(Some(path));
        }
        if finished_cleanly {
            return Ok(None);
        }

        last_error = error.unwrap_or_else(|| "no file was produced".to_string());
    }

    Err(last_error)
}

fn start_batch_download_thread(app: &mut App) {
    app.download_active.store(true, Ordering::Relaxed);
    app.log_scroll = 0;

    let target_dir = app.current_dir.clone();

    let selected_videos: Vec<VideoItem> = if let Ok(videos) = app.fetched_videos.lock() {
        videos.iter().filter(|v| v.selected).cloned().collect()
    } else {
        Vec::new()
    };

    let is_mp3 = app.format_index == 1;
    let quality_choice = app.quality_index;
    let folder_struct_choice = app.folder_structure_index;
    let custom_folder_name = app.custom_folder_input.trim().to_string();
    let prefix_choice = app.prefix_option_index;
    let extras_choice = app.extras_option_index;

    let logs = Arc::clone(&app.logs);
    let download_active = Arc::clone(&app.download_active);
    let stats = Arc::clone(&app.stats);
    let cookie_choice = app.cookie_choice;
    let ytdlp_bin = YTDLP_PATH
        .get()
        .cloned()
        .unwrap_or_else(|| PathBuf::from("yt-dlp"));

    if let Ok(mut guard) = app.logs.lock() {
        guard.clear();
    }
    if let Ok(mut guard) = app.stats.lock() {
        *guard = DownloadStats {
            total: selected_videos.len(),
            done: 0,
            failed: 0,
        };
    }

    thread::spawn(move || {
        if selected_videos.is_empty() {
            if let Ok(mut guard) = logs.lock() {
                guard.push("ERR: Nothing selected to download.".to_string());
            }
            download_active.store(false, Ordering::Relaxed);
            return;
        }

        if let Err(e) = fs::create_dir_all(&target_dir) {
            if let Ok(mut guard) = logs.lock() {
                guard.push(format!(
                    "ERR: Could not create {}: {}",
                    target_dir.display(),
                    e
                ));
            }
            download_active.store(false, Ordering::Relaxed);
            return;
        }

        let total = selected_videos.len();

        if let Ok(mut guard) = logs.lock() {
            guard.push(format!("Saving to: {}", target_dir.display()));
            guard.push(format!("Using yt-dlp: {}", ytdlp_bin.display()));
            guard.extend(yt_dlp_notes(cookie_choice));
        }

        for (index, video) in selected_videos.into_iter().enumerate() {
            let format_flag = if is_mp3 {
                "bestaudio/best".to_string()
            } else {
                match quality_choice {
                    1 => "bestvideo[height<=1080]+bestaudio/best[height<=1080]",
                    2 => "bestvideo[height<=720]+bestaudio/best[height<=720]",
                    3 => "bestvideo[height<=480]+bestaudio/best[height<=480]",
                    4 => "bestvideo[height<=360]+bestaudio/best[height<=360]",
                    _ => "bestvideo+bestaudio/best",
                }
                .to_string()
            };
            let bitrate = match quality_choice {
                1 => "320K",
                2 => "256K",
                3 => "192K",
                4 => "128K",
                _ => "0",
            };

            // Flat playlist entries carry no usable index, so the batch order is
            // used for numbering instead of %(playlist_index)s (which is "NA"
            // for a single video).
            let file_prefix = match prefix_choice {
                1 => format!("{:02} - ", index + 1),
                2 => "%(upload_date)s_".to_string(),
                _ => String::new(),
            };

            let folder_prefix = match folder_struct_choice {
                1 => "%(playlist_title,uploader)s/".to_string(),
                2 => "%(uploader)s/".to_string(),
                3 => "%(upload_date>%Y)s/".to_string(),
                4 => {
                    if custom_folder_name.is_empty() {
                        String::new()
                    } else {
                        format!("{}/", custom_folder_name)
                    }
                }
                _ => String::new(),
            };

            let template = format!(
                "{}{}%(title)s.{}",
                folder_prefix,
                file_prefix,
                if is_mp3 { "mp3" } else { "mp4" }
            );

            log_line(
                &logs,
                format!("[{}/{}] Fetching: {}", index + 1, total, video.title),
            );

            let settings = DownloadSettings {
                ytdlp: &ytdlp_bin,
                target_dir: &target_dir,
                format: &format_flag,
                bitrate,
                is_mp3,
                extras: extras_choice,
                cookies: cookie_choice,
            };

            match download_item(&settings, &template, &video.url, &logs) {
                Ok(Some(path)) => {
                    bump_stat(&stats, true);
                    log_line(
                        &logs,
                        format!("[{}/{}] Done: {}", index + 1, total, path.display()),
                    );
                }
                Ok(None) => {
                    bump_stat(&stats, true);
                    log_line(
                        &logs,
                        format!(
                            "[{}/{}] Done: {} (already present)",
                            index + 1,
                            total,
                            video.title
                        ),
                    );
                }
                Err(reason) => {
                    bump_stat(&stats, false);
                    log_line(
                        &logs,
                        format!(
                            "[{}/{}] Failed: {} ({})",
                            index + 1,
                            total,
                            video.title,
                            reason
                        ),
                    );
                    if reason.contains("Sign in to confirm") || reason.contains("429") {
                        log_line(
                            &logs,
                            "Hint: YouTube is rate limiting this IP or wants a sign-in. Wait a few minutes, or set YTDL_COOKIES_FROM_BROWSER=firefox (or YTDL_COOKIES=/path/cookies.txt) and run again.",
                        );
                    } else {
                        log_line(&logs, "Hint: run `yt-dlp -U` if this keeps happening.");
                    }
                }
            }
        }
        download_active.store(false, Ordering::Relaxed);
    });
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

const ACCENT: Color = Color::Rgb(255, 96, 102);
const ACCENT_SOFT: Color = Color::Rgb(255, 162, 166);
const OK: Color = Color::Rgb(126, 226, 176);
const WARN: Color = Color::Rgb(232, 199, 122);
const MUTED: Color = Color::Rgb(128, 126, 138);
const TEXT: Color = Color::Rgb(236, 234, 240);
const CHIP_BG: Color = Color::Rgb(44, 31, 35);
const HOVER_BG: Color = Color::Rgb(28, 28, 34);
const BORDER: Color = Color::Rgb(58, 54, 64);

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

const STEP_NAMES: [&str; 9] = [
    "Destination",
    "Input",
    "Select videos",
    "Folder layout",
    "Filename",
    "Extras",
    "Format",
    "Quality",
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

const FORMAT_DESCRIPTIONS: [&str; 2] = [
    "Video with audio, merged into a single MP4 file.",
    "Audio only, extracted to MP3 at the bitrate chosen next.",
];

const QUALITY_DESCRIPTIONS: [&str; 5] = [
    "Highest quality the source offers.",
    "Up to 1080p (or 320 kbps for MP3).",
    "Up to 720p (or 256 kbps for MP3).",
    "Up to 480p (or 192 kbps for MP3).",
    "Up to 360p (or 128 kbps for MP3).",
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
        AppState::Downloading | AppState::Finished => 8,
        // The picker is not a step of its own; it borrows the bar of the
        // screen it was opened from.
        AppState::SelectCookies => 1,
    }
}

fn panel(title: String) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(BORDER))
        .title(Span::styled(
            format!(" {} ", title),
            Style::default()
                .fg(ACCENT_SOFT)
                .add_modifier(Modifier::BOLD),
        ))
}

fn titled(title: &str, right: Option<String>) -> Block<'static> {
    let block = panel(title.to_string());
    match right {
        Some(right) => block.title(
            Line::from(Span::styled(
                format!(" {} ", right),
                Style::default().fg(MUTED),
            ))
            .alignment(Alignment::Right),
        ),
        None => block,
    }
}

fn key_hint(label: &str, text: &str) -> Vec<Span<'static>> {
    vec![
        Span::styled(
            format!(" {} ", label),
            Style::default()
                .fg(Color::Black)
                .bg(ACCENT)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!(" {} ", text), Style::default().fg(MUTED)),
    ]
}

fn render_top_bar(f: &mut ratatui::Frame, area: Rect, app: &App) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(BORDER))
        .title(Line::from(vec![
            Span::styled(
                " YTDL-TUI ",
                Style::default()
                    .fg(Color::Black)
                    .bg(ACCENT)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(" v{} ", env!("CARGO_PKG_VERSION")),
                Style::default().fg(ACCENT_SOFT),
            ),
        ]));
    let inner = block.inner(area);
    f.render_widget(block, area);

    let parts = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(24), Constraint::Length(26)])
        .split(inner);

    // The picker borrows the bar of the screen it was opened from.
    let bar_state = if app.state == AppState::SelectCookies {
        app.cookies_return
    } else {
        app.state
    };
    let current = step_index(bar_state);
    let mut chips: Vec<Span> = Vec::new();
    for (index, name) in STEP_NAMES.iter().enumerate() {
        let style = if index == current {
            Style::default()
                .fg(Color::Black)
                .bg(ACCENT)
                .add_modifier(Modifier::BOLD)
        } else if index < current {
            Style::default().fg(OK)
        } else {
            Style::default().fg(MUTED)
        };
        let label = if index == current {
            format!(" {} {} ", index + 1, name)
        } else {
            format!(" {} ", index + 1)
        };
        chips.push(Span::styled(label, style));
        if index + 1 < STEP_NAMES.len() {
            chips.push(Span::styled("›", Style::default().fg(BORDER)));
        }
    }
    f.render_widget(Paragraph::new(Line::from(chips)), parts[0]);

    let right = Paragraph::new(Line::from(vec![
        Span::styled("step ", Style::default().fg(MUTED)),
        Span::styled(
            format!("{}/9 ", current + 1),
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        ),
    ]))
    .alignment(Alignment::Right);
    f.render_widget(right, parts[1]);
}

fn render_footer(
    f: &mut ratatui::Frame,
    area: Rect,
    state: AppState,
    cookie_choice: usize,
    ui: &mut UiHits,
) {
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
        | AppState::SelectCookies => &[("↑↓", "choose"), ("Enter", "select"), ("Esc", "back")],
        AppState::InputCustomFolder => &[("Enter", "confirm"), ("Esc", "back")],
        AppState::Downloading => &[("↑↓", "scroll log"), ("^C", "quit")],
        AppState::Finished => &[("Enter", "exit"), ("Esc", "exit")],
    };

    let mut buttons: Vec<(String, Action)> = Vec::new();
    if !matches!(
        state,
        AppState::Downloading | AppState::Finished | AppState::FetchingMetadata
    ) {
        buttons.push((
            format!("cookies: {}", cookie_label(cookie_choice)),
            Action::Cookies,
        ));
    }
    let per_state: Vec<(&str, Action)> = match state {
        AppState::SelectDirectory => vec![("quit", Action::Quit), ("use folder", Action::Confirm)],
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
        | AppState::InputCustomFolder
        | AppState::SelectCookies => {
            vec![("back", Action::Back), ("continue", Action::Confirm)]
        }
        AppState::Downloading => Vec::new(),
        AppState::Finished => vec![("exit", Action::Confirm)],
    };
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
            .border_style(Style::default().fg(BORDER)),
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
                .bg(ACCENT)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(ACCENT_SOFT).bg(CHIP_BG)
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
                Style::default().fg(MUTED),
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
            Style::default().fg(MUTED),
        ))));
    } else {
        let sel = selected.unwrap_or(0);
        let (start, end) = window(sel, total, (inner.height as usize).max(1));
        for index in start..end {
            let is_selected = selected == Some(index);
            let row_rect = Rect {
                x: inner.x,
                y: inner.y + (index - start) as u16,
                width: inner.width,
                height: 1,
            };
            ui.add(row_rect, Action::Row(index));

            let mut spans: Vec<Span> = Vec::with_capacity(rows[index].spans.len() + 1);
            spans.push(Span::styled(
                if is_selected { "▸ " } else { "  " },
                Style::default().fg(ACCENT),
            ));
            spans.extend(rows[index].spans.iter().cloned());

            let mut item = ListItem::new(Line::from(spans));
            if is_selected {
                item = item.style(Style::default().bg(CHIP_BG));
            } else if ui.is_hovered(Action::Row(index)) {
                item = item.style(Style::default().bg(HOVER_BG));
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
                    Style::default().fg(if active { ACCENT } else { MUTED }),
                ),
                Span::styled(
                    (*label).to_string(),
                    if active {
                        Style::default().fg(TEXT).add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(MUTED)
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
        Span::styled(" why · ", Style::default().fg(ACCENT_SOFT)),
        Span::styled(description.to_string(), Style::default().fg(MUTED)),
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
                Style::default().fg(MUTED).add_modifier(Modifier::ITALIC),
            ),
            Span::styled("▏", Style::default().fg(ACCENT)),
        ])
    } else {
        Line::from(vec![
            Span::styled(value.to_string(), Style::default().fg(TEXT)),
            Span::styled("▏", Style::default().fg(ACCENT)),
        ])
    };

    f.render_widget(Paragraph::new(line).block(panel(title.to_string())), area);
}

fn ui(f: &mut ratatui::Frame, app: &mut App) {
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

    render_top_bar(f, chunks[0], app);
    let body = chunks[1];

    let mut ui_hits = UiHits {
        areas: Vec::new(),
        hovered: app.hovered,
    };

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
                        Span::styled("dir  ", Style::default().fg(BORDER)),
                        Span::styled(format!("{}/", name), Style::default().fg(TEXT)),
                    ])
                })
                .collect();

            let total = rows.len();
            let selected = if total == 0 {
                None
            } else {
                Some(app.dir_selected_index)
            };
            render_rows(
                f,
                body,
                format!(" Save files to: {} ", app.current_dir.display()),
                Some(format!("{} folders", total)),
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
                    Style::default().fg(ACCENT)
                } else {
                    Style::default().fg(MUTED)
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
                Span::styled(format!(" {} ", frame), Style::default().fg(ACCENT)),
                Span::styled(
                    "asking yt-dlp what is behind this link…",
                    Style::default().fg(TEXT),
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
                                Style::default().fg(if video.selected { OK } else { MUTED }),
                            ),
                            Span::styled(video.title.clone(), Style::default().fg(TEXT)),
                            Span::styled(
                                format!("   {}", video.uploader),
                                Style::default().fg(MUTED),
                            ),
                            Span::styled(
                                format!("  {}", video.duration),
                                Style::default().fg(ACCENT_SOFT),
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
                Span::styled(" path preview · ", Style::default().fg(ACCENT_SOFT)),
                Span::styled(preview, Style::default().fg(MUTED)),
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
            "Video or audio?",
            &app.formats,
            &FORMAT_DESCRIPTIONS,
            app.format_index,
            &mut ui_hits,
        ),
        AppState::SelectQuality => render_options(
            f,
            body,
            "Quality / bitrate",
            &app.qualities,
            &QUALITY_DESCRIPTIONS,
            app.quality_index,
            &mut ui_hits,
        ),
        AppState::Downloading | AppState::Finished => {
            let parts = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(3),
                    Constraint::Length(3),
                    Constraint::Min(4),
                ])
                .split(body);

            let (total, done, failed) = {
                let stats = app.stats.lock().unwrap_or_else(|e| e.into_inner());
                (stats.total, stats.done, stats.failed)
            };
            let handled = done + failed;
            let finished = app.state == AppState::Finished;

            let overall_percent = if total == 0 {
                0
            } else {
                ((handled.min(total) as f64 / total as f64) * 100.0) as u16
            };
            let overall_label = if total == 0 {
                "no files queued".to_string()
            } else if failed > 0 {
                format!("{}/{} files · {} failed", handled.min(total), total, failed)
            } else {
                format!("{}/{} files", handled.min(total), total)
            };
            let overall = Gauge::default()
                .block(titled(" Batch progress ", Some(overall_label)))
                .gauge_style(Style::default().fg(if failed > 0 { ACCENT } else { OK }))
                .percent(overall_percent)
                .label("");
            f.render_widget(overall, parts[0]);

            let logs_guard = app.logs.lock().unwrap_or_else(|e| e.into_inner());

            if finished {
                let summary = if failed > 0 {
                    format!(
                        "{} downloaded · {} failed. Read the log below, then press Enter or Esc.",
                        done, failed
                    )
                } else {
                    format!(
                        "{} file{} downloaded. Press Enter or Esc to exit.",
                        done,
                        if done == 1 { "" } else { "s" }
                    )
                };
                let result = Paragraph::new(Line::from(vec![
                    Span::styled(
                        " ✓ ",
                        Style::default().fg(if failed > 0 { ACCENT } else { OK }),
                    ),
                    Span::styled(summary, Style::default().fg(TEXT)),
                ]))
                .wrap(Wrap { trim: true })
                .block(panel(" Result ".to_string()));
                f.render_widget(result, parts[1]);
            } else {
                let mut percent = 0u16;
                let mut detail = String::from("waiting for yt-dlp…");
                let re_percent =
                    Regex::new(r"\[download\]\s+(\d+(?:\.\d+)?)%\s+of\s+(\S+)").unwrap();
                for log in logs_guard.iter().rev() {
                    if let Some(caps) = re_percent.captures(log) {
                        if let Ok(value) = caps[1].parse::<f64>() {
                            percent = value.clamp(0.0, 100.0) as u16;
                            detail = format!("{}% of {}", &caps[1], &caps[2]);
                        }
                        break;
                    }
                }
                let current = Gauge::default()
                    .block(titled(" Current file ", Some(detail)))
                    .gauge_style(Style::default().fg(ACCENT))
                    .percent(percent)
                    .label("");
                f.render_widget(current, parts[1]);
            }

            let log_rows: Vec<Line<'static>> = logs_guard
                .iter()
                .rev()
                .skip(app.log_scroll)
                .take(400)
                .map(|line| {
                    let style = if line.starts_with("ERR:") {
                        Style::default().fg(ACCENT)
                    } else if line.starts_with("WARN:") {
                        Style::default().fg(WARN)
                    } else if line.starts_with("[download]") {
                        Style::default().fg(MUTED)
                    } else if line.starts_with('[') {
                        Style::default().fg(ACCENT_SOFT)
                    } else {
                        Style::default().fg(TEXT)
                    };
                    Line::from(Span::styled(line.clone(), style))
                })
                .collect();

            let count = logs_guard.len();
            render_rows(
                f,
                parts[2],
                " Session log ".to_string(),
                Some(format!("{} lines", count)),
                log_rows,
                None,
                &mut ui_hits,
            );
        }
    }

    render_footer(f, chunks[2], app.state, app.cookie_choice, &mut ui_hits);
    app.hit_areas = ui_hits.areas;
}
