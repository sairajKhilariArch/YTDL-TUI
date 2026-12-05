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

/// Find `yt-dlp` next to the current folder, next to the app binary, or on the
/// PATH. Downloads it next to the app binary when it cannot be found at all.
fn ensure_ytdlp_exists() -> PathBuf {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join(ytdlp_binary_name()));
    }
    if let Some(dir) = executable_dir() {
        candidates.push(dir.join(ytdlp_binary_name()));
    }

    for candidate in candidates {
        if candidate.is_file() && runs(&candidate) {
            return fs::canonicalize(&candidate).unwrap_or(candidate);
        }
    }

    if is_in_path("yt-dlp") {
        return PathBuf::from("yt-dlp");
    }

    println!("'yt-dlp' binary not found. Downloading automatically...");

    let install_path = executable_dir()
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."))
        .join(ytdlp_binary_name());

    let download_url = if cfg!(target_os = "windows") {
        "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe"
    } else if cfg!(target_os = "macos") {
        "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp_macos"
    } else {
        "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp"
    };

    match ureq::get(download_url).call() {
        Ok(response) => {
            let mut bytes = Vec::new();
            match response.into_reader().read_to_end(&mut bytes) {
                Ok(_) if !bytes.is_empty() && !bytes.starts_with(b"<") => {
                    match File::create(&install_path) {
                        Ok(mut file) => {
                            if let Err(e) = file.write_all(&bytes) {
                                eprintln!(
                                    "Failed to write yt-dlp to {}: {}",
                                    install_path.display(),
                                    e
                                );
                                return PathBuf::from("yt-dlp");
                            }

                            #[cfg(unix)]
                            {
                                use std::os::unix::fs::PermissionsExt;
                                let _ = fs::set_permissions(
                                    &install_path,
                                    fs::Permissions::from_mode(0o755),
                                );
                            }

                            if runs(&install_path) {
                                println!("yt-dlp downloaded to {}", install_path.display());
                                return install_path;
                            }

                            eprintln!(
                                "Downloaded yt-dlp to {} but it could not be executed.",
                                install_path.display()
                            );
                        }
                        Err(e) => eprintln!(
                            "Could not create {}: {}",
                            install_path.display(),
                            e
                        ),
                    }
                }
                Ok(_) => eprintln!(
                    "The file served by {} is not a valid yt-dlp binary.",
                    download_url
                ),
                Err(e) => eprintln!("Failed to read the yt-dlp download: {}", e),
            }
        }
        Err(e) => {
            eprintln!("Failed to download yt-dlp automatically: {}", e);
        }
    }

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
    event::{self, Event, KeyCode},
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
    process::{Command, Stdio},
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
        };
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let ytdlp_path = ensure_ytdlp_exists();
    let _ = YTDLP_PATH.set(ytdlp_path);
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let mut app = App::new();
    let res = run_app(&mut terminal, &mut app);

    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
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
            if let Event::Key(key) = event::read()? {
                if key.kind != crossterm::event::KeyEventKind::Press {
                    continue;
                }

                if key.modifiers.contains(event::KeyModifiers::CONTROL)
                    && key.code == KeyCode::Char('c')
                {
                    return Ok(());
                }

                match key.code {
                    KeyCode::Esc => {
                        if app.state == AppState::SelectDirectory
                            || app.state == AppState::Finished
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
                    KeyCode::Down => match app.state {
                        AppState::SelectDirectory => {
                            if !app.dir_entries.is_empty() {
                                app.dir_selected_index =
                                    (app.dir_selected_index + 1) % app.dir_entries.len();
                            }
                        }
                        AppState::SelectVideos => {
                            if let Ok(videos) = app.fetched_videos.lock() {
                                if !videos.is_empty() {
                                    app.video_selected_index =
                                        (app.video_selected_index + 1) % videos.len();
                                }
                            }
                        }
                        AppState::SelectFolderStructure => {
                            app.folder_structure_index =
                                (app.folder_structure_index + 1) % app.folder_structures.len();
                        }
                        AppState::SelectPrefixOption => {
                            app.prefix_option_index =
                                (app.prefix_option_index + 1) % app.prefix_options.len();
                        }
                        AppState::SelectExtrasOption => {
                            app.extras_option_index =
                                (app.extras_option_index + 1) % app.extras_options.len();
                        }
                        AppState::SelectFormat => {
                            app.format_index = (app.format_index + 1) % app.formats.len();
                        }
                        AppState::SelectQuality => {
                            app.quality_index = (app.quality_index + 1) % app.qualities.len();
                        }
                        AppState::Downloading | AppState::Finished => {
                            app.log_scroll = app.log_scroll.saturating_add(1);
                        }
                        _ => {}
                    },
                    KeyCode::Up => match app.state {
                        AppState::SelectDirectory => {
                            if app.dir_selected_index > 0 {
                                app.dir_selected_index -= 1;
                            }
                        }
                        AppState::SelectVideos => {
                            if app.video_selected_index > 0 {
                                app.video_selected_index -= 1;
                            }
                        }
                        AppState::SelectFolderStructure => {
                            if app.folder_structure_index > 0 {
                                app.folder_structure_index -= 1;
                            }
                        }
                        AppState::SelectPrefixOption => {
                            if app.prefix_option_index > 0 {
                                app.prefix_option_index -= 1;
                            }
                        }
                        AppState::SelectExtrasOption => {
                            if app.extras_option_index > 0 {
                                app.extras_option_index -= 1;
                            }
                        }
                        AppState::SelectFormat => {
                            if app.format_index > 0 {
                                app.format_index -= 1;
                            }
                        }
                        AppState::SelectQuality => {
                            if app.quality_index > 0 {
                                app.quality_index -= 1;
                            }
                        }
                        AppState::Downloading | AppState::Finished => {
                            app.log_scroll = app.log_scroll.saturating_sub(1);
                        }
                        _ => {}
                    },
                    KeyCode::Enter => match app.state {
                        AppState::SelectDirectory => {
                            // Enter confirms the folder currently shown as the
                            // destination; → opens the highlighted subfolder.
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
                            if let Ok(videos) = app.fetched_videos.lock() {
                                if videos.iter().any(|v| v.selected) {
                                    app.state = AppState::SelectFolderStructure;
                                }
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
                        AppState::SelectPrefixOption => {
                            app.state = AppState::SelectExtrasOption;
                        }
                        AppState::SelectExtrasOption => {
                            app.state = AppState::SelectFormat;
                        }
                        AppState::SelectFormat => {
                            app.state = AppState::SelectQuality;
                        }
                        AppState::SelectQuality => {
                            app.state = AppState::Downloading;
                            start_batch_download_thread(app);
                        }
                        AppState::Finished => return Ok(()),
                        _ => {}
                    },
                    _ => {}
                }
            }
        }
    }
}

fn start_fetch_metadata_thread(app: &mut App) {
    let input = app.query_input.trim().to_string();
    let logs = Arc::clone(&app.logs);
    let fetched_videos = Arc::clone(&app.fetched_videos);
    let fetch_done = Arc::clone(&app.fetch_done);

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
            let output = Command::new(&ytdlp_bin)
                .arg("-j")
                .arg("--flat-playlist")
                .arg("--no-warnings")
                .arg(&target)
                .output();

            match output {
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
        }

        for (index, video) in selected_videos.into_iter().enumerate() {
            let (format_flag, output_ext) = if is_mp3 {
                ("bestaudio/best".to_string(), "mp3")
            } else {
                let res_filter = match quality_choice {
                    1 => "bestvideo[height<=1080]+bestaudio/best[height<=1080]",
                    2 => "bestvideo[height<=720]+bestaudio/best[height<=720]",
                    3 => "bestvideo[height<=480]+bestaudio/best[height<=480]",
                    4 => "bestvideo[height<=360]+bestaudio/best[height<=360]",
                    _ => "bestvideo+bestaudio/best",
                };
                (res_filter.to_string(), "mp4")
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
                    if !custom_folder_name.is_empty() {
                        format!("{}/", custom_folder_name)
                    } else {
                        String::new()
                    }
                }
                _ => String::new(),
            };

            let template = format!("{}{}%(title)s.{}", folder_prefix, file_prefix, output_ext);

            if let Ok(mut guard) = logs.lock() {
                guard.push(format!(
                    "[{}/{}] Fetching: {}",
                    index + 1,
                    total,
                    video.title
                ));
            }

            // Three attempts: the chosen settings; the same through other YouTube
            // clients (the default one now answers 403 for many videos); and a bare
            // download with no post-processing at all.
            let mut saved: Vec<PathBuf> = Vec::new();
            let mut last_error = String::new();
            let mut succeeded = false;

            for attempt in 0..3u8 {
                if attempt > 0 {
                    if let Ok(mut guard) = logs.lock() {
                        guard.push(format!(
                            "[{}/{}] retry {} of 2 with different settings ({})",
                            index + 1,
                            total,
                            attempt,
                            if last_error.is_empty() {
                                "download failed".to_string()
                            } else {
                                last_error.clone()
                            }
                        ));
                    }
                }

                let mut cmd = Command::new(&ytdlp_bin);
                cmd.arg("-P").arg(&target_dir);

                let attempt_format = if attempt == 2 {
                    if is_mp3 { "ba/b" } else { "bv*+ba/b" }
                } else {
                    format_flag.as_str()
                };
                cmd.arg("-f").arg(attempt_format);

                // Each item is downloaded individually, so a video that also belongs
                // to a playlist must not drag the whole playlist in.
                cmd.arg("--no-playlist");
                cmd.arg("--ignore-errors");
                cmd.arg("--no-overwrites");
                cmd.arg("--retries").arg("10");
                cmd.arg("--fragment-retries").arg("10");
                cmd.arg("--retry-sleep").arg("1");

                if attempt > 0 {
                    cmd.arg("--extractor-args")
                        .arg("youtube:player_client=android_vr,tv,web_safari");
                }

                if attempt < 2 {
                    cmd.arg("--embed-thumbnail");
                    cmd.arg("--add-metadata");
                    cmd.arg("--convert-thumbnails").arg("jpg");

                    if extras_choice == 1 || extras_choice == 3 {
                        cmd.arg("--write-auto-subs")
                            .arg("--embed-subs")
                            .arg("--sub-langs")
                            .arg("en.*");
                    }
                    if extras_choice == 2 || extras_choice == 3 {
                        cmd.arg("--embed-chapters");
                    }
                }

                if is_mp3 {
                    let bitrate = match quality_choice {
                        1 => "320K",
                        2 => "256K",
                        3 => "192K",
                        4 => "128K",
                        _ => "0",
                    };
                    cmd.arg("-x")
                        .arg("--audio-format")
                        .arg("mp3")
                        .arg("--audio-quality")
                        .arg(bitrate);
                } else {
                    cmd.arg("--merge-output-format").arg("mp4");
                }

                cmd.arg("-o")
                    .arg(&template)
                    .arg("--print")
                    .arg("after_move:FILE::%(filepath)s")
                    .arg("--newline")
                    .arg("--progress")
                    .arg(&video.url)
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());

                let mut child = match cmd.spawn() {
                    Ok(child) => child,
                    Err(e) => {
                        last_error = format!("could not start yt-dlp: {}", e);
                        if let Ok(mut guard) = logs.lock() {
                            guard.push(format!(
                                "ERR: Could not start yt-dlp at {}: {}",
                                ytdlp_bin.display(),
                                e
                            ));
                        }
                        break;
                    }
                };

                let produced: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

                if let Some(stdout) = child.stdout.take() {
                    let logs_clone = Arc::clone(&logs);
                    let produced_clone = Arc::clone(&produced);
                    thread::spawn(move || {
                        let reader = BufReader::new(stdout);
                        for line in reader.lines().map_while(Result::ok) {
                            if let Some(path) = line.strip_prefix("FILE::") {
                                let path = path.trim().to_string();
                                if let Ok(mut guard) = produced_clone.lock() {
                                    guard.push(path.clone());
                                }
                                if let Ok(mut guard) = logs_clone.lock() {
                                    guard.push(format!("written: {}", path));
                                }
                                continue;
                            }
                            if let Ok(mut guard) = logs_clone.lock() {
                                guard.push(line);
                            }
                        }
                    });
                }

                if let Some(stderr) = child.stderr.take() {
                    let logs_clone = Arc::clone(&logs);
                    thread::spawn(move || {
                        let reader = BufReader::new(stderr);
                        for line in reader.lines().map_while(Result::ok) {
                            let trimmed = line.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            // yt-dlp writes progress and warnings to stderr too, so
                            // only real failures are tagged as errors.
                            let tagged = if trimmed.contains("ERROR:") {
                                format!("ERR: {}", trimmed)
                            } else if trimmed.contains("WARNING:") {
                                format!("WARN: {}", trimmed)
                            } else {
                                trimmed.to_string()
                            };
                            if let Ok(mut guard) = logs_clone.lock() {
                                guard.push(tagged);
                            }
                        }
                    });
                }

                let ok_status = child
                    .wait()
                    .map(|status| status.success())
                    .unwrap_or(false);

                let files: Vec<String> = produced
                    .lock()
                    .map(|items| items.clone())
                    .unwrap_or_default();
                for file in &files {
                    let path = PathBuf::from(file);
                    if path.is_file() {
                        saved.push(path);
                    }
                }

                if let Ok(guard) = logs.lock() {
                    if let Some(line) = guard.iter().rev().find(|l| l.starts_with("ERR: ")) {
                        last_error = line.trim_start_matches("ERR: ").to_string();
                    }
                }

                if !saved.is_empty() || ok_status {
                    succeeded = true;
                    break;
                }
            }

            if let Ok(mut s) = stats.lock() {
                if succeeded {
                    s.done += 1;
                } else {
                    s.failed += 1;
                }
            }

            if let Ok(mut guard) = logs.lock() {
                if succeeded {
                    let detail = saved
                        .first()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| video.title.clone());
                    guard.push(format!("[{}/{}] Done: {}", index + 1, total, detail));
                } else {
                    guard.push(format!(
                        "[{}/{}] Failed: {} ({})",
                        index + 1,
                        total,
                        video.title,
                        if last_error.is_empty() {
                            "no file was produced".to_string()
                        } else {
                            last_error.clone()
                        }
                    ));
                    guard.push(
                        "Hint: an outdated yt-dlp is the usual cause - run `yt-dlp -U`."
                            .to_string(),
                    );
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
const BORDER: Color = Color::Rgb(58, 54, 64);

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
    }
}

fn panel(title: String) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(BORDER))
        .title(Span::styled(
            format!(" {} ", title),
            Style::default().fg(ACCENT_SOFT).add_modifier(Modifier::BOLD),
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

    let current = step_index(app.state);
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

fn render_footer(f: &mut ratatui::Frame, area: Rect, state: AppState) {
    let hints: &[(&str, &str)] = match state {
        AppState::SelectDirectory => &[
            ("↑↓", "move"),
            ("→", "open folder"),
            ("←", "folder up"),
            ("Enter", "use this folder"),
            ("Esc", "quit"),
        ],
        AppState::InputQuery => &[("Enter", "fetch videos"), ("Esc", "back"), ("^C", "quit")],
        AppState::FetchingMetadata => &[("Esc", "cancel and edit"), ("^C", "quit")],
        AppState::SelectVideos => &[
            ("↑↓", "move"),
            ("Space", "toggle"),
            ("A", "all"),
            ("N", "none"),
            ("Enter", "confirm"),
            ("Esc", "back"),
        ],
        AppState::SelectFolderStructure
        | AppState::SelectPrefixOption
        | AppState::SelectExtrasOption
        | AppState::SelectFormat
        | AppState::SelectQuality => &[("↑↓", "choose"), ("Enter", "select"), ("Esc", "back")],
        AppState::InputCustomFolder => &[("Enter", "confirm"), ("Esc", "back")],
        AppState::Downloading => &[("↑↓", "scroll log"), ("^C", "quit")],
        AppState::Finished => &[("Enter", "exit"), ("Esc", "exit")],
    };

    let mut spans: Vec<Span> = Vec::new();
    for (label, text) in hints {
        spans.extend(key_hint(label, text));
        spans.push(Span::raw(" "));
    }

    let footer = Paragraph::new(Line::from(spans)).block(
        Block::default()
            .borders(Borders::TOP)
            .border_style(Style::default().fg(BORDER)),
    );
    f.render_widget(footer, area);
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
) {
    let inner = area.height.saturating_sub(2) as usize;
    let total = rows.len();

    let mut items: Vec<ListItem> = Vec::new();
    if total == 0 {
        items.push(ListItem::new(Line::from(Span::styled(
            "  nothing here yet",
            Style::default().fg(MUTED),
        ))));
    } else {
        let sel = selected.unwrap_or(0);
        let (start, end) = window(sel, total, inner.max(1));
        for index in start..end {
            let is_selected = selected == Some(index);
            let mut spans: Vec<Span> = Vec::with_capacity(rows[index].spans.len() + 1);
            spans.push(Span::styled(
                if is_selected { "▸ " } else { "  " },
                Style::default().fg(ACCENT),
            ));
            spans.extend(rows[index].spans.iter().cloned());

            let mut item = ListItem::new(Line::from(spans));
            if is_selected {
                item = item.style(Style::default().bg(CHIP_BG));
            }
            items.push(item);
        }
    }

    let mut block = panel(title);
    if let Some(right) = right_title {
        block = block.title(
            Line::from(Span::styled(format!("{} ", right), Style::default().fg(MUTED)))
                .alignment(Alignment::Right),
        );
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
            );
        }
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
                Span::styled("asking yt-dlp what is behind this link…", Style::default().fg(TEXT)),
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
            );
        }
        AppState::SelectFolderStructure => render_options(
            f,
            body,
            "How should folders be organised?",
            &app.folder_structures,
            &FOLDER_DESCRIPTIONS,
            app.folder_structure_index,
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

            let preview = format!(
                "{}/<title>.mp4",
                app.custom_folder_input.trim()
            );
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
        ),
        AppState::SelectExtrasOption => render_options(
            f,
            body,
            "Subtitles and chapters",
            &app.extras_options,
            &EXTRAS_DESCRIPTIONS,
            app.extras_option_index,
        ),
        AppState::SelectFormat => render_options(
            f,
            body,
            "Video or audio?",
            &app.formats,
            &FORMAT_DESCRIPTIONS,
            app.format_index,
        ),
        AppState::SelectQuality => render_options(
            f,
            body,
            "Quality / bitrate",
            &app.qualities,
            &QUALITY_DESCRIPTIONS,
            app.quality_index,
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
                format!(
                    "{}/{} files · {} failed",
                    handled.min(total),
                    total,
                    failed
                )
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
            );
        }
    }

    render_footer(f, chunks[2], app.state);
}

