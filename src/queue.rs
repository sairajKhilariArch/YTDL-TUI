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

use crate::stats::Progress;
use crate::{log_line, read_stderr, read_stdout, yt_dlp_extras, yt_dlp_notes};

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
        if let Ok(log) = self.log.lock() {
            if let Some(line) = log.iter().rev().find(|line| line.starts_with("[download]")) {
                return line.trim().to_string();
            }
        }
        String::new()
    }
}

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
        max_concurrent: max_concurrent.max(1),
        next_id: 0,
    }))
}

fn find(queue: &Queue, id: usize) -> Option<usize> {
    let state = queue.lock().ok()?;
    state.jobs.iter().position(|job| job.id == id)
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
    if let Ok(mut state) = queue.lock() {
        if let Some(job) = state.jobs.iter_mut().find(|job| job.id == id) {
            change(job);
        }
    }
}

/// Applies a change to the job on a given row. The screens address jobs by
/// row and the workers by id, so the two lookups must never be swapped.
fn with_index(queue: &Queue, index: usize, change: impl FnOnce(&mut Job)) {
    if let Ok(mut state) = queue.lock() {
        if let Some(job) = state.jobs.get_mut(index) {
            change(job);
        }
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
        state.max_concurrent = max.clamp(1, 6);
    }
}

/// Runs the queue: whenever a slot is free, the next queued job is started.
pub fn start_supervisor(queue: Queue, ytdlp: PathBuf) {
    thread::spawn(move || {
        loop {
            thread::sleep(Duration::from_millis(120));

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
    let index = match find(queue, id) {
        Some(index) => index,
        None => return,
    };

    let (spec, log, progress) = {
        let state = match queue.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        };
        let job = match state.jobs.get(index) {
            Some(job) => job,
            None => return,
        };
        (
            JobSpec {
                title: job.spec.title.clone(),
                url: job.spec.url.clone(),
                dir: job.spec.dir.clone(),
                template: job.spec.template.clone(),
                format: job.spec.format.clone(),
                container: job.spec.container.clone(),
                audio_format: job.spec.audio_format.clone(),
                bitrate: job.spec.bitrate.clone(),
                extras: job.spec.extras,
                cookies: job.spec.cookies,
            },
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
                    if !stop {
                        if let Some(child) = job.child.as_mut() {
                            if let Ok(Some(done)) = child.try_wait() {
                                exit = Some(done);
                            }
                        }
                    }
                    if exit.is_some() {
                        job.child = None;
                    }
                }
            }

            if stop {
                // Paused or canceled while running: end the process and leave
                // the job in the state the user chose.
                if let Ok(mut state) = queue.lock() {
                    if let Some(job) = state.jobs.iter_mut().find(|job| job.id == id) {
                        if let Some(mut child) = job.child.take() {
                            let _ = child.kill();
                            let _ = child.wait();
                        }
                    }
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
}
