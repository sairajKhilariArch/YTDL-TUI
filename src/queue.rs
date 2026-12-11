//! Download queue: the jobs, the scheduler that runs them, and the controls
//! for one job (pause, resume, cancel, retry, reorder).
//!
//! A job owns the exact yt-dlp command it will run, so changing the wizard
//! after queueing never alters work already in the queue. Pause and cancel
//! work by killing the child process; yt-dlp leaves a `.part` file behind, so
//! resuming continues where it stopped.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::engine::{log_line, read_stderr, read_stdout, yt_dlp_extras, yt_dlp_notes};
use crate::stats::Progress;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum JobState {
    Queued,
    Running,
    Paused,
    Done,
    Failed,
    Canceled,
}

impl JobState {
    pub fn label(self) -> &'static str {
        match self {
            JobState::Queued => "queued",
            JobState::Running => "running",
            JobState::Paused => "paused",
            JobState::Done => "done",
            JobState::Failed => "failed",
            JobState::Canceled => "canceled",
        }
    }

    /// No further work will happen without an explicit retry.
    pub fn is_terminal(self) -> bool {
        matches!(self, JobState::Done | JobState::Failed | JobState::Canceled)
    }
}

/// Everything one job needs; captured when the item is queued.
#[derive(Clone)]
pub struct JobSpec {
    pub title: String,
    pub url: String,
    pub dir: PathBuf,
    pub template: String,
    pub format: String,
    /// Merge container (mp4, mkv, webm) or, for audio, the extension.
    pub container: String,
    /// Empty for a video download; the target format when audio is extracted.
    pub audio_format: String,
    pub bitrate: String,
    pub extras: usize,
    pub cookies: usize,
}

impl JobSpec {
    /// True when the job extracts audio instead of downloading video.
    fn wants_audio(&self) -> bool {
        !self.audio_format.is_empty()
    }
}

pub struct Job {
    pub id: usize,
    pub spec: JobSpec,
    pub state: JobState,
    pub error: String,
    pub output: Option<PathBuf>,
    pub log: Arc<Mutex<Vec<String>>>,
    /// Decoded progress of the attempt in flight.
    pub progress: Arc<Mutex<Progress>>,
    child: Option<Child>,
}

impl Job {
    /// One line describing where the job stands: its progress while running,
    /// the reason it failed, or the file it produced.
    pub fn summary(&self) -> String {
        if self.state == JobState::Failed && !self.error.is_empty() {
            return self.error.clone();
        }
        if let Some(path) = &self.output {
            return path.display().to_string();
        }
        if let Ok(log) = self.log.lock()
            && let Some(line) = log.iter().rev().find(|line| line.starts_with("[download]")) {
                return line.trim().to_string();
            }
        String::new()
    }
}

/// The most downloads that may run at the same time.
pub const MAX_CONCURRENT: usize = 100;

pub struct QueueState {
    pub jobs: Vec<Job>,
    /// How many jobs may run at once.
    pub max_concurrent: usize,
    next_id: usize,
}

pub type Queue = Arc<Mutex<QueueState>>;

pub fn new_queue(max_concurrent: usize) -> Queue {
    Arc::new(Mutex::new(QueueState {
        jobs: Vec::new(),
        max_concurrent: max_concurrent.clamp(1, MAX_CONCURRENT),
        next_id: 0,
    }))
}

fn state_of(queue: &Queue, id: usize) -> Option<JobState> {
    let state = queue.lock().ok()?;
    state
        .jobs
        .iter()
        .find(|job| job.id == id)
        .map(|job| job.state)
}

/// Adds jobs at the end of the queue and returns the index of the first one.
pub fn enqueue(queue: &Queue, specs: Vec<JobSpec>) -> usize {
    let mut state = match queue.lock() {
        Ok(state) => state,
        Err(poisoned) => poisoned.into_inner(),
    };
    let first = state.jobs.len();
    for spec in specs {
        let id = state.next_id;
        state.next_id += 1;
        state.jobs.push(Job {
            id,
            spec,
            state: JobState::Queued,
            error: String::new(),
            output: None,
            log: Arc::new(Mutex::new(Vec::new())),
            progress: Arc::new(Mutex::new(Progress::default())),
            child: None,
        });
    }
    first
}

/// Jobs are addressed by id, never by position: reordering the list while a
/// job runs must not make a worker update (or kill) a different job.
fn with_job(queue: &Queue, id: usize, change: impl FnOnce(&mut Job)) {
    if let Ok(mut state) = queue.lock()
        && let Some(job) = state.jobs.iter_mut().find(|job| job.id == id) {
            change(job);
        }
}

/// Applies a change to the job on a given row. The screens address jobs by
/// row and the workers by id, so the two lookups must never be swapped.
fn with_index(queue: &Queue, index: usize, change: impl FnOnce(&mut Job)) {
    if let Ok(mut state) = queue.lock()
        && let Some(job) = state.jobs.get_mut(index) {
            change(job);
        }
}

/// Pauses a queued or running job. A running one is killed and keeps its
/// partial file, so resuming continues from there.
pub fn pause(queue: &Queue, index: usize) {
    with_index(queue, index, |job| {
        if matches!(job.state, JobState::Queued | JobState::Running) {
            job.state = JobState::Paused;
        }
    });
}

pub fn resume(queue: &Queue, index: usize) {
    with_index(queue, index, |job| {
        if job.state == JobState::Paused {
            job.state = JobState::Queued;
        }
    });
}

pub fn cancel(queue: &Queue, index: usize) {
    with_index(queue, index, |job| {
        if !job.state.is_terminal() {
            job.state = JobState::Canceled;
        }
    });
}

/// Queues a failed, canceled or finished job again, where it sits.
pub fn retry(queue: &Queue, index: usize) {
    with_index(queue, index, |job| {
        if job.state.is_terminal() {
            job.state = JobState::Queued;
            job.error.clear();
            job.output = None;
            if let Ok(mut log) = job.log.lock() {
                log.clear();
            }
            if let Ok(mut progress) = job.progress.lock() {
                *progress = Progress::default();
            }
        }
    });
}

/// Swaps a job with its neighbour; running jobs stay where they are. Says
/// whether the rows changed, so the caller only follows a move that happened.
pub fn move_job(queue: &Queue, index: usize, up: bool) -> bool {
    if let Ok(mut state) = queue.lock() {
        let len = state.jobs.len();
        if index >= len {
            return false;
        }
        let other = if up {
            if index == 0 {
                return false;
            }
            index - 1
        } else {
            if index + 1 >= len {
                return false;
            }
            index + 1
        };
        if state.jobs[index].state == JobState::Running
            || state.jobs[other].state == JobState::Running
        {
            return false;
        }
        state.jobs.swap(index, other);
        return true;
    }
    false
}

pub fn set_max_concurrent(queue: &Queue, max: usize) {
    if let Ok(mut state) = queue.lock() {
        state.max_concurrent = max.clamp(1, MAX_CONCURRENT);
    }
}

/// Runs the queue: whenever a slot is free, the next queued job is started.
pub fn start_supervisor(queue: Queue, ytdlp: PathBuf) {
    thread::spawn(move || {
        loop {
            thread::sleep(Duration::from_millis(60));

            let mut started: Vec<usize> = Vec::new();
            {
                let mut state = match queue.lock() {
                    Ok(state) => state,
                    Err(poisoned) => poisoned.into_inner(),
                };
                let max = state.max_concurrent.max(1);
                let mut running = state
                    .jobs
                    .iter()
                    .filter(|job| job.state == JobState::Running)
                    .count();
                for job in state.jobs.iter_mut() {
                    if running >= max {
                        break;
                    }
                    if job.state == JobState::Queued {
                        job.state = JobState::Running;
                        job.error.clear();
                        started.push(job.id);
                        running += 1;
                    }
                }
            }

            for id in started {
                let queue = Arc::clone(&queue);
                let ytdlp = ytdlp.clone();
                thread::spawn(move || run_job(&queue, id, &ytdlp));
            }
        }
    });
}

/// Whether a finished file for this job is already in the target folder.
///
/// The file name comes from the output template: an optional folder part,
/// an optional number or date prefix, then the title and the extension.
/// yt-dlp replaces characters that cannot be in a file name and trims the
/// result, so the scan compares against those cleaned forms too.
///
/// The whole folder tree is scanned, because the file may sit in a volume
/// or artist subfolder. A `.part` file does not count, an empty file does
/// not count, and a subtitle or thumbnail with the same name does not count
/// either - the extension must be the one this job would produce.
fn existing_output(spec: &JobSpec) -> Option<PathBuf> {
    let extension = if spec.wants_audio() {
        spec.audio_format.clone()
    } else {
        spec.container.clone()
    };
    let wanted = expected_titles(spec);
    if wanted.is_empty() || extension.is_empty() {
        return None;
    }
    scan_folder_for(&spec.dir, &wanted, &extension)
}

/// The title forms a file name can take for one job: the raw title, and the
/// cleaned form yt-dlp writes (illegal characters replaced, the ends trimmed
/// and cut to 200 characters). A number prefix is dropped by the suffix
/// match in `title_matches`; a date prefix is matched the same way.
fn expected_titles(spec: &JobSpec) -> Vec<String> {
    let title = spec.title.trim();
    if title.is_empty() {
        return Vec::new();
    }
    let mut names = Vec::new();
    let mut push = |name: String| {
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    };
    push(title.to_string());
    push(clean_title(title));
    names
}

/// yt-dlp's file name cleanup: illegal characters become `_`, the ends are
/// trimmed, and very long names are cut.
fn clean_title(title: &str) -> String {
    let mut cleaned = String::with_capacity(title.len());
    for ch in title.chars() {
        if "\\/:*?\"<>|".contains(ch) || ch.is_control() {
            cleaned.push('_');
        } else {
            cleaned.push(ch);
        }
    }
    let trimmed = cleaned.trim().trim_matches('.').trim();
    trimmed.chars().take(200).collect()
}

/// Scans `root` and every folder inside it for a finished file with one of
/// the wanted titles and the wanted extension. Hidden folders and the
/// usual build folders are skipped, and the walk stops after a sane number
/// of folders so a huge tree cannot stall the queue.
fn scan_folder_for(root: &Path, titles: &[String], extension: &str) -> Option<PathBuf> {
    let wanted_ext = extension.trim_start_matches('.').to_ascii_lowercase();
    let mut pending: Vec<PathBuf> = vec![root.to_path_buf()];
    let mut visited = 0usize;
    while let Some(folder) = pending.pop() {
        visited += 1;
        if visited > 5000 {
            break;
        }
        let Ok(entries) = fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                let name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if !skip_folder(&name) {
                    pending.push(path);
                }
            } else if is_finished_file(&path, titles, &wanted_ext) {
                return Some(path);
            }
        }
    }
    None
}

/// Folders a download never targets; walking into them only wastes time.
fn skip_folder(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name == ".git"
        || name == "node_modules"
        || name == "target"
        || name == ".cache"
        || name.starts_with('.')
}

/// A candidate output file: a real file, not empty, not a `.part` file, with
/// the wanted extension and a title (optionally behind a number or date
/// prefix) that matches one of the wanted titles.
fn is_finished_file(path: &Path, titles: &[String], extension: &str) -> bool {
    let Some(name) = path.file_name().map(|name| name.to_string_lossy().into_owned()) else {
        return false;
    };
    if name.ends_with(".part") || name.ends_with(".ytdl") {
        return false;
    }
    let Some(ext) = path.extension().map(|ext| ext.to_string_lossy().to_ascii_lowercase()) else {
        return false;
    };
    if ext != extension {
        return false;
    }
    let Some(stem) = path.file_stem().map(|stem| stem.to_string_lossy().into_owned()) else {
        return false;
    };
    if !titles.iter().any(|wanted| title_matches(&stem, wanted)) {
        return false;
    }
    fs::metadata(path).map(|meta| meta.len() > 0).unwrap_or(false)
}

/// Matches a file stem against one wanted title. yt-dlp may add a number
/// prefix (`01 - Title`) or a date prefix (`20240115_Title`); both are a
/// suffix match behind a separator, so a longer title that merely ends with
/// the wanted one is not a match.
fn title_matches(stem: &str, wanted: &str) -> bool {
    if stem == wanted {
        return true;
    }
    let Some(suffix) = stem.strip_suffix(wanted) else {
        return false;
    };
    let prefix = suffix.trim_end();
    if prefix.is_empty() {
        return false;
    }
    let last = prefix.chars().last().unwrap_or_default();
    if matches!(last, '-' | '_' | ' ' | '.' | ')' | ']') {
        return true;
    }
    prefix.chars().all(|ch| ch.is_ascii_digit())
}

fn log_lines(queue: &Queue, id: usize, lines: Vec<String>) {
    with_job(queue, id, |job| {
        if let Ok(mut log) = job.log.lock() {
            log.extend(lines);
        }
    });
}

fn finish(queue: &Queue, id: usize, state: JobState, error: String, output: Option<PathBuf>) {
    with_job(queue, id, |job| {
        job.state = state;
        job.error = error;
        job.output = output;
        job.child = None;
    });
}

/// What one rung of the download ladder allows.
struct Rung {
    /// Ask other YouTube clients for the streams, for a rejected request.
    other_clients: bool,
    /// Embed thumbnails, subtitles and chapters (all of which need FFmpeg).
    extras: bool,
    /// Take one finished file with nothing merged, converted or embedded, so
    /// a source whose streams do not fit the chosen container still lands.
    bare: bool,
}

/// The four rungs: the chosen settings, then other clients, then the same
/// without extras, then one plain file.
const LADDER: [Rung; 4] = [
    Rung { other_clients: false, extras: true, bare: false },
    Rung { other_clients: true, extras: true, bare: false },
    Rung { other_clients: true, extras: false, bare: false },
    Rung { other_clients: true, extras: false, bare: true },
];

/// Downloads one job, walking the ladder in `LADDER`. A 429 or the bot check
/// is answered with a pause instead of an immediate retry.
fn run_job(queue: &Queue, id: usize, ytdlp: &Path) {
    let (spec, log, progress) = {
        let state = match queue.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        };
        let Some(job) = state.jobs.iter().find(|job| job.id == id) else {
            return;
        };
        (
            job.spec.clone(),
            Arc::clone(&job.log),
            Arc::clone(&job.progress),
        )
    };

    if let Err(error) = fs::create_dir_all(&spec.dir) {
        log_line(
            &log,
            format!("ERR: could not create {}: {}", spec.dir.display(), error),
        );
        finish(queue, id, JobState::Failed, error.to_string(), None);
        return;
    }

    // Already on disk? Then the download is done without touching the
    // network. The whole target folder tree is scanned, because the file
    // may be in a volume or artist subfolder.
    if let Some(found) = existing_output(&spec) {
        log_line(&log, format!("Already downloaded: {}", found.display()));
        log_line(&log, "Done: file already present".to_string());
        if let Ok(mut slot) = progress.lock() {
            let size = fs::metadata(&found).map(|meta| meta.len()).unwrap_or(0);
            *slot = Progress {
                percent: 100.0,
                downloaded: size,
                total: Some(size),
                speed: None,
                eta: Some(0),
            };
        }
        finish(queue, id, JobState::Done, String::new(), Some(found));
        return;
    }

    log_line(&log, format!("Saving to: {}", spec.dir.display()));
    log_line(&log, format!("Using yt-dlp: {}", ytdlp.display()));
    log_line(
        &log,
        format!(
            "Format: {} ({})",
            spec.format,
            if spec.wants_audio() {
                format!("extract {} at {}", spec.audio_format, spec.bitrate)
            } else {
                format!("merge to {}", spec.container)
            }
        ),
    );
    log_lines(queue, id, yt_dlp_notes(spec.cookies));

    let mut last_error = String::new();

    for (attempt, step) in LADDER.iter().enumerate() {
        if state_of(queue, id) != Some(JobState::Running) {
            return;
        }

        if attempt > 0 {
            let plain = if step.bare {
                " (plain file, nothing merged or converted)"
            } else {
                ""
            };
            log_line(
                &log,
                format!(
                    "  retry {}/{} - previous attempt: {}{}",
                    attempt,
                    LADDER.len() - 1,
                    last_error,
                    plain
                ),
            );
            let throttle = last_error.contains("429")
                || last_error.contains("Sign in to confirm")
                || last_error.contains("not a bot");
            let seconds = if throttle { 4 * attempt as u64 } else { 1 };
            for _ in 0..seconds * 10 {
                thread::sleep(Duration::from_millis(100));
                if state_of(queue, id) != Some(JobState::Running) {
                    return;
                }
            }
        }

        let format = if !step.bare {
            spec.format.as_str()
        } else if spec.wants_audio() {
            "ba/b"
        } else {
            "b"
        };

        let mut cmd = Command::new(ytdlp);
        cmd.arg("-P").arg(&spec.dir).args(["-f", format]);
        cmd.args([
            "--no-playlist",
            "--ignore-errors",
            "--no-overwrites",
            "--continue",
        ]);
        cmd.args([
            "--retries",
            "10",
            "--fragment-retries",
            "10",
            "--retry-sleep",
            "1",
            // Pull the pieces of one file at the same time. This is the biggest
            // single download-speed gain yt-dlp offers; without it every file
            // arrives one fragment at a time.
            "--concurrent-fragments",
            "5",
            // The progress box does not need a fresh line every fragment.
            "--progress-delta",
            "0.25",
        ]);
        cmd.args(yt_dlp_extras(spec.cookies));

        if step.other_clients {
            cmd.args([
                "--extractor-args",
                "youtube:player_client=android_vr,tv,web_safari",
            ]);
        }

        if step.extras {
            cmd.args([
                "--embed-thumbnail",
                "--add-metadata",
                "--convert-thumbnails",
                "jpg",
            ]);
            if spec.extras == 1 || spec.extras == 3 {
                cmd.args(["--write-auto-subs", "--embed-subs", "--sub-langs", "en.*"]);
            }
            if spec.extras == 2 || spec.extras == 3 {
                cmd.arg("--embed-chapters");
            }
        }

        if !step.bare {
            if spec.wants_audio() {
                cmd.args([
                    "-x",
                    "--audio-format",
                    &spec.audio_format,
                    "--audio-quality",
                    &spec.bitrate,
                ]);
            } else {
                cmd.args(["--merge-output-format", &spec.container]);
            }
        }

        cmd.arg("-o")
            .arg(&spec.template)
            .args(["--print", "after_move:FILE::%(filepath)s"])
            .args(["--newline", "--progress"])
            .arg(&spec.url)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(error) => {
                last_error = format!("could not start yt-dlp: {}", error);
                continue;
            }
        };

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let stdout_logs = Arc::clone(&log);
        let stderr_logs = Arc::clone(&log);
        let stdout_progress = Arc::clone(&progress);
        let stderr_progress = Arc::clone(&progress);
        let stdout_handle =
            stdout.map(|out| thread::spawn(move || read_stdout(out, &stdout_logs, &stdout_progress)));
        let stderr_handle =
            stderr.map(|err| thread::spawn(move || read_stderr(err, &stderr_logs, &stderr_progress)));

        // Hand the process over so pause and cancel can kill it.
        with_job(queue, id, |job| job.child = Some(child));

        let status = loop {
            let mut exit = None;
            let mut stop = false;
            {
                let mut state = match queue.lock() {
                    Ok(state) => state,
                    Err(poisoned) => poisoned.into_inner(),
                };
                if let Some(job) = state.jobs.iter_mut().find(|job| job.id == id) {
                    stop = job.state != JobState::Running;
                    if !stop
                        && let Some(child) = job.child.as_mut()
                            && let Ok(Some(done)) = child.try_wait() {
                                exit = Some(done);
                            }
                    if exit.is_some() {
                        job.child = None;
                    }
                }
            }

            if stop {
                // Paused or canceled while running: end the process and leave
                // the job in the state the user chose.
                if let Ok(mut state) = queue.lock()
                    && let Some(job) = state.jobs.iter_mut().find(|job| job.id == id)
                        && let Some(mut child) = job.child.take() {
                            let _ = child.kill();
                            let _ = child.wait();
                        }
                return;
            }

            match exit {
                Some(status) => break status,
                None => thread::sleep(Duration::from_millis(80)),
            }
        };

        let written = stdout_handle
            .and_then(|handle| handle.join().ok())
            .unwrap_or_default();
        let error = stderr_handle
            .and_then(|handle| handle.join().ok())
            .flatten();

        if state_of(queue, id) != Some(JobState::Running) {
            return;
        }

        if let Some(path) = written.into_iter().find(|path| path.is_file()) {
            log_line(&log, format!("Done: {}", path.display()));
            finish(queue, id, JobState::Done, String::new(), Some(path));
            return;
        }
        if status.success() {
            log_line(&log, "Done: file already present".to_string());
            finish(queue, id, JobState::Done, String::new(), None);
            return;
        }

        last_error = error.unwrap_or_else(|| "no file was produced".to_string());

        // Merging, MP3 conversion and thumbnails all need FFmpeg, so
        // repeating the same command cannot succeed. Say what is missing
        // instead of spending three more attempts on it.
        if last_error.contains("ffmpeg not found") {
            let reason = "FFmpeg is not installed: merging video and audio, MP3 conversion and thumbnails need it. Install FFmpeg, then press r to retry.";
            log_line(&log, format!("Failed: {}", reason));
            log_line(&log, format!("  yt-dlp said: {}", last_error));
            log_line(
                &log,
                "Hint: on Windows run `winget install Gyan.FFmpeg`, then reopen the terminal."
                    .to_string(),
            );
            finish(queue, id, JobState::Failed, reason.to_string(), None);
            return;
        }
    }

    log_line(&log, format!("Failed: {}", last_error));
    if last_error.contains("Sign in to confirm") || last_error.contains("429") {
        log_line(
            &log,
            "Hint: YouTube is throttling this address. Press r to retry, or press c and pick the browser you are signed in to YouTube with.",
        );
    }
    finish(queue, id, JobState::Failed, last_error, None);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(title: &str) -> JobSpec {
        JobSpec {
            title: title.to_string(),
            url: "https://example.com/watch?v=1".to_string(),
            dir: PathBuf::from("."),
            template: "%(title)s.%(ext)s".to_string(),
            format: "bestvideo+bestaudio".to_string(),
            container: "mp4".to_string(),
            audio_format: String::new(),
            bitrate: "0".to_string(),
            extras: 0,
            cookies: 0,
        }
    }

    fn titles(queue: &Queue) -> Vec<String> {
        queue
            .lock()
            .unwrap()
            .jobs
            .iter()
            .map(|job| job.spec.title.clone())
            .collect()
    }

    fn state_on(queue: &Queue, index: usize) -> JobState {
        queue.lock().unwrap().jobs[index].state
    }

    #[test]
    fn controls_reach_the_highlighted_row_after_a_reorder() {
        let queue = new_queue(1);
        enqueue(&queue, vec![spec("first"), spec("second")]);
        assert!(move_job(&queue, 0, false));
        assert_eq!(titles(&queue), vec!["second", "first"]);

        pause(&queue, 1);
        assert_eq!(state_on(&queue, 1), JobState::Paused);
        assert_eq!(state_on(&queue, 0), JobState::Queued);

        cancel(&queue, 1);
        assert_eq!(state_on(&queue, 1), JobState::Canceled);
        retry(&queue, 1);
        assert_eq!(state_on(&queue, 1), JobState::Queued);
    }

    #[test]
    fn a_move_that_cannot_happen_says_so() {
        let queue = new_queue(1);
        enqueue(&queue, vec![spec("only")]);
        assert!(!move_job(&queue, 0, true));
        assert!(!move_job(&queue, 0, false));
        assert!(!move_job(&queue, 5, true));
    }

    #[test]
    fn scans_find_a_file_with_the_same_title_in_a_subfolder() {
        let root = std::env::temp_dir().join(format!("ytdl-scan-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let sub = root.join("Some Artist");
        fs::create_dir_all(&sub).unwrap();
        let file = sub.join("My Song.mp4");
        fs::write(&file, b"data").unwrap();

        let mut s = spec("My Song");
        s.dir = root.clone();
        s.template = "%(uploader)s/%(title)s.mp4".to_string();
        assert_eq!(existing_output(&s), Some(file));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn scans_skip_part_files_and_empty_files() {
        let root = std::env::temp_dir().join(format!("ytdl-scan-test2-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("My Song.mp4.part"), b"data").unwrap();
        fs::write(root.join("Empty.mp4"), b"").unwrap();

        let mut s = spec("My Song");
        s.dir = root.clone();
        assert_eq!(existing_output(&s), None);
        s = spec("Empty");
        s.dir = root.clone();
        assert_eq!(existing_output(&s), None);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn scans_match_a_number_prefix_and_a_cleaned_title() {
        let root = std::env::temp_dir().join(format!("ytdl-scan-test3-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("03 - My Song.mp4"), b"data").unwrap();
        fs::write(root.join("What_ Is_ This_.mp3"), b"data").unwrap();

        let mut s = spec("My Song");
        s.dir = root.clone();
        s.template = "%(title)s.mp4".to_string();
        assert_eq!(existing_output(&s), Some(root.join("03 - My Song.mp4")));

        let mut a = spec("What: Is/ This?");
        a.dir = root.clone();
        a.audio_format = "mp3".to_string();
        a.container = "mp3".to_string();
        a.template = "%(title)s.mp3".to_string();
        assert_eq!(existing_output(&a), Some(root.join("What_ Is_ This_.mp3")));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn scans_do_not_match_a_different_title_that_ends_the_same() {
        let root = std::env::temp_dir().join(format!("ytdl-scan-test4-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("My Other Song.mp4"), b"data").unwrap();

        let mut s = spec("Song");
        s.dir = root.clone();
        assert_eq!(existing_output(&s), None);

        let _ = fs::remove_dir_all(&root);
    }
}
