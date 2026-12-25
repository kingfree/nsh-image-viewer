// SPDX-License-Identifier: GPL-3.0-only
//! Windows directory-change watcher (`ReadDirectoryChangesW`, overlapped I/O) and the pure
//! debounce state that coalesces bursts of file-system events before the engine refreshes.
//!
//! Ported/adapted from VeloFiles (https://github.com/shixiaozhong/VeloFiles, MIT):
//! `ext/explorer-fs/src/watch.rs` (overlapped `ReadDirectoryChangesW` with an immediate
//! stop event + `CancelIoEx`) and the debounce/coalesce idea of `src/store/directoryWatch.ts`.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Quiet period after the last file-system event before the change is delivered.
pub const WATCH_DEBOUNCE: Duration = Duration::from_millis(350);
/// Upper bound on how long a continuous event stream can defer a refresh.
pub const WATCH_MAX_DELAY: Duration = Duration::from_millis(1500);

/// Pure debounce/coalesce state for file-system change notifications.
///
/// `note` records an event; `deadline` is the earliest instant the accumulated changes may
/// be delivered: `min(last + WATCH_DEBOUNCE, first + WATCH_MAX_DELAY)`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WatchDebounce {
    first: Option<Instant>,
    last: Option<Instant>,
}

impl WatchDebounce {
    pub fn new() -> Self {
        Self::default()
    }

    /// True while events are waiting to be delivered.
    pub fn is_pending(&self) -> bool {
        self.first.is_some()
    }

    /// Records one or more file-system events at `now`.
    pub fn note(&mut self, now: Instant) {
        if self.first.is_none() {
            self.first = Some(now);
        }
        self.last = Some(now);
    }

    /// Instant at which the pending changes become due, if any.
    pub fn deadline(&self) -> Option<Instant> {
        let first = self.first?;
        let last = self.last.unwrap_or(first);
        Some((last + WATCH_DEBOUNCE).min(first + WATCH_MAX_DELAY))
    }

    /// Time remaining until the pending changes are due (zero when overdue).
    pub fn remaining(&self, now: Instant) -> Option<Duration> {
        self.deadline().map(|deadline| deadline.saturating_duration_since(now))
    }

    /// Whether pending changes are due at `now`.
    pub fn is_due(&self, now: Instant) -> bool {
        self.deadline().is_some_and(|deadline| now >= deadline)
    }

    /// Takes the accumulated changes if they are due at `now`: clears the pending state
    /// and returns true.
    pub fn take_due(&mut self, now: Instant) -> bool {
        if self.is_due(now) {
            self.first = None;
            self.last = None;
            true
        } else {
            false
        }
    }

    /// Clears any pending state (e.g. when the watched folder changes).
    pub fn clear(&mut self) {
        self.first = None;
        self.last = None;
    }
}

/// Shared stop flag + callback of a running watcher.
struct WatchShared {
    stop: AtomicBool,
    on_change: Box<dyn Fn() + Send + Sync>,
}

impl WatchShared {
    fn notify(&self) {
        (self.on_change)();
    }
}

/// A running directory watcher. Dropping it signals the worker thread to stop; the thread
/// cancels its pending overlapped read and exits on its own (never joined, so a stalled
/// network open can never block the engine thread's teardown).
pub struct DirWatcher {
    shared: Arc<WatchShared>,
    #[cfg(windows)]
    stop_event: isize,
    #[cfg(windows)]
    thread: Option<std::thread::JoinHandle<()>>,
}

impl DirWatcher {
    /// Starts watching `dir` (non-recursive or recursive). `on_change` is called from the
    /// watcher thread (possibly several times per burst; the caller debounces) whenever the
    /// kernel reports a change or the directory handle needs to be reopened.
    pub fn start(
        dir: &Path,
        recursive: bool,
        on_change: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self, String> {
        if !dir.is_dir() {
            return Err(format!("not a folder: {}", dir.display()));
        }
        let shared = Arc::new(WatchShared {
            stop: AtomicBool::new(false),
            on_change: Box::new(on_change),
        });
        #[cfg(windows)]
        {
            imp::start(dir, recursive, shared)
        }
        #[cfg(not(windows))]
        {
            let _ = (dir, recursive, shared);
            Err("directory watching is only implemented on Windows".to_string())
        }
    }

    /// Signals the watcher thread to stop. Called automatically on drop.
    pub fn stop(&mut self) {
        self.signal_stop();
        #[cfg(windows)]
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }

    fn signal_stop(&self) {
        if !self.shared.stop.swap(true, Ordering::AcqRel) {
            #[cfg(windows)]
            imp::signal(self.stop_event);
        }
    }
}

impl Drop for DirWatcher {
    fn drop(&mut self) {
        // Only signal: joining could block on a hung network handle (see type docs).
        self.signal_stop();
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use std::thread;

    type Handle = isize;
    const INVALID_HANDLE_VALUE: Handle = -1;
    const FILE_LIST_DIRECTORY: u32 = 0x0001;
    const FILE_SHARE_READ: u32 = 0x1;
    const FILE_SHARE_WRITE: u32 = 0x2;
    const FILE_SHARE_DELETE: u32 = 0x4;
    const OPEN_EXISTING: u32 = 3;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
    const FILE_NOTIFY_CHANGE_FILE_NAME: u32 = 0x1;
    const FILE_NOTIFY_CHANGE_DIR_NAME: u32 = 0x2;
    const FILE_NOTIFY_CHANGE_ATTRIBUTES: u32 = 0x4;
    const FILE_NOTIFY_CHANGE_SIZE: u32 = 0x8;
    const FILE_NOTIFY_CHANGE_LAST_WRITE: u32 = 0x10;
    const NOTIFY_FILTER: u32 = FILE_NOTIFY_CHANGE_FILE_NAME
        | FILE_NOTIFY_CHANGE_DIR_NAME
        | FILE_NOTIFY_CHANGE_ATTRIBUTES
        | FILE_NOTIFY_CHANGE_SIZE
        | FILE_NOTIFY_CHANGE_LAST_WRITE;
    const WAIT_OBJECT_0: u32 = 0;
    const WAIT_TIMEOUT: u32 = 258;
    const INFINITE: u32 = 0xFFFF_FFFF;

    #[repr(C)]
    struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: u32,
        offset_high: u32,
        h_event: Handle,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateFileW(
            name: *const u16,
            access: u32,
            share: u32,
            security: *const c_void,
            disposition: u32,
            flags: u32,
            template: Handle,
        ) -> Handle;
        fn CreateEventW(security: *const c_void, manual_reset: i32, initial: i32, name: *const u16) -> Handle;
        fn SetEvent(event: Handle) -> i32;
        fn ResetEvent(event: Handle) -> i32;
        fn CloseHandle(object: Handle) -> i32;
        fn CancelIoEx(file: Handle, overlapped: *const Overlapped) -> i32;
        fn ReadDirectoryChangesW(
            dir: Handle,
            buffer: *mut c_void,
            buffer_len: u32,
            watch_subtree: i32,
            filter: u32,
            bytes_returned: *mut u32,
            overlapped: *mut Overlapped,
            completion: *const c_void,
        ) -> i32;
        fn GetOverlappedResult(file: Handle, overlapped: *const Overlapped, transferred: *mut u32, wait: i32) -> i32;
        fn WaitForMultipleObjects(count: u32, handles: *const Handle, wait_all: i32, milliseconds: u32) -> u32;
    }

    pub(super) fn signal(stop_event: Handle) {
        // SAFETY: stop_event is a live manual-reset event owned by the watcher thread.
        unsafe {
            SetEvent(stop_event);
        }
    }

    fn open_dir(wide: &[u16]) -> Option<Handle> {
        // SAFETY: wide is a NUL-terminated UTF-16 path.
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                FILE_LIST_DIRECTORY,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
                0,
            )
        };
        (handle != INVALID_HANDLE_VALUE && handle != 0).then_some(handle)
    }

    pub(super) fn start(dir: &Path, recursive: bool, shared: Arc<WatchShared>) -> Result<DirWatcher, String> {
        let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
        // SAFETY: plain Win32 event creation with null security/name.
        let io_event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        if io_event == 0 {
            return Err("CreateEventW(io) failed".into());
        }
        // SAFETY: as above; manual-reset stop event.
        let stop_event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        if stop_event == 0 {
            // SAFETY: io_event is a valid handle we just created.
            unsafe {
                CloseHandle(io_event);
            }
            return Err("CreateEventW(stop) failed".into());
        }
        let thread_shared = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("siv-browser-watch".into())
            .spawn(move || {
                watch_thread(wide, recursive, io_event, stop_event, thread_shared);
                // SAFETY: both events are owned by this thread now.
                unsafe {
                    CloseHandle(io_event);
                    CloseHandle(stop_event);
                }
            });
        match thread {
            Ok(thread) => Ok(DirWatcher {
                shared,
                stop_event,
                thread: Some(thread),
            }),
            Err(err) => {
                // SAFETY: no thread owns the events yet.
                unsafe {
                    CloseHandle(io_event);
                    CloseHandle(stop_event);
                }
                Err(format!("watcher thread spawn failed: {err}"))
            }
        }
    }

    fn watch_thread(
        wide: Vec<u16>,
        recursive: bool,
        io_event: Handle,
        stop_event: Handle,
        shared: Arc<WatchShared>,
    ) {
        let mut buffer = vec![0u8; 32 * 1024];
        let mut overlapped = Overlapped {
            internal: 0,
            internal_high: 0,
            offset: 0,
            offset_high: 0,
            h_event: io_event,
        };
        let handles = [stop_event, io_event];
        let mut retry_backoff = 250u32;
        while !shared.stop.load(Ordering::Acquire) {
            let Some(dir_handle) = open_dir(&wide) else {
                // Folder missing / temporarily unavailable: tell the engine to refresh and
                // wait for the stop event (or a short retry delay).
                shared.notify();
                // SAFETY: stop_event is a valid manual-reset event.
                let waited = unsafe { WaitForMultipleObjects(1, &stop_event, 0, retry_backoff) };
                if waited != WAIT_TIMEOUT {
                    break;
                }
                retry_backoff = (retry_backoff * 2).min(4_000);
                continue;
            };
            retry_backoff = 250;
            // Inner loop: arm one overlapped read at a time until the directory handle fails
            // or a stop is requested.
            loop {
                if shared.stop.load(Ordering::Acquire) {
                    break;
                }
                overlapped.internal = 0;
                overlapped.internal_high = 0;
                overlapped.offset = 0;
                overlapped.offset_high = 0;
                overlapped.h_event = io_event;
                // SAFETY: plain Win32 event reset on our own event.
                unsafe {
                    ResetEvent(io_event);
                }
                // SAFETY: buffer and overlapped live for the whole inner loop; the pending
                // read is always completed (GetOverlappedResult with wait) before reusing them.
                let ok = unsafe {
                    ReadDirectoryChangesW(
                        dir_handle,
                        buffer.as_mut_ptr().cast::<c_void>(),
                        buffer.len() as u32,
                        if recursive { 1 } else { 0 },
                        NOTIFY_FILTER,
                        ptr::null_mut(),
                        &mut overlapped,
                        ptr::null(),
                    )
                };
                if ok == 0 {
                    break;
                }
                // Stop event first: a continuous write flood cannot starve cancellation.
                // SAFETY: handles points at a 2-element array; both handles are valid.
                let wait = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
                if wait == WAIT_OBJECT_0 + 1 {
                    let mut transferred: u32 = 0;
                    // SAFETY: completes the pending overlapped read without waiting.
                    let got = unsafe { GetOverlappedResult(dir_handle, &overlapped, &mut transferred, 0) };
                    if got == 0 {
                        break;
                    }
                    // Even transferred == 0 (kernel buffer overflow) means the folder changed.
                    shared.notify();
                } else {
                    // Stop requested, or an unexpected wait failure: cancel the pending I/O
                    // and wait for its completion so the kernel never touches freed buffers.
                    // SAFETY: CancelIoEx only cancels our own overlapped operation; the wait
                    // completion below guarantees the kernel is done with buffer/overlapped.
                    unsafe {
                        CancelIoEx(dir_handle, &overlapped);
                        let mut transferred: u32 = 0;
                        GetOverlappedResult(dir_handle, &overlapped, &mut transferred, 1);
                    }
                    break;
                }
            }
            // SAFETY: dir_handle was opened by open_dir above.
            unsafe {
                CloseHandle(dir_handle);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(base: Instant, ms: u64) -> Instant {
        base + Duration::from_millis(ms)
    }

    #[test]
    fn debounce_waits_for_quiet_period() {
        let base = Instant::now();
        let mut debounce = WatchDebounce::new();
        assert!(!debounce.is_pending());
        assert_eq!(debounce.deadline(), None);
        assert_eq!(debounce.remaining(base), None);
        assert!(!debounce.take_due(base));

        debounce.note(t(base, 100));
        assert!(debounce.is_pending());
        assert_eq!(debounce.deadline(), Some(t(base, 100) + WATCH_DEBOUNCE));
        assert_eq!(debounce.remaining(t(base, 100)), Some(WATCH_DEBOUNCE));
        assert!(!debounce.is_due(t(base, 449)));
        assert!(debounce.is_due(t(base, 450)));
        assert!(!debounce.take_due(t(base, 449)));
        assert!(debounce.is_pending());
        assert!(debounce.take_due(t(base, 450)));
        assert!(!debounce.is_pending());
        assert!(!debounce.take_due(t(base, 5000)));
    }

    #[test]
    fn bursts_reset_the_quiet_period_but_cap_the_total_delay() {
        let base = Instant::now();
        let mut debounce = WatchDebounce::new();
        debounce.note(t(base, 0));
        // An event every 200 ms keeps pushing the quiet deadline out ...
        debounce.note(t(base, 200));
        debounce.note(t(base, 400));
        debounce.note(t(base, 600));
        debounce.note(t(base, 800));
        assert_eq!(debounce.deadline(), Some(t(base, 800) + WATCH_DEBOUNCE));
        assert!(!debounce.take_due(t(base, 1149)));
        // ... until the max delay from the first event (0 + 1500) wins.
        debounce.note(t(base, 1300));
        assert_eq!(debounce.deadline(), Some(t(base, 0) + WATCH_MAX_DELAY));
        assert!(!debounce.take_due(t(base, 1499)));
        debounce.note(t(base, 1400));
        assert_eq!(debounce.deadline(), Some(t(base, 1500)));
        assert!(debounce.take_due(t(base, 1500)));
        assert!(!debounce.is_pending());
    }

    #[test]
    fn clear_drops_pending_changes() {
        let base = Instant::now();
        let mut debounce = WatchDebounce::new();
        debounce.note(t(base, 10));
        debounce.clear();
        assert!(!debounce.is_pending());
        assert!(!debounce.is_due(t(base, 9_999)));
    }

    #[test]
    fn watcher_detects_file_creation_and_stops_cleanly() {
        let dir = std::env::temp_dir().join(format!(
            "siv-browser-watch-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hits_cb = Arc::clone(&hits);
        let mut watcher = DirWatcher::start(&dir, false, move || {
            hits_cb.fetch_add(1, Ordering::AcqRel);
        })
        .expect("watcher starts for an existing folder");
        // Give the worker a moment to arm ReadDirectoryChangesW, then create a file.
        std::thread::sleep(Duration::from_millis(150));
        std::fs::write(dir.join("watched.txt"), b"hello").unwrap();
        let deadline = Instant::now() + Duration::from_secs(4);
        while hits.load(Ordering::Acquire) == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(hits.load(Ordering::Acquire) > 0, "watcher did not report the new file");
        watcher.stop();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(DirWatcher::start(&dir, false, || {}).is_err());
    }
}
