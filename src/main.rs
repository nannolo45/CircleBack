// Hide the console window on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod batch;
mod clipboard;
mod crash;
mod default_fm;
mod filter;
mod fs;
mod git;
mod guide;
mod icons;
mod info;
mod keymap;
mod loader;
mod meta;
mod ops;
mod places;
mod preview;
mod quicklook;
mod search;
mod shell;
mod terminal;
mod theme;
mod thumbs;

fn main() -> eframe::Result {
    crash::install();
    // Opened by Windows as the default file manager with something that is
    // not a folder on disk (Control Panel, Recycle Bin, ...): Explorer handles it.
    #[cfg(windows)]
    if let Some(arg) = std::env::args().nth(1) {
        let t = arg.trim().trim_end_matches('"');
        if t.starts_with("::") || t.to_lowercase().starts_with("shell:") {
            let _ = std::process::Command::new("explorer.exe").arg(t).spawn();
            return Ok(());
        }
    }
    shell::set_process_app_id();
    crash::log("app id set");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("CircleBack")
            .with_inner_size([1200.0, 760.0])
            .with_min_inner_size([600.0, 360.0])
            .with_icon(std::sync::Arc::new(
                eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon/circleback-256.png"))
                    .unwrap_or_default(),
            )),
        // We handle Ctrl+C/X/V ourselves: the built-in handling swallows Ctrl+V
        // when the clipboard holds files (from Explorer) instead of text.
        clipboard_shortcuts: false,
        ..Default::default()
    };
    let r = eframe::run_native(
        "CircleBack",
        options,
        Box::new(|cc| {
            crash::log("window created");
            Ok(Box::new(app::App::new(cc)))
        }),
    );
    if let Err(e) = &r {
        crash::log(&format!("could not start: {e}"));
        crash::message_box(&format!("CircleBack could not start:\n{e}"));
    }
    r
}
