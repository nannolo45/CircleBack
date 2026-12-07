// Hide the console window on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod clipboard;
mod filter;
mod fs;
mod icons;
mod info;
mod keymap;
#[cfg(target_os = "linux")]
mod linux;
mod loader;
mod ops;
mod preview;
mod quicklook;
mod search;
mod shell;
mod theme;

/// The window icon on X11 (Wayland takes it from the .desktop file).
#[cfg(target_os = "linux")]
fn app_icon() -> Option<egui::IconData> {
    let img = linux::render_svg(include_bytes!("../packaging/linux/circleback.svg"), 128)?;
    Some(egui::IconData {
        rgba: img.rgba,
        width: img.width as u32,
        height: img.height as u32,
    })
}

fn main() -> eframe::Result {
    #[allow(unused_mut)]
    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("CircleBack")
            .with_inner_size([1200.0, 760.0])
            .with_min_inner_size([600.0, 360.0])
            // Wayland matches this to io.github.nannolo45.CircleBack.desktop
            // for the dock icon and window grouping.
            .with_app_id("io.github.nannolo45.CircleBack"),
        // We handle Ctrl+C/X/V ourselves: the built-in handling swallows Ctrl+V
        // when the clipboard holds files (from Explorer) instead of text.
        clipboard_shortcuts: false,
        ..Default::default()
    };
    #[cfg(target_os = "linux")]
    if let Some(icon) = app_icon() {
        options.viewport = options.viewport.with_icon(icon);
    }
    eframe::run_native(
        "CircleBack",
        options,
        Box::new(|cc| Ok(Box::new(app::App::new(cc)))),
    )
}
