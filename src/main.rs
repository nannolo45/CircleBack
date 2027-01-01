// Hide the console window on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[macro_use]
extern crate i18n_macro;

mod app;
mod archive;
mod backdrop;
#[cfg(any(windows, test))]
mod blocks;
mod blur;
mod volumes;
mod batch;
mod claims;
mod cleanup;
mod cleanup_log;
mod cleanup_memory;
mod clipboard;
mod compare;
mod copy;
mod crash;
mod default_fm;
mod elevate;
mod mft;
mod filter;
mod fs;
mod gap;
mod git;
#[cfg(target_os = "linux")]
mod gnome_search;
mod guide;
mod eject;
mod health;
mod i18n;
mod icons;
mod index;
mod info;
mod install;
mod keymap;
#[cfg(target_os = "linux")]
mod linux;
mod loader;
mod logo;
mod meta;
mod onscreen;
mod ops;
mod photos;
mod places;
#[cfg(not(windows))]
mod props;
mod drivebin;
mod tally;
mod recycle;
mod renames;
mod preview;
mod quicklook;
mod rules;
mod search;
mod share;
mod sidecars;
mod shell;
mod single;
mod taskbar;
mod terminal;
mod theme;
mod undo;
mod update;
mod usage;
#[cfg(target_os = "linux")]
mod wl_drag;
#[cfg(target_os = "linux")]
mod wl_activate;
mod thumbs;
mod watches;
mod zipper;

fn main() -> eframe::Result {
    // Until the settings are read, which may name another language.
    i18n::set(i18n::LangChoice::System.lang());
    // Started by D-Bus to answer "show this folder/file" requests from other
    // apps while CircleBack is the default file manager. No window.
    #[cfg(target_os = "linux")]
    if std::env::args().nth(1).as_deref() == Some("--file-manager-service") {
        linux::serve_file_manager1(std::env::args().any(|a| a == "--resident"));
        return Ok(());
    }
    // Started by D-Bus for GNOME's overview search. No window.
    #[cfg(target_os = "linux")]
    if std::env::args().nth(1).as_deref() == Some("--search-provider") {
        gnome_search::serve();
        return Ok(());
    }
    crash::install();
    fs::quiet_drive_errors();
    // Started elevated (after the UAC prompt) to do file steps that Windows
    // refused to CircleBack, such as copying into Program Files. No window.
    if std::env::args().nth(1).as_deref() == Some("--admin-helper") {
        let args: Vec<String> = std::env::args().skip(2).collect();
        elevate::helper_main(&args);
        return Ok(());
    }
    // An older CircleBack.exe set aside when this one replaced it.
    std::thread::spawn(elevate::clean_set_aside);
    // `CircleBack.exe --uninstall-cleanup`: run by the uninstaller before it
    // deletes the exe. Folders go back to File Explorer, quietly.
    if std::env::args().nth(1).as_deref() == Some("--uninstall-cleanup") {
        if default_fm::is_registered() {
            let _ = default_fm::disable();
        }
        return Ok(());
    }
    // `CircleBack.exe --restore-explorer`: give folders back to File
    // Explorer without opening the window (a way out if CircleBack can't
    // start, or was moved while it was the default file manager).
    if std::env::args().nth(1).as_deref() == Some("--restore-explorer") {
        let text = match default_fm::disable() {
            Ok(()) => tr!("File Explorer opens folders and drives again.").to_owned(),
            Err(e) => trf!("Could not restore File Explorer: {e}"),
        };
        crash::message_box(&text);
        return Ok(());
    }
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
    // Something to open while CircleBack is already running: it goes to a new
    // tab in that window, and this process ends.
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if single::start(single::Open::parse(&args)) {
        crash::log("opened in the CircleBack that is already running");
        return Ok(());
    }
    // Keep "Show in folder" from other apps coming to CircleBack.
    #[cfg(target_os = "linux")]
    std::thread::spawn(linux::keep_file_manager_service);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("CircleBack")
            .with_inner_size([1200.0, 760.0])
            .with_min_inner_size([600.0, 360.0])
            // Wayland matches this to io.github.nannolo45.CircleBack.desktop
            // for the dock icon and window grouping.
            .with_app_id("io.github.nannolo45.CircleBack")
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
            let app = app::App::new(cc);
            // Don't hold the folder we were started from (often the exe's
            // own folder): Windows can't delete or move a folder that is a
            // process's current directory.
            if let Some(home) = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }) {
                let _ = std::env::set_current_dir(home);
            }
            Ok(Box::new(app))
        }),
    );
    if let Err(e) = &r {
        crash::log(&format!("could not start: {e}"));
        crash::message_box(&trf!("CircleBack could not start:\n{e}"));
    }
    r
}
