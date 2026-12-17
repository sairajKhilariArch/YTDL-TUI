//! Everything that finds and runs the tools: yt-dlp, FFmpeg, the JavaScript
//! runtime, the cookie flags and the yt-dlp output plumbing the queue
//! shares. Both front ends - the terminal UI and the GUI - build on this.

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStderr, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use crate::stats;

/// Resolved location of the yt-dlp executable (local file, next to the app, or
/// on PATH). Every call goes through this so downloads work no matter which
/// folder the TUI was started from.
pub static YTDLP_PATH: OnceLock<PathBuf> = OnceLock::new();

/// Resolved FFmpeg location. Filled by the startup check, which may install
/// a managed copy before anything asks for it.
pub static FFMPEG_PATH: OnceLock<Option<PathBuf>> = OnceLock::new();

pub fn ytdlp_binary_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "yt-dlp.exe"
    } else {
        "yt-dlp"
    }
}

pub fn ffmpeg_binary() -> &'static str {
    if cfg!(target_os = "windows") {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    }
}

pub fn ffprobe_binary() -> &'static str {
    if cfg!(target_os = "windows") {
        "ffprobe.exe"
    } else {
        "ffprobe"
    }
}

pub fn executable_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.to_path_buf()))
}

/// Android links against bionic instead of glibc, so the Linux builds this app
/// downloads do not run there. Inside Termux the dependencies come from `pkg`
/// instead, which needs no password.
pub fn on_android() -> bool {
    cfg!(target_os = "android")
}

/// Installs Termux packages. What came out is checked by the caller, so the
/// exit status is all this reports.
pub fn pkg_install(packages: &[&str]) -> bool {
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

pub fn runs(path: &Path) -> bool {
    Command::new(path)
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

pub fn find_in_path(binary: &str) -> Option<PathBuf> {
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
pub fn ffmpeg_location() -> Option<PathBuf> {
    FFMPEG_PATH.get_or_init(find_ffmpeg).clone()
}

/// Where FFmpeg is looked for: next to the app, in a `bin` folder beside it,
/// then on PATH. A copy beside the app needs `--ffmpeg-location`, because
/// yt-dlp only searches PATH by itself.
pub fn find_ffmpeg() -> Option<PathBuf> {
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
pub fn provides_ffmpeg(path: &Path) -> bool {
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
pub fn js_runtime() -> Option<(&'static str, PathBuf)> {
    ["deno", "node", "bun"]
        .iter()
        .find_map(|name| find_in_path(name).map(|path| (*name, path)))
}

/// Older yt-dlp builds reject `--js-runtimes`, which would fail the whole
/// call, so the binary in use is asked first.
pub fn ytdlp_supports_js_runtimes() -> bool {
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
pub fn cookie_env_args() -> Option<(&'static str, String)> {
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
pub fn js_runtime_args() -> &'static Vec<String> {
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
pub fn yt_dlp_extras(choice: usize) -> Vec<String> {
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

/// The yt-dlp raw options for mpv's ytdl hook: the flag/value pairs,
/// joined with commas.
pub fn yt_dlp_raw_options(choice: usize) -> String {
    let args = yt_dlp_extras(choice);
    let mut parts: Vec<String> = Vec::new();
    let mut index = 0;
    while index < args.len() {
        if let Some(flag) = args[index].strip_prefix("--") {
            if index + 1 < args.len() && !args[index + 1].starts_with("--") {
                parts.push(format!("{}={}", flag, args[index + 1]));
                index += 2;
            } else {
                index += 1;
            }
        } else {
            index += 1;
        }
    }
    parts.join(",")
}

/// The browser name for the footer chip.
pub fn cookie_label(choice: usize) -> &'static str {
    COOKIE_BROWSERS
        .get(choice)
        .copied()
        .flatten()
        .unwrap_or("none")
}

/// One line per extra, for the startup output and the session log.
pub fn yt_dlp_notes(choice: usize) -> Vec<String> {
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
pub fn managed_ytdlp_path() -> PathBuf {
    executable_dir()
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."))
        .join(ytdlp_binary_name())
}

pub fn is_recent(path: &Path, max_age: Duration) -> bool {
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
pub fn download_ytdlp(install_path: &Path) -> Option<PathBuf> {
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
pub fn android_ytdlp() -> PathBuf {
    if let Some(found) = find_in_path("yt-dlp") {
        return found;
    }
    pkg_install(&["yt-dlp"]);
    find_in_path("yt-dlp").unwrap_or_else(|| PathBuf::from("yt-dlp"))
}

/// YouTube changes often and an outdated yt-dlp fails with HTTP 403, so the app
/// runs its own copy and refreshes it once a day. A system copy on PATH is only
/// used when that copy cannot be obtained.
pub fn ensure_ytdlp_exists() -> PathBuf {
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
pub struct MissingDep {
    pub name: &'static str,
    pub what: &'static str,
    pub install: &'static str,
}

/// The first of these commands that fits this platform.
pub fn install_hint(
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
pub fn missing_dependencies(ytdlp: &Path) -> Vec<MissingDep> {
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
pub fn ffmpeg_archive() -> Option<&'static str> {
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

/// Streams a URL into a file and reports the bytes written, with the total
/// when the server sent one.
pub fn fetch_file(
    url: &str,
    into: &Path,
    report: &mut dyn FnMut(u64, Option<u64>),
) -> Result<(), String> {
    let response = ureq::get(url)
        .call()
        .map_err(|error| format!("download failed: {}", error))?;
    let total = response
        .header("content-length")
        .and_then(|value| value.parse::<u64>().ok());
    let mut reader = response.into_reader();
    let mut file = File::create(into)
        .map_err(|error| format!("could not write {}: {}", into.display(), error))?;
    let mut written = 0u64;
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let read = match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) => return Err(format!("download failed: {}", error)),
        };
        if file.write_all(&chunk[..read]).is_err() {
            return Err(format!("could not write {}", into.display()));
        }
        written += read as u64;
        report(written, total);
    }
    file.flush()
        .map_err(|error| format!("could not write {}: {}", into.display(), error))?;
    if written == 0 {
        return Err("the download came back empty".to_string());
    }
    Ok(())
}

/// Streams a URL into a file, one line per tenth of the download, so a large
/// fetch does not look frozen.
pub fn download_file(url: &str, into: &Path) -> bool {
    let mut tenth = 0u64;
    match fetch_file(url, into, &mut |written, total| {
        if let Some(total) = total {
            let done = written * 10 / total.max(1);
            if done > tenth {
                tenth = done;
                eprintln!("  {}% of {:.0} MB", done * 10, total as f64 / 1_048_576.0);
            }
        }
    }) {
        Ok(()) => true,
        Err(reason) => {
            eprintln!("  {}", reason);
            false
        }
    }
}

/// The first file called `name` under `root`, `depth` folders deep. A folder it
/// cannot read is skipped rather than ending the search.
pub fn find_file(root: &Path, name: &str, depth: usize) -> Option<PathBuf> {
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
pub fn unpack(archive: &Path, into: &Path) -> bool {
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
pub fn make_runnable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o755));
}

#[cfg(not(unix))]
pub fn make_runnable(_path: &Path) {}

/// Ensures FFmpeg is usable, downloading a managed copy next to the app when
/// none is found anywhere. Merging, MP3 conversion and thumbnails need it, so
/// it is fetched rather than left to the reader.
pub fn ensure_ffmpeg() -> Option<PathBuf> {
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

/// Browsers the cookies may come from, in the order the picker lists them.
pub const COOKIE_OPTIONS: [&str; 6] = [
    "No cookies (anonymous request)",
    "Google Chrome",
    "Chromium",
    "Mozilla Firefox",
    "Brave",
    "Microsoft Edge",
];

/// The value handed to `--cookies-from-browser`; index 0 means no cookies.
pub const COOKIE_BROWSERS: [Option<&str>; 6] = [
    None,
    Some("chrome"),
    Some("chromium"),
    Some("firefox"),
    Some("brave"),
    Some("edge"),
];

pub fn log_line(logs: &Arc<Mutex<Vec<String>>>, line: impl Into<String>) {
    if let Ok(mut guard) = logs.lock() {
        guard.push(line.into());
    }
}

/// Progress arrives many times a second and from both streams. Each update
/// replaces the previous one, so the session log keeps a single live line
/// instead of hundreds of copies of the same percentage.
pub fn log_progress(logs: &Arc<Mutex<Vec<String>>>, line: String) {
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

pub fn is_progress_line(line: &str) -> bool {
    line.starts_with("[download] ") && line.contains('%')
}

/// Forwards yt-dlp output to the log and returns the files it reports as written.
pub fn read_stdout(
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
pub fn read_stderr(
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
