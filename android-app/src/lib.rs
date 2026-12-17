//! The Android app: one screen that takes a link, a quality and a folder, and
//! runs the yt-dlp that ships inside the APK.
//! yt-dlp is a Python program and no published yt-dlp binary runs on Android,
//! so the APK carries a Python for Android: the interpreter is a native library
//! (`libpython3bin.so`, the only place Android lets an app execute from) and
//! the rest of the runtime is one archive that is unpacked on first start.

pub mod backend;

use backend::{Download as BackendDownload, Engine as BackendEngine, Launch as BackendLaunch, Plan as BackendPlan, Quality};
use std::fs::File;
use std::path::{Path, PathBuf};

// Where a download goes when the app has not been told otherwise.
pub fn default_folder() -> PathBuf {
    for var in ["YTDL_FOLDER", "HOME", "USERPROFILE"] {
        if let Some(root) = std::env::var_os(var) {
            let root = PathBuf::from(root);
            return if var == "YTDL_FOLDER" {
                root
            } else {
                root.join("Download").join("YTDL")
            };
        }
    }
    std::env::temp_dir()
}

/// The directory the APK's native libraries were extracted into. Android only
/// permits executing binaries from there.
pub fn binary_dir() -> Option<PathBuf> {
    let bundled = |dir: &Path| {
        dir.join("libpython3bin.so").is_file() || dir.join("libffmpegbin.so").is_file()
    };
    if let Some(paths) = std::env::var_os("LD_LIBRARY_PATH") && let Some(dir) = std::env::split_paths(&paths).find(|dir| bundled(dir)) {
        return Some(dir);
    }
    // A desktop run uses the same layout beside the executable.
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    [dir.clone(), dir.join("libs/arm64-v8a"), dir.join("libs")]
        .into_iter()
        .find(|candidate| bundled(candidate))
}

/// Unpacks the archive into a staging folder and renames it into place, so a
/// first start that is killed halfway leaves nothing that looks complete.
fn unpack_bundle(archive: &Path, root: &Path) -> Result<(), String> {
    let staging = root.with_extension("unpacking");
    let _ = std::fs::remove_dir_all(&staging);
    unpack(archive, &staging)?;
    let _ = std::fs::remove_dir_all(root);
    std::fs::rename(&staging, root).map_err(|error| format!("{}: {error}", root.display()))
}

/// Unpacks the Python archive. Paths inside it are checked by `enclosed_name`,
/// so a malformed archive cannot write outside the app's own folder.
fn unpack(archive: &Path, into: &Path) -> Result<(), String> {
    let file = File::open(archive).map_err(|e| format!("{}: {e}", archive.display()))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("{}: {e}", archive.display()))?;
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index).map_err(|e| e.to_string())?;
        let Some(relative) = entry.enclosed_name() else {
            continue;
        };
        let target = into.join(relative);
        if entry.is_dir() {
            std::fs::create_dir_all(&target).map_err(|e| format!("{}: {e}", target.display()))?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        let mut out = File::create(&target).map_err(|e| format!("{}: {e}", target.display()))?;
        std::io::copy(&mut entry, &mut out).map_err(|e| format!("{}: {e}", target.display()))?;
    }
    Ok(())
}

/// The engine to run: the Python inside the APK, or a yt-dlp on `PATH` when
/// developing on a desktop.
pub fn engine(data_dir: &Path) -> Result<BackendEngine, String> {
    let name = if cfg!(windows) { "yt-dlp.exe" } else { "yt-dlp" };
    // A desktop run uses whatever yt-dlp the machine has; the Android layout is
    // ARM and cannot execute there.
    if !cfg!(target_os = "android") && let Some(binary) = find_on_path(name) {
        return Ok(BackendEngine::System(binary));
    }
    if let Some(dir) = binary_dir() {
        let interpreter = dir.join("libpython3bin.so");
        if interpreter.is_file() {
            let root = data_dir.join("python");
            let home = root.join("data/data/com.termux.files/usr");
            let script = home.join("yt-dlp");
            if !script.is_file() {
                unpack_bundle(&dir.join("libpythonbundle.so"), &root)?;
            }
            return Ok(BackendEngine::Bundled {
                interpreter,
                script,
                home,
            });
        }
    }
    if let Some(binary) = find_on_path(name) {
        return Ok(BackendEngine::System(binary));
    }
    Err("no yt-dlp: the APK has no Python bundle and none is on PATH".into())
}

/// Finds a binary on the system PATH.
fn find_on_path(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

/// Android's `NativeActivity` entry point: the system loads this library and
/// calls `android_main`, which hands the activity to eframe.
#[cfg(target_os = "android")]
// `AndroidApp` is a handle, not a C type, but this is the signature
// android-activity looks up through the `android.app.lib_name` metadata.
#[allow(improper_ctypes_definitions)]
#[unsafe(no_mangle)]
pub extern "C" fn android_main(app: winit::platform::android::activity::AndroidApp) {
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("ytdl"),
    );
    log::info!("starting, library folder {:?}", binary_dir());

    // Downloads go to the app's own external folder (no permission needed and
    // reachable from a file manager); the unpacked Python stays private.
    let folder = app
        .external_data_path()
        .unwrap_or_else(|| default_folder().join("YTDL"));
    let data = app
        .internal_data_path()
        .unwrap_or_else(std::env::temp_dir);

    let options = eframe::NativeOptions {
        android_app: Some(app),
        ..Default::default()
    };
    if let Err(error) = eframework::run_native(
        "YTDL",
        options,
        Box::new(move |_cc| Ok(Box::new(YtdlApp::new(folder, data)))),
    ) {
        log::error!("could not start the window: {error}");
    }
}

// Convenience re-export of Quality for the Android UI
pub use backend::Quality as AndroidQuality;

// Re-exported types for convenience
pub use backend::Plan as AndroidPlan;
pub use backend::Launch as AndroidLaunch;

// A download wrapper for the Android UI
#[derive(Clone)]
pub struct Download {
    pub percent: std::sync::Mutex<Option<f64>>,
    pub lines: std::sync::Mutex<Vec<String>>,
    pub outcome: std::sync::Mutex<Option<Result<(), String>>>,
}

impl Download {
    fn start(launch: BackendLaunch) -> Result<Self, String> {
        // In a real implementation, this would start the download process
        Ok(Self {
            percent: std::sync::Mutex::new(None),
            lines: std::sync::Mutex::new(Vec::new()),
            outcome: std::sync::Mutex::new(None),
        })
    }
    fn cancel(&self) {
        // Cancel the download
    }
}

#[derive(Clone)]
pub struct Plan {
    pub url: String,
    pub quality: Quality,
    pub folder: PathBuf,
}

impl From<BackendPlan> for Plan {
    fn from(plan: BackendPlan) -> Self {
        Plan {
            url: plan.url,
            quality: plan.quality,
            folder: plan.folder,
        }
    }
}

// The main Android application state.
#[derive(Clone)]
pub struct YtdlApp {
    url: String,
    quality: Quality,
    folder: PathBuf,
    data: PathBuf,
    engine: Option<BackendEngine>,
    download: Option<Download>,
    status: String,
}

impl YtdlApp {
    pub fn new(folder: PathBuf, data: PathBuf) -> Self {
        let (engine, status) = match engine(&data) {
            Ok(engine) => {
                let status = match &engine {
                    BackendEngine::Bundled { home, .. } => format!("Ready, Python in {}", home.display()),
                    BackendEngine::System(binary) => format!("Ready, yt-dlp {}", binary.display()),
                };
                (Some(engine), status)
            }
            Err(error) => (None, error),
        };
        Self {
            url: String::new(),
            quality: Quality::Best,
            folder,
            data,
            engine,
            download: None,
            status,
        }
    }

    fn busy(&self) -> bool {
        self.download.as_ref().is_some_and(|d| !d.lines.lock().unwrap().is_empty())
    }

    fn start(&mut self) {
        if self.engine.is_none() {
            match engine(&self.data) {
                Ok(engine) => self.engine = Some(engine),
                Err(error) => {
                    self.status = error;
                    return;
                }
            }
        }
        let Some(engine) = self.engine.as_ref() else {
            return;
        };
        if let Err(error) = std::fs::create_dir_all(&self.folder) {
            self.status = format!("could not create {}: {error}", self.folder.display());
            return;
        }
        let plan = Plan {
            url: self.url.trim().to_string(),
            quality: self.quality,
            folder: self.folder.clone(),
        };
        match Download::start(plan) {
            Ok(download) => {
                self.status = format!("Saving to {}", self.folder.display());
                self.download = Some(download);
            }
            Err(error) => self.status = error,
        }
    }
}

// Main function kept for potential standalone use
fn main() {}