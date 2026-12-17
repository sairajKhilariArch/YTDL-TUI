//! In-app video player: it runs mpv beside the terminal and talks to mpv
//! through its JSON IPC pipe. The terminal shows the controls: play/pause,
//! seek, volume, speed, quality, previous and next.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

use crate::engine;

pub const QUALITIES: [&str; 7] = ["360p", "480p", "720p", "1080p", "1440p", "2160p", "Best"];
pub const DEFAULT_QUALITY: usize = 2;

#[derive(Clone)]
pub struct Entry {
    pub title: String,
    pub url: String,
    pub file: Option<PathBuf>,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Status {
    Preparing(String),
    Loading,
    Playing,
    Paused,
    Finished,
    Failed(String),
}

#[derive(Clone)]
pub struct View {
    pub title: String,
    pub status: Status,
    pub position: f64,
    pub duration: f64,
    pub volume: f64,
    pub speed: f64,
    pub quality: usize,
}

struct Core {
    entries: Vec<Entry>,
    index: usize,
    quality: usize,
    volume: f64,
    speed: f64,
    status: Status,
    position: f64,
    duration: f64,
    writer: Option<Box<dyn Write + Send>>,
    child: Option<Child>,
    stopped: bool,
    cookies: usize,
    ytdlp: PathBuf,
}

fn lock(core: &Arc<Mutex<Core>>) -> std::sync::MutexGuard<'_, Core> {
    core.lock().unwrap_or_else(|e| e.into_inner())
}

fn set_dirty(dirty: &Arc<AtomicBool>) {
    dirty.store(true, Ordering::Relaxed);
}

fn quality_format(index: usize) -> String {
    match index {
        0 => "bestvideo[height<=?360]+bestaudio/best[height<=?360]".to_string(),
        1 => "bestvideo[height<=?480]+bestaudio/best[height<=?480]".to_string(),
        2 => "bestvideo[height<=?720]+bestaudio/best[height<=?720]".to_string(),
        3 => "bestvideo[height<=?1080]+bestaudio/best[height<=?1080]".to_string(),
        4 => "bestvideo[height<=?1440]+bestaudio/best[height<=?1440]".to_string(),
        5 => "bestvideo[height<=?2160]+bestaudio/best[height<=?2160]".to_string(),
        _ => "bestvideo+bestaudio/best".to_string(),
    }
}

fn send_command(core: &mut Core, command: Vec<String>) -> bool {
    let values: Vec<Value> = command
        .into_iter()
        .map(|token| {
            if token == "true" {
                Value::Bool(true)
            } else if token == "false" {
                Value::Bool(false)
            } else if let Ok(number) = token.parse::<i64>() {
                json!(number)
            } else if let Ok(number) = token.parse::<f64>() {
                json!(number)
            } else {
                Value::String(token)
            }
        })
        .collect();
    let Some(writer) = core.writer.as_mut() else {
        return false;
    };
    let value = json!({ "command": values });
    let mut text = value.to_string();
    text.push('\n');
    writer.write_all(text.as_bytes()).is_ok() && writer.flush().is_ok()
}

fn load_entry(core: &mut Core, entry: &Entry, start: Option<f64>) {
    let source = if let Some(path) = entry.file.as_ref().filter(|p| p.is_file()) {
        path.display().to_string()
    } else if !entry.url.is_empty() {
        entry.url.clone()
    } else {
        core.status = Status::Failed("This entry has no file or link".to_string());
        return;
    };
    let mut command = vec![
        "loadfile".to_string(),
        source,
        "replace".to_string(),
        "-1".to_string(),
    ];
    if let Some(pos) = start
        && pos > 0.0
    {
        command.push(format!("start={}", pos as u64));
    }
    let _ = send_command(core, command);
}

fn advance_current(core: &mut Core) {
    if core.index + 1 < core.entries.len() {
        core.index += 1;
        core.position = 0.0;
        core.duration = 0.0;
        core.status = Status::Loading;
        if let Some(entry) = core.entries.get(core.index).cloned() {
            load_entry(core, &entry, None);
        }
    } else {
        core.status = Status::Finished;
    }
}

enum Pipe {
    File(std::fs::File),
    #[cfg(unix)]
    Unix(std::os::unix::net::UnixStream),
}

impl Pipe {
    fn connect(endpoint: &str) -> io::Result<Pipe> {
        #[cfg(windows)]
        {
            Ok(Pipe::File(
                std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(endpoint)?,
            ))
        }
        #[cfg(unix)]
        {
            Ok(Pipe::Unix(std::os::unix::net::UnixStream::connect(endpoint)?))
        }
    }

    fn duplicate(&self) -> io::Result<Pipe> {
        match self {
            Pipe::File(file) => file.try_clone().map(Pipe::File),
            #[cfg(unix)]
            Pipe::Unix(stream) => stream.try_clone().map(Pipe::Unix),
        }
    }
}

impl Read for Pipe {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Pipe::File(file) => file.read(buf),
            #[cfg(unix)]
            Pipe::Unix(stream) => stream.read(buf),
        }
    }
}

impl Write for Pipe {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Pipe::File(file) => file.write(buf),
            #[cfg(unix)]
            Pipe::Unix(stream) => stream.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Pipe::File(file) => file.flush(),
            #[cfg(unix)]
            Pipe::Unix(stream) => stream.flush(),
        }
    }
}

fn open_pipe(endpoint: &str) -> io::Result<Pipe> {
    for _ in 0..100 {
        if let Ok(pipe) = Pipe::connect(endpoint) {
            return Ok(pipe);
        }
        thread::sleep(Duration::from_millis(100));
    }
    Err(io::Error::new(io::ErrorKind::TimedOut, "pipe did not open"))
}

static NEXT_ID: AtomicUsize = AtomicUsize::new(0);

fn ipc_endpoint() -> String {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    if cfg!(target_os = "windows") {
        format!(r"\\.\pipe\ytdl-tui-player-{}", id)
    } else {
        std::env::temp_dir()
            .join(format!("ytdl-tui-player-{}.sock", id))
            .display()
            .to_string()
    }
}

pub struct Player {
    core: Arc<Mutex<Core>>,
    dirty: Arc<AtomicBool>,
}

impl Player {
    pub fn spawn(
        entries: Vec<Entry>,
        start: usize,
        dirty: Arc<AtomicBool>,
        cookies: usize,
        ytdlp: PathBuf,
    ) -> Player {
        let index = start.min(entries.len().saturating_sub(1));
        let core = Arc::new(Mutex::new(Core {
            entries,
            index,
            quality: DEFAULT_QUALITY,
            volume: 100.0,
            speed: 1.0,
            status: Status::Preparing("Starting the player\u{2026}".to_string()),
            position: 0.0,
            duration: 0.0,
            writer: None,
            child: None,
            stopped: false,
            cookies,
            ytdlp,
        }));
        let endpoint = ipc_endpoint();
        let player = Player {
            core: Arc::clone(&core),
            dirty: Arc::clone(&dirty),
        };
        thread::spawn(move || start_player(core, dirty, endpoint));
        player
    }

    pub fn view(&self) -> View {
        let core = lock(&self.core);
        let entry = core.entries.get(core.index);
        View {
            title: entry.map(|e| e.title.clone()).unwrap_or_default(),
            status: core.status.clone(),
            position: core.position,
            duration: core.duration,
            volume: core.volume,
            speed: core.speed,
            quality: core.quality,
        }
    }

    pub fn stop(&self) {
        let mut core = lock(&self.core);
        if !core.stopped {
            core.stopped = true;
            let _ = send_command(&mut core, vec!["quit".to_string()]);
            core.writer = None;
            if let Some(mut child) = core.child.take() {
                let _ = child.wait();
            }
        }
    }

    pub fn toggle_pause(&self) {
        let mut core = lock(&self.core);
        if core.stopped {
            return;
        }
        match core.status {
            Status::Finished => {
                core.position = 0.0;
                core.status = Status::Loading;
                if let Some(entry) = core.entries.get(core.index).cloned() {
                    load_entry(&mut core, &entry, None);
                }
            }
            Status::Failed(_) => {
                core.status = Status::Loading;
                if let Some(entry) = core.entries.get(core.index).cloned() {
                    load_entry(&mut core, &entry, None);
                }
            }
            _ => {
                let _ = send_command(&mut core, vec!["cycle".to_string(), "pause".to_string()]);
            }
        }
        set_dirty(&self.dirty);
    }

    pub fn seek_by(&self, delta: f64) {
        let mut core = lock(&self.core);
        if core.stopped || !matches!(core.status, Status::Playing | Status::Paused) {
            return;
        }
        let target = (core.position + delta).clamp(0.0, core.duration.max(0.0));
        core.position = target;
        let _ = send_command(
            &mut core,
            vec![
                "seek".to_string(),
                format!("{}", target),
                "absolute".to_string(),
            ],
        );
        set_dirty(&self.dirty);
    }

    pub fn seek_ratio(&self, ratio: f64) {
        let mut core = lock(&self.core);
        if core.stopped
            || !matches!(core.status, Status::Playing | Status::Paused)
            || core.duration <= 0.0
        {
            return;
        }
        let target = ratio.clamp(0.0, 1.0) * core.duration;
        core.position = target;
        let _ = send_command(
            &mut core,
            vec![
                "seek".to_string(),
                format!("{}", target),
                "absolute".to_string(),
            ],
        );
        set_dirty(&self.dirty);
    }

    pub fn volume_by(&self, delta: f64) {
        let mut core = lock(&self.core);
        if core.stopped {
            return;
        }
        core.volume = (core.volume + delta).clamp(0.0, 100.0);
        let volume = core.volume;
        let _ = send_command(
            &mut core,
            vec![
                "set_property".to_string(),
                "volume".to_string(),
                format!("{}", volume),
            ],
        );
        set_dirty(&self.dirty);
    }

    pub fn speed_by(&self, delta: f64) {
        let mut core = lock(&self.core);
        if core.stopped {
            return;
        }
        let next = ((core.speed + delta) * 100.0).round() / 100.0;
        core.speed = next.clamp(0.25, 4.0);
        let speed = core.speed;
        let _ = send_command(
            &mut core,
            vec![
                "set_property".to_string(),
                "speed".to_string(),
                format!("{}", speed),
            ],
        );
        set_dirty(&self.dirty);
    }

    pub fn quality_by(&self, direction: i32) {
        let mut core = lock(&self.core);
        if core.stopped {
            return;
        }
        let next = (core.quality as i32 + direction)
            .clamp(0, QUALITIES.len() as i32 - 1) as usize;
        if next == core.quality {
            return;
        }
        core.quality = next;
        let command = vec![
            "set_property".to_string(),
            "ytdl-format".to_string(),
            quality_format(next),
        ];
        let _ = send_command(&mut core, command);
        if let Some(entry) = core.entries.get(core.index).cloned() {
            let start = core.position;
            core.status = Status::Loading;
            load_entry(&mut core, &entry, if start > 0.0 { Some(start) } else { None });
        }
        set_dirty(&self.dirty);
    }

    pub fn previous(&self) -> bool {
        let mut core = lock(&self.core);
        if core.stopped || core.index == 0 {
            return false;
        }
        core.index -= 1;
        core.position = 0.0;
        core.duration = 0.0;
        core.status = Status::Loading;
        if let Some(entry) = core.entries.get(core.index).cloned() {
            load_entry(&mut core, &entry, None);
        }
        set_dirty(&self.dirty);
        true
    }

    pub fn next(&self) -> bool {
        let mut core = lock(&self.core);
        if core.stopped || core.index + 1 >= core.entries.len() {
            return false;
        }
        core.index += 1;
        core.position = 0.0;
        core.duration = 0.0;
        core.status = Status::Loading;
        if let Some(entry) = core.entries.get(core.index).cloned() {
            load_entry(&mut core, &entry, None);
        }
        set_dirty(&self.dirty);
        true
    }
}


fn find_seven_zip() -> Option<PathBuf> {
    for name in ["7z", "7za"] {
        if let Some(found) = engine::find_in_path(name) {
            if found.is_file() {
                return Some(found);
            }
        }
    }
    let candidates = [
        "C:/Program Files/7-Zip/7z.exe",
        "C:/Program Files (x86)/7-Zip/7z.exe",
    ];
    for candidate in candidates {
        let path = PathBuf::from(candidate);
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

fn find_or_install_mpv() -> Result<PathBuf, String> {
    let name = if cfg!(target_os = "windows") {
        "mpv.exe"
    } else {
        "mpv"
    };
    if let Some(dir) = engine::executable_dir() {
        for candidate in [dir.join(name), dir.join("bin").join(name)] {
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    if let Some(found) = engine::find_in_path("mpv")
        && found.is_file()
    {
        return Ok(found);
    }
    if !cfg!(target_os = "windows") {
        return Err("mpv is not installed. Install mpv and restart.".to_string());
    }

    let dir = engine::executable_dir()
        .or_else(|| std::env::current_dir().ok())
        .ok_or_else(|| "could not find the app folder".to_string())?;
    let target = dir.join(name);
    let work = std::env::temp_dir().join(format!("ytdl-tui-mpv-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).map_err(|error| error.to_string())?;

    let response = ureq::get("https://api.github.com/repos/shinchiro/mpv-winbuild-cmake/releases/latest")
        .set("User-Agent", "YTDL-TUI")
        .call()
        .map_err(|error| format!("could not query the mpv release: {}", error))?;
    let mut body = String::new();
    response
        .into_reader()
        .read_to_string(&mut body)
        .map_err(|error| error.to_string())?;
    let json: Value = serde_json::from_str(&body).map_err(|error| error.to_string())?;
    let assets = json
        .get("assets")
        .and_then(|value| value.as_array())
        .ok_or_else(|| "the mpv release has no assets".to_string())?;
    let asset_url = assets
        .iter()
        .filter_map(|asset| {
            let asset_name = asset.get("name")?.as_str()?;
            if !asset_name.starts_with("mpv-x86_64-") || !asset_name.ends_with(".7z") {
                return None;
            }
            if asset_name.contains("dev") {
                return None;
            }
            asset
                .get("browser_download_url")
                .and_then(|value| value.as_str())
                .map(|value| value.to_string())
        })
        .next()
        .ok_or_else(|| "no mpv asset was found".to_string())?;

    let archive = work.join("mpv.7z");
    engine::fetch_file(&asset_url, &archive, &mut |_, _| {}).map_err(|error| error.to_string())?;
    let unpacked = if let Some(seven_zip) = find_seven_zip() {
        Command::new(seven_zip)
            .arg("x")
            .arg(&archive)
            .arg(format!("-o{}", work.display()))
            .arg("-y")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    } else {
        engine::unpack(&archive, &work)
    };
    if !unpacked {
        let _ = std::fs::remove_dir_all(&work);
        return Err("could not unpack mpv (install 7-Zip or put 7z on PATH)".to_string());
    }
    let found = engine::find_file(&work, name, 5)
        .ok_or_else(|| "mpv.exe was not found in the archive".to_string())?;
    std::fs::copy(&found, &target).map_err(|error| error.to_string())?;
    engine::make_runnable(&target);
    let _ = std::fs::remove_dir_all(&work);
    if target.is_file() {
        Ok(target)
    } else {
        Err("mpv could not be installed".to_string())
    }
}

fn start_player(core: Arc<Mutex<Core>>, dirty: Arc<AtomicBool>, endpoint: String) {
    let mpv = match find_or_install_mpv() {
        Ok(path) => path,
        Err(error) => {
            let mut state = lock(&core);
            state.status = Status::Failed(error);
            set_dirty(&dirty);
            return;
        }
    };
    let (ytdlp, cookies, quality) = {
        let state = lock(&core);
        (state.ytdlp.clone(), state.cookies, state.quality)
    };
    let raw = engine::yt_dlp_raw_options(cookies);

    let mut command = Command::new(&mpv);
    command
        .arg("--no-config")
        .arg("--idle=yes")
        .arg("--force-window=yes")
        .arg("--really-quiet")
        .arg(format!("--input-ipc-server={}", endpoint))
        .arg(format!("--ytdl-format={}", quality_format(quality)))
        .arg(format!("--script-opts=ytdl_hook-ytdl_path={}", ytdlp.display()));
    if !raw.is_empty() {
        command.arg(format!("--ytdl-raw-options={}", raw));
    }
    command.stdout(Stdio::null()).stderr(Stdio::null());

    let child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            let mut state = lock(&core);
            state.status = Status::Failed(format!("could not start mpv: {}", error));
            set_dirty(&dirty);
            return;
        }
    };
    {
        let mut state = lock(&core);
        state.child = Some(child);
    }

    let pipe = match open_pipe(&endpoint) {
        Ok(pipe) => pipe,
        Err(error) => {
            let mut state = lock(&core);
            state.status = Status::Failed(format!("could not open the mpv pipe: {}", error));
            set_dirty(&dirty);
            return;
        }
    };
    let reader_pipe = match pipe.duplicate() {
        Ok(pipe) => pipe,
        Err(error) => {
            let mut state = lock(&core);
            state.status = Status::Failed(error.to_string());
            set_dirty(&dirty);
            return;
        }
    };
    let writer_pipe = pipe;
    {
        let mut state = lock(&core);
        state.writer = Some(Box::new(writer_pipe));
    }

    let core_for_reader = Arc::clone(&core);
    let dirty_for_reader = Arc::clone(&dirty);
    thread::spawn(move || read_events(reader_pipe, core_for_reader, dirty_for_reader));

    {
        let mut state = lock(&core);
        for (id, name) in [
            (1i64, "time-pos"),
            (2i64, "duration"),
            (3i64, "pause"),
            (4i64, "eof-reached"),
            (5i64, "volume"),
            (6i64, "speed"),
        ] {
            let _ = send_command(
                &mut state,
                vec![
                    "observe_property".to_string(),
                    id.to_string(),
                    name.to_string(),
                ],
            );
        }
        state.status = Status::Loading;
        if let Some(entry) = state.entries.get(state.index).cloned() {
            load_entry(&mut state, &entry, None);
        }
    }
    set_dirty(&dirty);
}

fn read_events(pipe: Pipe, core: Arc<Mutex<Core>>, dirty: Arc<AtomicBool>) {
    let mut reader = BufReader::new(pipe);
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(_) => break,
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let value: Value = match serde_json::from_str(trimmed) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let event = value.get("event").and_then(|item| item.as_str()).unwrap_or("");
        if event == "property-change" {
            let name = value.get("name").and_then(|item| item.as_str()).unwrap_or("");
            let data = value.get("data");
            let mut state = lock(&core);
            match name {
                "time-pos" => {
                    if let Some(number) = data.and_then(|item| item.as_f64()) {
                        state.position = number;
                    }
                }
                "duration" => {
                    if let Some(number) = data.and_then(|item| item.as_f64()) {
                        state.duration = number;
                    }
                }
                "pause" => {
                    let paused = data.and_then(|item| item.as_bool()).unwrap_or(false);
                    if matches!(state.status, Status::Playing | Status::Paused | Status::Loading) {
                        state.status = if paused { Status::Paused } else { Status::Playing };
                    }
                }
                "eof-reached" => {
                    let eof = data.and_then(|item| item.as_bool()).unwrap_or(false);
                    if eof {
                        advance_current(&mut state);
                    }
                }
                "volume" => {
                    if let Some(number) = data.and_then(|item| item.as_f64()) {
                        state.volume = number;
                    }
                }
                "speed" => {
                    if let Some(number) = data.and_then(|item| item.as_f64()) {
                        state.speed = number;
                    }
                }
                _ => {}
            }
            drop(state);
            set_dirty(&dirty);
        } else if event == "file-loaded" {
            let mut state = lock(&core);
            state.status = Status::Playing;
            drop(state);
            set_dirty(&dirty);
        } else if event == "end-file" {
            let reason = value.get("reason").and_then(|item| item.as_str()).unwrap_or("");
            if reason == "eof" || reason == "error" {
                let mut state = lock(&core);
                if reason == "error" {
                    let error = value
                        .get("error")
                        .and_then(|item| item.as_str())
                        .unwrap_or("playback error")
                        .to_string();
                    state.status = Status::Failed(error);
                } else {
                    advance_current(&mut state);
                }
                drop(state);
                set_dirty(&dirty);
            }
        }
    }

    let mut state = lock(&core);
    if !state.stopped {
        state.status = Status::Failed("the player closed".to_string());
    }
    drop(state);
    set_dirty(&dirty);
}
