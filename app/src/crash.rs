// SPDX-License-Identifier: GPL-3.0-only
//! Crash diagnostics: Windows SEH capture, a panic hook that writes a crash report next to
//! the executable, and an optional file logger (`SIV_LOG_FILE` / `SIV_LOG_LEVEL`).
//!
//! Ported essentials of upstream `src/startup/panic.rs` and `src/startup/logging.rs`:
//! the report path is `siv_core::constants::CRASH_REPORT_FILENAME` beside
//! `siv_settings.yaml` (the exe directory), the message box runs system-modal on its own
//! thread (never inside a window procedure), and the process exits with code 1 after the
//! report was written.

use std::io::Write;
use std::path::PathBuf;

use siv_core::constants::CRASH_REPORT_FILENAME;

/// Crash report path (exe directory, beside `siv_settings.yaml`).
pub fn crash_report_path() -> PathBuf {
    siv_core::settings::settings_path().with_file_name(CRASH_REPORT_FILENAME)
}

/// Installs the SEH handler (Windows) and the panic hook. Idempotent enough to call once
/// at the top of the app component; call from `main` as well for the earliest coverage.
pub fn install() {
    static INSTALLED: std::sync::Once = std::sync::Once::new();
    INSTALLED.call_once(|| {
        #[cfg(target_os = "windows")]
        siv_core::seh_handler::install();
        std::panic::set_hook(Box::new(panic_hook));
    });
}

/// Builds the crash report text for a panic payload at `location`.
pub fn format_report(location: &str, message: &str, backtrace: &str) -> String {
    let os_name = std::env::consts::OS;
    format!(
        "--- Simple Image Viewer Crash Report ---\n\
         Version: v{}\n\
         OS: {}\n\
         Location: {}\n\
         Error: {}\n\n\
         STACK BACKTRACE:\n\
         {}\n\
         ----------------------------------------\n",
        env!("CARGO_PKG_VERSION"),
        os_name,
        location,
        message,
        backtrace
    )
}

fn panic_hook(info: &std::panic::PanicHookInfo<'_>) {
    let location = info
        .location()
        .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
        .unwrap_or_else(|| "unknown location".to_string());
    let payload = info.payload();
    let message = if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "no message".to_string()
    };
    let backtrace = std::backtrace::Backtrace::force_capture().to_string();
    let report = format_report(&location, &message, &backtrace);

    eprintln!("{report}");
    let log_path = crash_report_path();
    let _ = std::fs::write(&log_path, &report);
    log::error!(target: "app.crash", "crash report written to {}: {} at {}",
        log_path.display(), message, location);

    // Best effort: copy the report to the clipboard (Win32 CF_UNICODETEXT).
    #[cfg(target_os = "windows")]
    copy_report_to_clipboard(&report);

    let mut title = rust_i18n::t!("dialog.crash_title").into_owned();
    if title.contains("dialog.crash_title") {
        title = "Application Error".to_string();
    }
    let mut msg = rust_i18n::t!("dialog.crash_msg").into_owned();
    if msg.contains("dialog.crash_msg") {
        msg = "An unexpected error occurred.".to_string();
    }
    show_crash_dialog(
        &title,
        &format!(
            "{msg}\n\nLocation: {location}\n\nError: {message}\n\nReport: {}",
            log_path.display()
        ),
    );
    std::process::exit(1);
}

/// Shows a system-modal error box on a dedicated thread (upstream `show_crash_dialog`).
#[cfg(target_os = "windows")]
fn show_crash_dialog(title: &str, message: &str) {
    use windows::Win32::UI::WindowsAndMessaging::{
        MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MB_SYSTEMMODAL, MB_TOPMOST, MessageBoxW,
    };
    use windows::core::HSTRING;

    let title: String = title.to_string();
    let message: String = message.to_string();
    let spawned = std::thread::Builder::new()
        .name("crash-dialog".into())
        .spawn(move || {
            let title = HSTRING::from(title);
            let message = HSTRING::from(message);
            let flags = MB_OK | MB_ICONERROR | MB_SETFOREGROUND | MB_SYSTEMMODAL | MB_TOPMOST;
            unsafe { MessageBoxW(None, &message, &title, flags) };
        });
    if let Ok(handle) = spawned {
        let _ = handle.join();
    }
}

#[cfg(not(target_os = "windows"))]
fn show_crash_dialog(_title: &str, _message: &str) {}

/// Copies text to the clipboard as `CF_UNICODETEXT` (panic path: no engine calls).
#[cfg(target_os = "windows")]
fn copy_report_to_clipboard(text: &str) {
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
    use windows::Win32::System::Ole::CF_UNICODETEXT;

    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = wide.len() * std::mem::size_of::<u16>();
    unsafe {
        if OpenClipboard(None).is_err() {
            return;
        }
        if EmptyClipboard().is_ok()
            && let Ok(handle) = GlobalAlloc(GMEM_MOVEABLE, bytes)
        {
            let ptr = GlobalLock(handle);
            if !ptr.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, ptr as *mut u8, bytes);
                let _ = GlobalUnlock(handle);
                let _ = SetClipboardData(CF_UNICODETEXT.0 as u32, Some(windows::Win32::Foundation::HANDLE(handle.0)));
            }
        }
        let _ = CloseClipboard();
    }
}

/// Initialises logging: a rotating file logger next to the exe when `SIV_LOG_FILE` is
/// truthy (`SIV_LOG_LEVEL`, default `info`; upstream `logging.rs` essentials),
/// otherwise `env_logger` as before.
pub fn init_logging() {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(init_logging_once);
}

fn init_logging_once() {
    let enabled = std::env::var("SIV_LOG_FILE")
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
        .unwrap_or(false);
    if !enabled {
        // The NSH dev runner (and `cargo test`) may already have installed a
        // global logger; `env_logger::init()` would panic there.
        let _ = env_logger::try_init();
        return;
    }
    let level = std::env::var("SIV_LOG_LEVEL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "info".to_string());
    let filter = level.parse::<log::LevelFilter>().unwrap_or(log::LevelFilter::Info);
    let path = siv_core::settings::settings_path().with_file_name("siv_log.txt");
    if let Some(logger) = FileLogger::new(path, filter) {
        let _ = log::set_boxed_logger(Box::new(logger));
        log::set_max_level(filter);
    } else {
        let _ = env_logger::try_init();
    }
}

/// Minimal append-only logger with one rolled-over backup at 4 MiB.
struct FileLogger {
    path: PathBuf,
    file: std::sync::Mutex<std::fs::File>,
}

impl FileLogger {
    fn new(path: PathBuf, level: log::LevelFilter) -> Option<Self> {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .ok()?;
        let _ = level;
        Some(Self {
            path,
            file: std::sync::Mutex::new(file),
        })
    }
}

impl log::Log for FileLogger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::max_level()
    }

    fn log(&self, record: &log::Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let line = format!(
            "{} {} [{}] {}\n",
            chrono_like_now(),
            record.level(),
            record.target(),
            record.args()
        );
        if let Ok(mut file) = self.file.lock() {
            let _ = file.write_all(line.as_bytes());
            if let Ok(meta) = file.metadata()
                && meta.len() > 4 * 1024 * 1024
            {
                drop(file);
                let backup = self.path.with_extension("old.txt");
                let _ = std::fs::rename(&self.path, &backup);
                if let Ok(next) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&self.path)
                    && let Ok(mut guard) = self.file.lock()
                {
                    *guard = next;
                }
            }
        }
    }

    fn flush(&self) {
        if let Ok(mut file) = self.file.lock() {
            let _ = file.flush();
        }
    }
}

/// Local wall-clock timestamp (`YYYY-MM-DD HH:MM:SS`) without extra crates.
fn chrono_like_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // Civil date from Unix days (Howard Hinnant's algorithm), UTC; good enough for logs.
    let days = (secs / 86_400) as i64;
    let sod = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        y,
        m,
        d,
        sod / 3600,
        (sod % 3600) / 60,
        sod % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_contains_location_and_message() {
        let report = format_report("src/main.rs:10:5", "boom", "backtrace-line");
        assert!(report.contains("src/main.rs:10:5"));
        assert!(report.contains("boom"));
        assert!(report.contains("backtrace-line"));
        assert!(report.contains("Crash Report"));
    }

    #[test]
    fn crash_report_sits_next_to_settings() {
        let report = crash_report_path();
        assert_eq!(report.file_name().unwrap().to_string_lossy(), CRASH_REPORT_FILENAME);
        assert_eq!(report.parent(), siv_core::settings::settings_path().parent());
    }

    #[test]
    fn timestamp_has_expected_shape() {
        let now = chrono_like_now();
        assert_eq!(now.len(), 19, "{now}");
        assert_eq!(now.as_bytes()[4], b'-');
        assert_eq!(now.as_bytes()[10], b' ');
        assert_eq!(now.as_bytes()[13], b':');
    }
}