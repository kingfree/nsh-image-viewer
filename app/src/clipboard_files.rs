// SPDX-License-Identifier: GPL-3.0-only
//! Copy a file to the clipboard as `CF_HDROP` (Explorer paste / Ctrl+V).
//!
//! Upstream uses the `clipboard-rs` crate (`src/ui/utils.rs::copy_file_to_clipboard`);
//! the app already compiles the `windows` crate through `siv-extras`, so this is a
//! direct Win32 implementation of the same DROPFILES payload (UTF-16, double NUL).

use std::path::Path;

/// Puts `path` on the clipboard as a file drop list. Returns the clipboard error text
/// on failure (the caller shows it as a status note / alert).
#[cfg(target_os = "windows")]
pub fn copy_file_to_clipboard(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Foundation::POINT;
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
    use windows::Win32::System::Ole::CF_HDROP;
    use windows::Win32::UI::Shell::DROPFILES;

    if !path.exists() {
        return Err(format!("File not found: {}", path.display()));
    }
    // Absolute path so Explorer pastes into the folder the user is looking at. Use
    // std::path::absolute (not canonicalize): no \\?\ prefix, which some drop targets reject.
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let absolute = absolute.to_string_lossy();
    // CF_HDROP / fWide lists are terminated by a double NUL (path, NUL, NUL).
    let wide: Vec<u16> = absolute
        .encode_utf16()
        .chain(std::iter::once(0))
        .chain(std::iter::once(0))
        .collect();
    let header_size = std::mem::size_of::<DROPFILES>();
    let payload_bytes = wide.len() * std::mem::size_of::<u16>();
    let total = header_size + payload_bytes;

    unsafe {
        OpenClipboard(None).map_err(|err| format!("OpenClipboard failed: {err}"))?;
        let result = (|| -> Result<(), String> {
            EmptyClipboard().map_err(|err| format!("EmptyClipboard failed: {err}"))?;
            let handle = GlobalAlloc(GMEM_MOVEABLE, total)
                .map_err(|err| format!("GlobalAlloc failed: {err}"))?;
            let ptr = GlobalLock(handle);
            if ptr.is_null() {
                return Err("GlobalLock failed".to_string());
            }
            // DROPFILES is packed(1): write its fields through unaligned writes.
            let base = ptr as *mut u8;
            std::ptr::write_unaligned(base as *mut DROPFILES, DROPFILES {
                pFiles: header_size as u32,
                pt: POINT { x: 0, y: 0 },
                fNC: false.into(),
                fWide: true.into(),
            });
            std::ptr::copy_nonoverlapping(
                wide.as_ptr() as *const u8,
                base.add(header_size),
                payload_bytes,
            );
            let _ = GlobalUnlock(handle);
            // SetClipboardData takes ownership of the HGLOBAL on success.
            match SetClipboardData(CF_HDROP.0 as u32, Some(windows::Win32::Foundation::HANDLE(handle.0))) {
                Ok(_) => Ok(()),
                Err(err) => Err(format!("SetClipboardData failed: {err}")),
            }
        })();
        let _ = CloseClipboard();
        result
    }
}

/// Non-Windows builds have no `CF_HDROP` clipboard format.
#[cfg(not(target_os = "windows"))]
pub fn copy_file_to_clipboard(_path: &Path) -> Result<(), String> {
    Err("Copying a file to the clipboard is only available on Windows".to_string())
}