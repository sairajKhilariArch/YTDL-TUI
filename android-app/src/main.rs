//! Desktop entry point, so the same UI can be run and looked at on a computer
//! while the Android packaging is being worked on.

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([460.0, 640.0]),
        ..Default::default()
    };
    let data = std::env::temp_dir().join("ytdl-droid");
    let app = ytdl_droid::YtdlApp::new(ytdl_droid::default_folder(), data);
    eframe::run_native("YTDL", options, Box::new(|_cc| Ok(Box::new(app))))
}
