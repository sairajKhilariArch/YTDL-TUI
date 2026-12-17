//! The Android app: one screen that takes a link, a quality and a folder, and
//! runs the yt-dlp that ships inside the APK.
//!
//! yt-dlp is a Python program and no published yt-dlp binary runs on Android,
//! so the APK carries a Python for Android: the interpreter is a native library
//! (`libpython3bin.so`, the only place Android lets an app execute from) and
//! the rest of the runtime is one archive that is unpacked on first start.

pub mod backend;

use backend::{Download, Engine, Launch, Plan, Quality};
use std::fs::File;
use std::path::{Path, PathBuf};

/// The interpreter, renamed: Android only executes files that arrived as
/// native libraries.
const PYTHON_INTERPRETER: &str = "libpython3bin.so";
/// Everything else Python needs, as a zip.
const PYTHON_BUNDLE: &str = "libpythonbundle.so";
const FFMPEG_LIB: &str = "libffmpegbin.so";
/// Where the Python tree sits inside that archive.
const PREFIX_IN_BUNDLE: &str = "data/data/com.termux/files/usr";

/// Where a download goes when the app has not been told otherwise.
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
        dir.join(PYTHON_INTERPRETER).is_file() || dir.join(FFMPEG_LIB).is_file()
    };
    if let Some(paths) = std::env::var_os("LD_LIBRARY_PATH")
        && let Some(dir) = std::env::split_paths(&paths).find(|dir| bundled(dir)) {
            return Some(dir);
        }
    // A desktop run uses the same layout beside the executable.
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    [dir.clone(), dir.join("libs/arm64-v8a"), dir.join("libs")]
        .into_iter()
        .find(|candidate| bundled(candidate))
}

fn find_on_path(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

/// The engine to run: the Python inside the APK, or a yt-dlp on `PATH` when
/// developing on a desktop.
pub fn engine(data_dir: &Path) -> Result<Engine, String> {
    let name = if cfg!(windows) { "yt-dlp.exe" } else { "yt-dlp" };
    // A desktop run uses whatever yt-dlp the machine has; the Android layout is
    // ARM and cannot execute there.
    if !cfg!(target_os = "android")
        && let Some(binary) = find_on_path(name) {
            return Ok(Engine::System(binary));
        }
    if let Some(dir) = binary_dir() {
        let interpreter = dir.join(PYTHON_INTERPRETER);
        if interpreter.is_file() {
            let root = data_dir.join("python");
            let home = root.join(PREFIX_IN_BUNDLE);
            let script = home.join("yt-dlp");
            if !script.is_file() {
                unpack_bundle(&dir.join(PYTHON_BUNDLE), &root)?;
            }
            return Ok(Engine::Bundled {
                interpreter,
                script,
                home,
            });
        }
    }
    if let Some(binary) = find_on_path(name) {
        return Ok(Engine::System(binary));
    }
    Err("no yt-dlp: the APK has no Python bundle and none is on PATH".into())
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
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", target.display()))?;
        }
        let mut out = File::create(&target).map_err(|e| format!("{}: {e}", target.display()))?;
        std::io::copy(&mut entry, &mut out).map_err(|e| format!("{}: {e}", target.display()))?;
    }
    Ok(())
}

fn launch_for(engine: &Engine, plan: &Plan) -> Launch {
    let ffmpeg_dir = binary_dir().filter(|dir| dir.join(FFMPEG_LIB).is_file());
    engine.launch(plan, ffmpeg_dir.as_deref())
}

pub struct YtdlApp {
    url: String,
    quality: Quality,
    folder: PathBuf,
    data: PathBuf,
    engine: Option<Engine>,
    download: Option<Download>,
    status: String,
}

impl YtdlApp {
    pub fn new(folder: PathBuf, data: PathBuf) -> Self {
        let (engine, status) = match engine(&data) {
            Ok(engine) => {
                let status = match &engine {
                    Engine::Bundled { home, .. } => format!("Ready, Python in {}", home.display()),
                    Engine::System(binary) => format!("Ready, yt-dlp {}", binary.display()),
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
        self.download.as_ref().is_some_and(Download::running)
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
        match Download::start(launch_for(engine, &plan)) {
            Ok(download) => {
                self.status = format!("Saving to {}", self.folder.display());
                self.download = Some(download);
            }
            Err(error) => self.status = error,
        }
    }
}

impl eframe::App for YtdlApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Apply terminal-style theme to match the TUI appearance
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = egui::Color32::from_rgb(14, 14, 19);
        visuals.window_fill = egui::Color32::from_rgb(14, 14, 19);
        visuals.hyperlink_color = egui::Color32::from_rgb(255, 155, 160);
        visuals.code_bg_color = egui::Color32::from_rgb(30, 30, 40);
        visuals.selection.bg_fill = egui::Color32::from_rgb(38, 36, 48);
        visuals.selection.stroke = egui::Stroke::new(1.0, egui::Color32::from_rgb(246, 244, 244));
        ctx.set_visuals(visuals);

        let busy = self.busy();

        egui::TopBottomPanel::top("title").show(ctx, |ui| {
            ui.add_space(6.0);
            ui.heading("YTDL");
            ui.label(
                egui::RichText::new("YouTube downloads, everything inside the app.")
                    .small()
                    .weak(),
            );
            ui.add_space(6.0);
        });

        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.label(egui::RichText::new(&self.status).small().weak());
            ui.add_space(4.0);
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.label("Link");
            ui.add(
                egui::TextEdit::singleline(&mut self.url)
                    .hint_text("https://www.youtube.com/watch?v=…")
                    .desired_width(f32::INFINITY),
            );
            ui.add_space(8.0);

            ui.horizontal(|ui| {
                ui.label("Quality");
                egui::ComboBox::from_id_salt("quality")
                    .selected_text(self.quality.label())
                    .show_ui(ui, |ui| {
                        for quality in Quality::ALL {
                            ui.selectable_value(&mut self.quality, quality, quality.label());
                        }
                    });
            });
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(format!("Saving to {}", self.folder.display()))
                    .small()
                    .weak(),
            );
            ui.add_space(10.0);

            let ready = !self.url.trim().is_empty() && !busy;
            if ui.add_enabled(ready, egui::Button::new("Download")).clicked() {
                self.start();
            }
            if busy && ui.button("Cancel").clicked()
                && let Some(download) = &self.download {
                    download.cancel();
                }

            if let Some(download) = &self.download {
                ui.add_space(10.0);
                let percent = download
                    .percent
                    .lock()
                    .ok()
                    .and_then(|value| *value)
                    .unwrap_or(0.0);
                ui.add(egui::ProgressBar::new((percent / 100.0) as f32).show_percentage());
                ui.add_space(6.0);

                let lines: Vec<String> = download
                    .lines
                    .lock()
                    .map(|store| store.iter().rev().take(8).rev().cloned().collect())
                    .unwrap_or_default();
                egui::ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .max_height(220.0)
                    .show(ui, |ui| {
                        for line in lines {
                            ui.label(egui::RichText::new(line).monospace().small());
                        }
                    });

                if let Ok(outcome) = download.outcome.lock() {
                    match outcome.as_ref() {
                        Some(Ok(())) => {
                            self.status = format!("Finished. File in {}", self.folder.display())
                        }
                        Some(Err(error)) => self.status = error.clone(),
                        None => ctx.request_repaint_after(std::time::Duration::from_millis(250)),
                    }
                }
            }
        });

        if busy {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Unpacks the real bundle when the download scripts have been run, which
    /// checks the archive layout the app depends on.
    #[test]
    fn the_python_bundle_unpacks_into_a_prefix() {
        let Some(dir) = binary_dir() else {
            return;
        };
        let archive = dir.join(PYTHON_BUNDLE);
        if !archive.is_file() {
            return;
        }
        let target = std::env::temp_dir().join("ytdl-droid-unpack-test");
        let _ = std::fs::remove_dir_all(&target);

        unpack(&archive, &target).expect("the bundle should unpack");

        let home = target.join(PREFIX_IN_BUNDLE);
        assert!(home.join("yt-dlp").is_file(), "yt-dlp is missing");
        assert!(
            home.join("lib").is_dir(),
            "the shared libraries are missing"
        );
        let stdlib = std::fs::read_dir(home.join("lib"))
            .expect("lib should be readable")
            .flatten()
            .any(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("python3.")
            });
        assert!(stdlib, "the standard library is missing");

        let _ = std::fs::remove_dir_all(&target);
    }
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
    if let Err(error) = eframe::run_native(
        "YTDL",
        options,
        Box::new(move |_cc| Ok(Box::new(YtdlApp::new(folder, data)))),
    ) {
        log::error!("could not start the window: {error}");
    }
}