//! Startup log and crash report. Windows release builds have no console, so
//! a panic or a failed start would otherwise close the app without a word.
//! Everything goes to circleback.log in the app's data folder
//! (%LOCALAPPDATA%\CircleBack on Windows), and a panic also shows a message box.

use std::io::Write;
use std::path::PathBuf;

pub fn log_path() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?.join("CircleBack")
    } else {
        std::env::var_os("HOME").map(PathBuf::from)?.join(".local/share/circleback")
    };
    let _ = std::fs::create_dir_all(&base);
    Some(base.join("circleback.log"))
}

/// Append one line to the log (and stderr).
pub fn log(msg: &str) {
    eprintln!("{msg}");
    let Some(p) = log_path() else { return };
    // Keep the file small: start over past 256 KB.
    let append = std::fs::metadata(&p).map(|m| m.len() < 256 * 1024).unwrap_or(false);
    let f = std::fs::OpenOptions::new().create(true).write(true).append(append).truncate(!append).open(&p);
    if let Ok(mut f) = f {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let _ = writeln!(f, "[{t}] {msg}");
    }
}

pub fn install() {
    log(&format!("CircleBack {} starting", env!("CARGO_PKG_VERSION")));
    std::panic::set_hook(Box::new(|info| {
        let msg = format!(
            "CircleBack {} crashed: {info}\n{}",
            env!("CARGO_PKG_VERSION"),
            std::backtrace::Backtrace::force_capture()
        );
        log(&msg);
        // A background thread that panics does not stop the app: only say
        // something when the main thread goes down.
        if std::thread::current().name() != Some("main") {
            return;
        }
        let first = msg.lines().next().unwrap_or("").to_owned();
        message_box(&format!("{first}\n\nDetails were saved to:\n{}", log_path().map(|p| p.display().to_string()).unwrap_or_default()));
    }));
}

#[cfg(windows)]
pub fn message_box(text: &str) {
    use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
    use windows::core::HSTRING;
    unsafe {
        MessageBoxW(None, &HSTRING::from(text), &HSTRING::from("CircleBack"), MB_OK | MB_ICONERROR);
    }
}

#[cfg(not(windows))]
pub fn message_box(_text: &str) {}
