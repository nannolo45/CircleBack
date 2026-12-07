// Hide the console window on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod batch;
mod clipboard;
mod filter;
mod fs;
mod guide;
mod icons;
mod info;
mod keymap;
mod loader;
mod ops;
mod preview;
mod quicklook;
mod search;
mod shell;
mod theme;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("CircleBack")
            .with_inner_size([1200.0, 760.0])
            .with_min_inner_size([600.0, 360.0]),
        // We handle Ctrl+C/X/V ourselves: the built-in handling swallows Ctrl+V
        // when the clipboard holds files (from Explorer) instead of text.
        clipboard_shortcuts: false,
        ..Default::default()
    };
    eframe::run_native(
        "CircleBack",
        options,
        Box::new(|cc| Ok(Box::new(app::App::new(cc)))),
    )
}
