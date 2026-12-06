// Hide the console window on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod fs;
mod loader;
mod ops;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("CircleBack")
            .with_inner_size([1200.0, 760.0])
            .with_min_inner_size([600.0, 360.0]),
        ..Default::default()
    };
    eframe::run_native(
        "CircleBack",
        options,
        Box::new(|cc| Ok(Box::new(app::App::new(cc)))),
    )
}
