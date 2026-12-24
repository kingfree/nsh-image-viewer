//! Runs the Rust application directly on the machine's native backend
//! (`cargo run` from `app/`, or `nsh run` from the repository root).

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

#[cfg(target_os = "linux")]
use nsh_platform_linux as platform;
#[cfg(target_os = "macos")]
use nsh_platform_macos as platform;
#[cfg(target_os = "windows")]
use nsh_platform_windows as platform;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn main() -> impl std::process::Termination {
    // Windows SEH handler + panic hook (crash report next to the exe) before anything runs;
    // file logging when SIV_LOG_FILE is set, else env_logger.
    nsh_app_nsh_image_viewer::crash::install();
    nsh_app_nsh_image_viewer::crash::init_logging();
    platform::run_app(
        platform::AppSource::Rust(platform::Root::of::<nsh_app_nsh_image_viewer::App>()),
        platform::AppOptions {
            title: "nsh-image-viewer".to_owned(),
            #[cfg(any(target_os = "linux", target_os = "windows"))]
            app_id: "com.nshimageviewer.app".to_owned(),
            size: (1200, 800),
            ..Default::default()
        },
    )
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
compile_error!(
    "Run this binary on macOS, Windows or Linux; use the TSX entry with nsh run for iOS and Android."
);
