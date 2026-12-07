//! Everything that talks to yt-dlp: the arguments for a job, the progress
//! lines it prints, and the process itself. No UI here, so it stays testable.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// What to download. The same ladder the desktop app uses: the best video plus
/// the best audio, falling back to a single file when the two cannot be merged.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Quality {
    Best,
    P1080,
    P720,
    P480,
    Audio,
}

impl Quality {
    pub const ALL: [Quality; 5] = [
        Quality::Best,
        Quality::P1080,
        Quality::P720,
        Quality::P480,
        Quality::Audio,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Quality::Best => "Best available",
            Quality::P1080 => "1080p",
            Quality::P720 => "720p",
            Quality::P480 => "480p",
            Quality::Audio => "Audio only (MP3)",
        }
    }

    /// The `-f` value. A single-file fallback is always part of it so a link
    /// that only serves pre-muxed streams still downloads.
    pub fn format(self) -> &'static str {
        match self {
            Quality::Best => "bv*+ba/b",
            Quality::P1080 => "bv*[height<=1080]+ba/b[height<=1080]",
            Quality::P720 => "bv*[height<=720]+ba/b[height<=720]",
            Quality::P480 => "bv*[height<=480]+ba/b[height<=480]",
            Quality::Audio => "ba/b",
        }
    }
}

/// One download.
pub struct Plan {
    pub url: String,
    pub quality: Quality,
    pub folder: PathBuf,
}

impl Plan {
    /// The argument list for yt-dlp. `ffmpeg_dir` is where the bundled FFmpeg
    /// sits; yt-dlp does not search the app's library folder by itself.
    pub fn args(&self, ffmpeg_dir: Option<&Path>) -> Vec<String> {
        let mut args: Vec<String> = vec![
            "--newline".into(),
            "--no-playlist".into(),
            "--no-mtime".into(),
            "-P".into(),
            self.folder.display().to_string(),
            "-o".into(),
            "%(title)s.%(ext)s".into(),
            "-f".into(),
            self.quality.format().into(),
        ];
        if self.quality == Quality::Audio {
            args.extend(["-x".into(), "--audio-format".into(), "mp3".into()]);
        } else {
            args.extend(["--merge-output-format".into(), "mp4".into()]);
        }
        if let Some(dir) = ffmpeg_dir {
            args.push("--ffmpeg-location".into());
            args.push(dir.display().to_string());
        }
        args.push(self.url.clone());
        args
    }
}

/// How to start the engine: the program, what to pass it first, and the
/// environment the bundled Python needs.
pub struct Launch {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub envs: Vec<(String, String)>,
}

/// Either the Python inside the APK or a yt-dlp found on `PATH`.
pub enum Engine {
    Bundled {
        interpreter: PathBuf,
        script: PathBuf,
        home: PathBuf,
    },
    System(PathBuf),
}

impl Engine {
    /// The command that runs this plan. The bundled Python gets the yt-dlp
    /// script as its first argument, its own prefix as `PYTHONHOME`, and the
    /// prefix's libraries and certificates in the environment.
    pub fn launch(&self, plan: &Plan, ffmpeg_dir: Option<&Path>) -> Launch {
        let args = plan.args(ffmpeg_dir);
        match self {
            Engine::Bundled {
                interpreter,
                script,
                home,
            } => {
                let mut with_script = Vec::with_capacity(args.len() + 1);
                with_script.push(script.display().to_string());
                with_script.extend(args);
                Launch {
                    program: interpreter.clone(),
                    args: with_script,
                    envs: vec![
                        ("PYTHONHOME".into(), home.display().to_string()),
                        (
                            "LD_LIBRARY_PATH".into(),
                            home.join("lib").display().to_string(),
                        ),
                        (
                            "SSL_CERT_FILE".into(),
                            home.join("etc/tls/cert.pem").display().to_string(),
                        ),
                    ],
                }
            }
            Engine::System(binary) => Launch {
                program: binary.clone(),
                args,
                envs: Vec::new(),
            },
        }
    }
}

/// The percentage at the end of a yt-dlp progress line, if there is one.
/// `[download]  47.3% of 81.55MiB at 2.26MiB/s ETA 00:20` -> 47.3
pub fn percent_of(line: &str) -> Option<f64> {
    let start = line.find('%')?;
    let head = &line[..start];
    let number: String = head
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    if number.is_empty() {
        return None;
    }
    number.parse::<f64>().ok().map(|value| value.clamp(0.0, 100.0))
}

/// A running yt-dlp process and what it has said so far.
pub struct Download {
    pub lines: Arc<Mutex<Vec<String>>>,
    pub percent: Arc<Mutex<Option<f64>>>,
    /// `None` while it runs, then the outcome.
    pub outcome: Arc<Mutex<Option<Result<(), String>>>>,
    child: Arc<Mutex<Option<Child>>>,
}

impl Download {
    pub fn start(launch: Launch) -> Result<Self, String> {
        let mut command = Command::new(&launch.program);
        command
            .args(&launch.args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(Stdio::null());
        for (key, value) in &launch.envs {
            command.env(key, value);
        }
        let mut child = command
            .spawn()
            .map_err(|error| format!("could not start {}: {error}", launch.program.display()))?;

        let lines = Arc::new(Mutex::new(Vec::new()));
        let percent = Arc::new(Mutex::new(None));
        let outcome = Arc::new(Mutex::new(None));

        for stream in [
            child.stdout.take().map(Stream::Out),
            child.stderr.take().map(Stream::Err),
        ]
        .into_iter()
        .flatten()
        {
            let lines = Arc::clone(&lines);
            let percent = Arc::clone(&percent);
            std::thread::spawn(move || {
                let reader: Box<dyn BufRead> = match stream {
                    Stream::Out(out) => Box::new(BufReader::new(out)),
                    Stream::Err(err) => Box::new(BufReader::new(err)),
                };
                for line in reader.lines().map_while(Result::ok) {
                    if let Some(value) = percent_of(&line)
                        && let Ok(mut slot) = percent.lock() {
                            *slot = Some(value);
                        }
                    if let Ok(mut store) = lines.lock() {
                        store.push(line);
                        // A long download should not grow without bound.
                        if store.len() > 500 {
                            store.remove(0);
                        }
                    }
                }
            });
        }

        let child_slot = Arc::new(Mutex::new(Some(child)));
        let waiter = Arc::clone(&child_slot);
        let result = Arc::clone(&outcome);
        std::thread::spawn(move || {
            // The lock is held only for each poll: `cancel` needs it to kill the
            // process, so waiting under it would freeze the button.
            let status = loop {
                let mut guard = waiter.lock().unwrap_or_else(|e| e.into_inner());
                let Some(child) = guard.as_mut() else {
                    break Err("yt-dlp is no longer running".to_string());
                };
                match child.try_wait() {
                    Ok(Some(status)) => {
                        *guard = None;
                        break Ok(status);
                    }
                    Ok(None) => {}
                    Err(error) => {
                        *guard = None;
                        break Err(format!("could not wait for yt-dlp: {error}"));
                    }
                }
                drop(guard);
                std::thread::sleep(Duration::from_millis(150));
            };
            let outcome = match status {
                Ok(status) if status.success() => Ok(()),
                Ok(status) => Err(format!("yt-dlp exited with {status}")),
                Err(error) => Err(error),
            };
            if let Ok(mut slot) = result.lock() {
                *slot = Some(outcome);
            }
        });

        Ok(Self {
            lines,
            percent,
            outcome,
            child: child_slot,
        })
    }

    pub fn cancel(&self) {
        if let Ok(mut guard) = self.child.lock()
            && let Some(child) = guard.as_mut() {
                let _ = child.kill();
            }
    }

    pub fn running(&self) -> bool {
        self.outcome
            .lock()
            .map(|slot| slot.is_none())
            .unwrap_or(false)
    }
}

enum Stream {
    Out(std::process::ChildStdout),
    Err(std::process::ChildStderr),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_progress_line_reports_its_percentage() {
        assert_eq!(
            percent_of("[download]  47.3% of 81.55MiB at 2.26MiB/s ETA 00:20"),
            Some(47.3)
        );
        assert_eq!(percent_of("[download] 100% of 81.55MiB"), Some(100.0));
    }

    #[test]
    fn other_lines_report_nothing() {
        assert_eq!(percent_of("[youtube] Extracting URL"), None);
        assert_eq!(percent_of(""), None);
    }

    #[test]
    fn an_audio_plan_extracts_mp3() {
        let plan = Plan {
            url: "https://example.com/v".into(),
            quality: Quality::Audio,
            folder: PathBuf::from("/tmp"),
        };
        let args = plan.args(None);
        assert!(args.contains(&"-x".to_string()));
        assert!(args.contains(&"mp3".to_string()));
        assert!(!args.contains(&"--merge-output-format".to_string()));
        assert_eq!(args.last().unwrap(), "https://example.com/v");
    }

    #[test]
    fn a_video_plan_caps_the_height_and_names_ffmpeg() {
        let plan = Plan {
            url: "https://example.com/v".into(),
            quality: Quality::P720,
            folder: PathBuf::from("/tmp"),
        };
        let args = plan.args(Some(Path::new("/data/app/lib/arm64")));
        assert!(args.contains(&"bv*[height<=720]+ba/b[height<=720]".to_string()));
        assert!(args.contains(&"--merge-output-format".to_string()));
        let at = args.iter().position(|a| a == "--ffmpeg-location").unwrap();
        assert_eq!(args[at + 1], "/data/app/lib/arm64");
    }
}
