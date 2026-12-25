// SPDX-License-Identifier: GPL-3.0-only
//! Windows Explorer shell context menu for browser rows and tree folders: runs
//! `IContextMenu::QueryContextMenu` + `TrackPopupMenuEx` on a dedicated STA worker thread
//! (never on the engine thread), appends our own commands (Open image in viewer, Set as
//! gallery folder, Open in Explorer, Copy path) to the native menu and reports the chosen
//! command back to the engine; on COM failure falls back to an NSH popup menu with the
//! same actions plus Properties.
//!
//! Ported/adapted from VeloFiles (https://github.com/shixiaozhong/VeloFiles, MIT):
//! `ext/os-shell/src/context_menu.rs` (`menu_for_one` / `menu_for_background` /
//! `InvokeCommand` / `show_native_context_menu`) and `ext/os-shell/src/sta.rs` (STA
//! thread + hidden owner window + menu-message hook for `IContextMenu2/3`).

use std::path::{Path, PathBuf};

use nsh_core::element::desktop::{MenuItem, popup_menu_at};
use nsh_core::element::{blocking, set_clipboard_text};
use nsh_core::geometry::{Point, Points};

use crate::i18n::tr;
use crate::state::AppState;

/// First command id used for the browser's own appended menu entries. Classic shell
/// commands use `1..0x7FFF` after `QueryContextMenu(1, 0x7FFF)`.
pub const CUSTOM_ID_BASE: u32 = 0xE000;

/// Browser-specific commands appended to the native menu (and shown in the fallback menu).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellCustomAction {
    OpenInViewer,
    SetGalleryFolder,
    OpenInExplorer,
    CopyPath,
}

impl ShellCustomAction {
    /// Native menu command id.
    pub fn id(self) -> u32 {
        CUSTOM_ID_BASE + self.index() as u32
    }

    fn index(self) -> u8 {
        match self {
            ShellCustomAction::OpenInViewer => 0,
            ShellCustomAction::SetGalleryFolder => 1,
            ShellCustomAction::OpenInExplorer => 2,
            ShellCustomAction::CopyPath => 3,
        }
    }

    /// i18n label key (`locales/*.yaml`).
    pub fn label_key(self) -> &'static str {
        match self {
            ShellCustomAction::OpenInViewer => "browser.menu.open_in_viewer",
            ShellCustomAction::SetGalleryFolder => "browser.menu.set_gallery",
            ShellCustomAction::OpenInExplorer => "browser.menu.open_in_explorer",
            ShellCustomAction::CopyPath => "browser.menu.copy_path",
        }
    }
}

/// Maps a native menu command id back to a browser action.
pub fn parse_custom_id(id: u32) -> Option<ShellCustomAction> {
    match id.checked_sub(CUSTOM_ID_BASE)? {
        0 => Some(ShellCustomAction::OpenInViewer),
        1 => Some(ShellCustomAction::SetGalleryFolder),
        2 => Some(ShellCustomAction::OpenInExplorer),
        3 => Some(ShellCustomAction::CopyPath),
        _ => None,
    }
}

/// Browser commands offered for `path`: an image file gets "Open image in viewer" first;
/// folders and images can be set as the gallery folder (an image's parent folder is used).
pub fn custom_actions_for(path: &Path, background: bool) -> Vec<ShellCustomAction> {
    let is_dir = path.is_dir();
    let is_image = !is_dir && siv_browser::entries::is_image_name(&path.to_string_lossy());
    let mut actions = Vec::new();
    if is_image && !background {
        actions.push(ShellCustomAction::OpenInViewer);
    }
    if is_dir || is_image {
        actions.push(ShellCustomAction::SetGalleryFolder);
    }
    actions.push(ShellCustomAction::OpenInExplorer);
    actions.push(ShellCustomAction::CopyPath);
    actions
}

/// Result of the native shell menu worker (handled on the engine thread).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellMenuOutcome {
    /// The user closed the menu without choosing anything.
    Dismissed,
    /// One of the appended browser commands was chosen.
    Custom(ShellCustomAction),
    /// A shell verb was invoked (verbose name, or `invoked` when the verb is unnamed).
    Invoked(String),
    /// The native menu could not be shown (COM failure); the caller shows the fallback.
    Failed(String),
}

/// Shows the native Explorer context menu for `path` and blocks until the user picks an
/// item or dismisses it. Must run on a worker thread: the menu is a modal Win32 loop.
/// `items` are the browser commands appended after the shell verbs with their labels.
pub fn show_shell_menu_blocking(
    path: &Path,
    background: bool,
    extended: bool,
    items: &[(ShellCustomAction, String)],
) -> ShellMenuOutcome {
    #[cfg(windows)]
    {
        win::show(path, background, extended, items)
    }
    #[cfg(not(windows))]
    {
        let _ = (path, background, extended, items);
        ShellMenuOutcome::Failed("native shell menus are only available on Windows".to_string())
    }
}

/// Opens `path` with its default Windows handler (worker thread; ShellExecuteW).
pub fn shell_open_default(path: &Path) {
    #[cfg(windows)]
    {
        win::shell_execute(path, None);
    }
    #[cfg(not(windows))]
    {
        let _ = path;
    }
}

/// Shows the Windows "Properties" dialog for `path` (worker thread; ShellExecuteW).
pub fn shell_show_properties(path: &Path) {
    #[cfg(windows)]
    {
        win::shell_execute(path, Some("properties"));
    }
    #[cfg(not(windows))]
    {
        let _ = path;
    }
}

/// Reveals `path` in Explorer (selects it inside its parent; opens a folder directly).
pub fn reveal_in_explorer(path: &Path) {
    let path = path.to_path_buf();
    std::thread::Builder::new()
        .name("siv-reveal".into())
        .spawn(move || {
            let mut command = std::process::Command::new("explorer.exe");
            if path.is_dir() {
                command.arg(&path);
            } else {
                command.arg(format!("/select,{}", path.display()));
            }
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                command.creation_flags(CREATE_NO_WINDOW);
            }
            if let Err(err) = command.spawn() {
                log::warn!(target: "app.browser.shell", "explorer.exe failed: {err}");
            }
        })
        .ok();
}

impl AppState {
    /// Right-click on a browser row / tree folder: appends our browser commands with
    /// localized labels and opens the native Explorer context menu on a blocking worker
    /// (STA COM). The outcome returns through `spawn_task` to `finish_shell_menu`.
    pub fn open_path_context_menu(
        &self,
        path: PathBuf,
        background: bool,
        extended: bool,
        at: Point<Points>,
    ) {
        let _ = self.locale.get();
        let actions = custom_actions_for(&path, background);
        let items: Vec<(ShellCustomAction, String)> = actions
            .into_iter()
            .map(|action| (action, tr(&self.locale, action.label_key())))
            .collect();
        let state = self.clone();
        let worker_path = path.clone();
        self.spawn_task(async move {
            let outcome = blocking(move || {
                show_shell_menu_blocking(&worker_path, background, extended, &items)
            })
            .await
            .unwrap_or_else(|err| ShellMenuOutcome::Failed(format!("menu worker failed: {err}")));
            state.finish_shell_menu(path, background, at, outcome);
        });
    }

    /// Engine-thread handling of the native menu outcome.
    pub fn finish_shell_menu(
        &self,
        path: PathBuf,
        background: bool,
        at: Point<Points>,
        outcome: ShellMenuOutcome,
    ) {
        match outcome {
            ShellMenuOutcome::Dismissed => {}
            ShellMenuOutcome::Custom(action) => self.run_browser_action(action, &path, background),
            ShellMenuOutcome::Invoked(verb) => {
                log::info!(target: "app.browser.shell", "shell verb {verb} on {}", path.display());
                self.note(format!("Explorer: {verb}"));
                // Shell verbs may rename / delete / create files: the folder watcher picks
                // the change up, but refresh the lists right away for instant feedback.
                self.refresh_image_list();
                self.handle_tree_command(siv_tree::TreeCommand::Refresh(None));
            }
            ShellMenuOutcome::Failed(err) => {
                log::warn!(target: "app.browser.shell", "native context menu failed: {err}");
                if !self.modal_open() {
                    self.show_fallback_path_menu(path, background, at);
                }
            }
        }
    }

    /// Fallback NSH popup menu (shown when the COM shell menu fails): Open / Open image in
    /// viewer, Set as gallery folder, Open in Explorer, Copy path, Properties.
    pub fn show_fallback_path_menu(&self, path: PathBuf, background: bool, at: Point<Points>) {
        let _ = self.locale.get();
        let mut items: Vec<MenuItem> = Vec::new();
        let is_dir = path.is_dir();
        let is_image = !is_dir && siv_browser::entries::is_image_name(&path.to_string_lossy());
        if !background {
            let s = self.clone();
            let p = path.clone();
            let label = if is_image {
                tr(&self.locale, "browser.menu.open_in_viewer")
            } else {
                tr(&self.locale, "browser.menu.open")
            };
            items.push(MenuItem::new(label).on_select(move || {
                if p.is_dir() {
                    s.nav_open_path(p.clone(), "fallback menu");
                } else if is_image {
                    s.open_file(p.clone(), "fallback menu");
                } else {
                    shell_open_default(&p);
                }
            }));
        }
        if is_dir || is_image {
            let s = self.clone();
            let p = path.clone();
            items.push(
                MenuItem::new(tr(&self.locale, "browser.menu.set_gallery"))
                    .on_select(move || s.run_browser_action(ShellCustomAction::SetGalleryFolder, &p, false)),
            );
        }
        items.push(MenuItem::separator());
        {
            let s = self.clone();
            let p = path.clone();
            items.push(
                MenuItem::new(tr(&self.locale, "browser.menu.open_in_explorer"))
                    .on_select(move || s.run_browser_action(ShellCustomAction::OpenInExplorer, &p, false)),
            );
        }
        {
            let s = self.clone();
            let p = path.clone();
            items.push(
                MenuItem::new(tr(&self.locale, "browser.menu.copy_path"))
                    .on_select(move || s.run_browser_action(ShellCustomAction::CopyPath, &p, false)),
            );
        }
        items.push(MenuItem::separator());
        {
            let p = path.clone();
            items.push(
                MenuItem::new(tr(&self.locale, "browser.menu.properties"))
                    .on_select(move || shell_show_properties(&p)),
            );
        }
        drop(popup_menu_at(items, at));
    }

    /// Executes a browser menu command on the engine thread (cheap: opens folders, copies
    /// text, or spawns a detached worker for Explorer / Properties).
    pub fn run_browser_action(&self, action: ShellCustomAction, path: &Path, background: bool) {
        let folder = if path.is_dir() {
            path.to_path_buf()
        } else {
            path.parent().map(Path::to_path_buf).unwrap_or_else(|| path.to_path_buf())
        };
        match action {
            ShellCustomAction::OpenInViewer => {
                if path.is_file() {
                    self.open_file(path.to_path_buf(), "shell menu");
                }
            }
            ShellCustomAction::SetGalleryFolder => {
                if folder.is_dir() {
                    self.set_gallery_folder(&folder);
                } else {
                    self.note(format!("Not a folder: {}", folder.display()));
                }
            }
            ShellCustomAction::OpenInExplorer => {
                if background {
                    self.navigate_to_explorer_folder(&folder);
                } else {
                    reveal_in_explorer(path);
                }
                self.note("Opened in Explorer");
            }
            ShellCustomAction::CopyPath => {
                let text = path.to_string_lossy().into_owned();
                let _ = set_clipboard_text(&text);
                self.note("Path copied to clipboard");
            }
        }
    }

    /// Sets `dir` as the viewer's gallery folder: opens it in the viewer and selects /
    /// reveals it in the folder tree when the tree knows the folder.
    pub fn set_gallery_folder(&self, dir: &Path) {
        if !dir.is_dir() {
            self.note(format!("Not a folder: {}", dir.display()));
            return;
        }
        self.handle_tree_command(siv_tree::TreeCommand::Select(dir.to_path_buf()));
        // Select emits an open request consumed by pump_tree; open directly as well in case
        // the folder is outside the Places tree (network share, unmounted drive...).
        if !self
            .folder
            .get_untracked()
            .is_some_and(|current| siv_browser::same_path_key(Path::new(&current)) == siv_browser::same_path_key(dir))
        {
            self.open_folder(dir.to_path_buf(), "set as gallery folder");
        }
        self.note(format!("Gallery folder: {}", dir.display()));
    }

    fn navigate_to_explorer_folder(&self, folder: &Path) {
        let folder = folder.to_path_buf();
        std::thread::spawn(move || {
            let mut command = std::process::Command::new("explorer.exe");
            command.arg(&folder);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                command.creation_flags(CREATE_NO_WINDOW);
            }
            if let Err(err) = command.spawn() {
                log::warn!(target: "app.browser.shell", "explorer.exe failed: {err}");
            }
        });
    }
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::cell::RefCell;
    use std::ffi::{CString, c_void};
    use std::mem::size_of;
    use std::ptr;

    use windows::Win32::Foundation::{HWND, HINSTANCE, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::{
        CMF_CANRENAME, CMF_EXPLORE, CMF_EXTENDEDVERBS, CMF_NORMAL, CMIC_MASK_PTINVOKE,
        CMINVOKECOMMANDINFO, CMINVOKECOMMANDINFOEX, GCS_VERBW, IContextMenu, IContextMenu2,
        IContextMenu3, IShellFolder, SHBindToObject, SHBindToParent, SHParseDisplayName,
        ShellExecuteW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
        GetCursorPos, MF_SEPARATOR, MF_STRING, PostMessageW, RegisterClassW, SW_SHOWNORMAL,
        SetForegroundWindow, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx,
        WM_DRAWITEM, WM_INITMENUPOPUP, WM_MEASUREITEM, WM_MENUCHAR, WM_NULL,
        WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
    };
    use windows::core::{Interface, PCSTR, PCWSTR, PSTR, w};

    const CMIC_MASK_UNICODE: u32 = 0x4000;
    /// Maximum menu command id passed to `QueryContextMenu` (classic shell range).
    const SHELL_CMD_LAST: u32 = 0x7FFF;

    thread_local! {
        /// `IContextMenu2/3` hooks for the menu currently tracked on this (worker) thread.
        static MENU_HOOK: RefCell<Option<(Option<IContextMenu2>, Option<IContextMenu3>)>> =
            const { RefCell::new(None) };
    }

    unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if matches!(msg, WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR) {
            // Clone the COM interfaces out of the cell so the borrow ends before the shell
            // extension re-enters this window procedure.
            let hook = MENU_HOOK.with(|cell| cell.borrow().clone());
            if let Some((cm2, cm3)) = hook {
                if let Some(c3) = cm3 {
                    let mut result = LRESULT(0);
                    // SAFETY: forwarding the menu message to the shell's IContextMenu3.
                    if unsafe { c3.HandleMenuMsg2(msg, wp, lp, Some(&mut result)) }.is_ok() {
                        return result;
                    }
                } else if let Some(c2) = cm2 {
                    // SAFETY: forwarding the menu message to the shell's IContextMenu2.
                    if unsafe { c2.HandleMenuMsg(msg, wp, lp) }.is_ok() {
                        return LRESULT(0);
                    }
                }
            }
        }
        // SAFETY: default processing for every other message.
        unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(Some(0)).collect()
    }

    /// Owned PIDL freed with `CoTaskMemFree`.
    struct Pidl(*mut ITEMIDLIST);

    impl Drop for Pidl {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: SHParseDisplayName allocated this PIDL with the COM task allocator.
                unsafe {
                    CoTaskMemFree(Some(self.0 as *const c_void));
                }
            }
        }
    }

    fn parse_pidl(path: &Path) -> Result<Pidl, String> {
        let text = path.to_string_lossy().replace('/', "\\");
        let text = siv_browser::friendly_path_str(&text);
        let w = wide(&text);
        let mut pidl: *mut ITEMIDLIST = ptr::null_mut();
        // SAFETY: w is NUL-terminated; pidl receives an owned PIDL freed by Pidl::drop.
        unsafe { SHParseDisplayName(PCWSTR(w.as_ptr()), None, &mut pidl, 0, None) }
            .map_err(|e| format!("SHParseDisplayName failed for {}: {e}", path.display()))?;
        if pidl.is_null() {
            return Err(format!("SHParseDisplayName returned no PIDL for {}", path.display()));
        }
        Ok(Pidl(pidl))
    }

    fn bind_folder(path: &Path) -> Result<IShellFolder, String> {
        let pidl = parse_pidl(path)?;
        // SAFETY: pidl is a valid absolute PIDL; the returned folder AddRefs its own state.
        unsafe { SHBindToObject::<_, _, IShellFolder>(None, pidl.0, None) }
            .map_err(|e| format!("SHBindToObject failed for {}: {e}", path.display()))
    }

    /// Shell context menu for one filesystem item (file or folder).
    fn menu_for_one(owner: HWND, item: &Path) -> Result<IContextMenu, String> {
        let abs = parse_pidl(item)?;
        let mut last: *mut ITEMIDLIST = ptr::null_mut();
        // SAFETY: abs is a valid absolute PIDL; `last` points into it and lives as long as abs.
        let sf: IShellFolder = unsafe { SHBindToParent(abs.0, Some(&mut last)) }
            .map_err(|e| format!("SHBindToParent failed: {e}"))?;
        let children = [last as *const ITEMIDLIST];
        // SAFETY: `children` holds the item's child PIDL owned by `abs`.
        unsafe { sf.GetUIObjectOf::<IContextMenu>(owner, &children, None) }
            .map_err(|e| format!("GetUIObjectOf failed: {e}"))
    }

    /// Background context menu of a folder (empty area of the folder).
    fn menu_for_background(owner: HWND, dir: &Path) -> Result<IContextMenu, String> {
        let sf = bind_folder(dir)?;
        // SAFETY: CreateViewObject returns the folder's IContextMenu view object.
        unsafe { sf.CreateViewObject::<IContextMenu>(owner) }
            .map_err(|e| format!("CreateViewObject failed for {}: {e}", dir.display()))
    }

    fn verb_of(cm: &IContextMenu, offset: usize) -> String {
        let mut buffer = [0u16; 256];
        // SAFETY: buffer is a writable UTF-16 array of 256 code units.
        let result = unsafe {
            cm.GetCommandString(
                offset,
                GCS_VERBW,
                None,
                PSTR(buffer.as_mut_ptr() as *mut u8),
                buffer.len() as u32,
            )
        };
        if result.is_err() {
            return "invoked".to_string();
        }
        let len = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
        let verb = String::from_utf16_lossy(&buffer[..len]);
        if verb.is_empty() { "invoked".to_string() } else { verb }
    }

    fn invoke_classic(
        owner: HWND,
        cm: &IContextMenu,
        dir: Option<&Path>,
        offset: u32,
        pt: POINT,
    ) -> Result<String, String> {
        let verb = verb_of(cm, offset as usize);
        let dir_a = dir
            .filter(|d| d.to_string_lossy().is_ascii())
            .and_then(|d| CString::new(d.to_string_lossy().as_bytes()).ok());
        let dir_w = dir.map(|d| wide(&d.to_string_lossy()));
        let info = CMINVOKECOMMANDINFOEX {
            cbSize: size_of::<CMINVOKECOMMANDINFOEX>() as u32,
            fMask: CMIC_MASK_UNICODE | CMIC_MASK_PTINVOKE,
            hwnd: owner,
            lpVerb: PCSTR(offset as usize as *const u8),
            lpVerbW: PCWSTR(offset as usize as *const u16),
            lpDirectory: dir_a.as_ref().map_or(PCSTR::null(), |d| PCSTR(d.as_ptr() as *const u8)),
            lpDirectoryW: dir_w.as_ref().map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr())),
            nShow: SW_SHOWNORMAL.0,
            ptInvoke: pt,
            ..Default::default()
        };
        // SAFETY: all pointers in `info` outlive this call; the verb is passed as an offset
        // in MAKEINTRESOURCE form per the IContextMenu contract.
        unsafe { cm.InvokeCommand(&info as *const _ as *const CMINVOKECOMMANDINFO) }
            .map_err(|e| format!("Shell command failed: {e}"))?;
        Ok(verb)
    }

    fn working_dir(path: &Path, background: bool) -> Option<PathBuf> {
        if background {
            Some(path.to_path_buf())
        } else {
            path.parent().map(Path::to_path_buf).or_else(|| Some(path.to_path_buf()))
        }
    }

    /// Creates the hidden owner window for the popup menu (its wndproc receives the menu
    /// messages forwarded to `IContextMenu2/3`).
    fn create_owner() -> Result<(HWND, HINSTANCE), String> {
        // SAFETY: GetModuleHandleW returns the module handle of this executable.
        let hinst = unsafe { GetModuleHandleW(None) }.map_err(|e| format!("GetModuleHandleW failed: {e}"))?;
        let class = w!("SivBrowserShellMenuOwner");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: HINSTANCE(hinst.0),
            lpszClassName: class,
            ..Default::default()
        };
        // SAFETY: wc is a valid WNDCLASSW for the lifetime of the call; a duplicate
        // registration from a previous menu on another thread is ignored (ERROR_CLASS_ALREADY_EXISTS).
        unsafe {
            RegisterClassW(&wc);
        }
        // SAFETY: class name and window name are NUL-terminated static/literal strings.
        let owner = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class,
                w!(""),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(HINSTANCE(hinst.0)),
                None,
            )
        }
        .map_err(|e| format!("CreateWindowExW failed: {e}"))?;
        Ok((owner, hinst.into()))
    }

    pub(super) fn show(
        path: &Path,
        background: bool,
        extended: bool,
        items: &[(ShellCustomAction, String)],
    ) -> ShellMenuOutcome {
        // Dedicated STA + OLE initialization for this worker thread.
        // SAFETY: called once on a fresh worker thread before any shell COM object is created.
        if let Err(err) = unsafe { OleInitialize(None) } {
            return ShellMenuOutcome::Failed(format!("OleInitialize failed: {err}"));
        }
        let result = show_inner(path, background, extended, items);
        MENU_HOOK.with(|cell| *cell.borrow_mut() = None);
        // SAFETY: balanced with OleInitialize above; released only after show_inner dropped
        // every COM interface and window.
        unsafe {
            OleUninitialize();
        }
        match result {
            Ok(outcome) => outcome,
            Err(err) => ShellMenuOutcome::Failed(err),
        }
    }

    fn show_inner(
        path: &Path,
        background: bool,
        extended: bool,
        items: &[(ShellCustomAction, String)],
    ) -> Result<ShellMenuOutcome, String> {
        if !path.exists() {
            return Err(format!("path no longer exists: {}", path.display()));
        }
        let (owner, _hinst) = create_owner()?;
        // RAII guard for the owner window.
        struct OwnerGuard(HWND);
        impl Drop for OwnerGuard {
            fn drop(&mut self) {
                // SAFETY: owner is a live window created by create_owner on this thread.
                unsafe {
                    let _ = DestroyWindow(self.0);
                }
            }
        }
        let owner_guard = OwnerGuard(owner);

        let cm = if background {
            menu_for_background(owner, path)?
        } else {
            menu_for_one(owner, path)?
        };

        let dir = working_dir(path, background);
        // SAFETY: GetCursorPos writes into a valid stack POINT.
        let mut cursor = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut cursor);
        }

        // SAFETY: CreatePopupMenu returns a fresh menu owned by us (destroyed below).
        let hmenu = unsafe { CreatePopupMenu() }.map_err(|e| format!("CreatePopupMenu failed: {e}"))?;
        struct MenuGuard(Option<windows::Win32::UI::WindowsAndMessaging::HMENU>);
        impl Drop for MenuGuard {
            fn drop(&mut self) {
                if let Some(hmenu) = self.0.take() {
                    // SAFETY: hmenu is the popup menu we created on this thread.
                    unsafe {
                        let _ = DestroyMenu(hmenu);
                    }
                }
            }
        }
        let mut menu_guard = MenuGuard(Some(hmenu));

        let mut flags = CMF_NORMAL | CMF_EXPLORE;
        if !background {
            flags |= CMF_CANRENAME;
        }
        if extended {
            flags |= CMF_EXTENDEDVERBS;
        }
        // SAFETY: hmenu is a valid popup menu; QueryContextMenu fills it in.
        let queried = unsafe { cm.QueryContextMenu(hmenu, 0, 1, SHELL_CMD_LAST, flags) };
        queried.ok().map_err(|e| format!("QueryContextMenu failed: {e}"))?;

        // Append the browser's own commands after the shell verbs.
        if !items.is_empty() {
            // SAFETY: valid menu handle; AppendMenuW copies the label strings.
            unsafe {
                let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
            }
            for (action, label) in items {
                let w = wide(label);
                // SAFETY: w is NUL-terminated and alive for this call.
                if let Err(err) = unsafe { AppendMenuW(hmenu, MF_STRING, action.id() as usize, PCWSTR(w.as_ptr())) } {
                    log::warn!(target: "app.browser.shell", "AppendMenuW failed: {err}");
                }
            }
        }

        // SAFETY: QI for the optional menu-message interfaces of the same shell object.
        let cm2: Option<IContextMenu2> = cm.cast().ok();
        // SAFETY: as above.
        let cm3: Option<IContextMenu3> = cm.cast().ok();
        MENU_HOOK.with(|cell| *cell.borrow_mut() = Some((cm2, cm3)));

        // SAFETY: brings the owner to the foreground so the popup dismisses correctly when
        // the user clicks elsewhere (standard TrackPopupMenu requirement).
        unsafe {
            let _ = SetForegroundWindow(owner);
        }
        // SAFETY: modal menu loop on this worker thread; returns the chosen command id
        // (or 0 when dismissed) because of TPM_RETURNCMD.
        let chosen = unsafe {
            TrackPopupMenuEx(
                hmenu,
                (TPM_RETURNCMD | TPM_RIGHTBUTTON).0,
                cursor.x,
                cursor.y,
                owner,
                None,
            )
        };
        // SAFETY: standard foreground fix-up after a popup menu closes.
        unsafe {
            let _ = PostMessageW(Some(owner), WM_NULL, WPARAM(0), LPARAM(0));
        }
        MENU_HOOK.with(|cell| *cell.borrow_mut() = None);

        let id = chosen.0 as u32;
        let outcome = if id == 0 {
            ShellMenuOutcome::Dismissed
        } else if let Some(action) = parse_custom_id(id) {
            ShellMenuOutcome::Custom(action)
        } else if id > SHELL_CMD_LAST {
            ShellMenuOutcome::Invoked("invoked".to_string())
        } else {
            let verb = invoke_classic(owner, &cm, dir.as_deref(), id - 1, cursor)?;
            ShellMenuOutcome::Invoked(verb)
        };
        // Close out COM objects before the owner window / OLE teardown.
        drop(cm);
        menu_guard.0 = None;
        drop(owner_guard);
        Ok(outcome)
    }

    pub(super) fn shell_execute(path: &Path, operation: Option<&str>) -> bool {
        let file = wide(&path.to_string_lossy());
        let op = operation.map(wide);
        // SAFETY: PCWSTR arguments are NUL-terminated and alive for the call.
        let result = unsafe {
            ShellExecuteW(
                None,
                op.as_ref().map_or(PCWSTR::null(), |w| PCWSTR(w.as_ptr())),
                PCWSTR(file.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        result.0 as usize > 32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_ids_round_trip() {
        for action in [
            ShellCustomAction::OpenInViewer,
            ShellCustomAction::SetGalleryFolder,
            ShellCustomAction::OpenInExplorer,
            ShellCustomAction::CopyPath,
        ] {
            assert!(action.id() > 0x7FFF);
            assert_eq!(parse_custom_id(action.id()), Some(action));
            assert!(!action.label_key().is_empty());
        }
        assert_eq!(parse_custom_id(0), None);
        assert_eq!(parse_custom_id(1), None);
        assert_eq!(parse_custom_id(0x7FFF), None);
        assert_eq!(parse_custom_id(CUSTOM_ID_BASE + 99), None);
    }

    #[test]
    fn action_lists_depend_on_kind() {
        let dir = std::env::temp_dir();
        let dir_actions = custom_actions_for(&dir, false);
        assert!(!dir_actions.contains(&ShellCustomAction::OpenInViewer));
        assert!(dir_actions.contains(&ShellCustomAction::SetGalleryFolder));
        assert!(dir_actions.contains(&ShellCustomAction::OpenInExplorer));
        assert!(dir_actions.contains(&ShellCustomAction::CopyPath));

        // A nonexistent .png path is classified as an image by name (no disk IO needed).
        let image = Path::new(r"C:\no-such-dir-siv\photo.png");
        let image_actions = custom_actions_for(image, false);
        assert_eq!(image_actions[0], ShellCustomAction::OpenInViewer);
        assert!(image_actions.contains(&ShellCustomAction::SetGalleryFolder));
        let background = custom_actions_for(image, true);
        assert!(!background.contains(&ShellCustomAction::OpenInViewer));
        assert!(background.contains(&ShellCustomAction::SetGalleryFolder));

        let other = Path::new(r"C:\no-such-dir-siv\notes.txt");
        let other_actions = custom_actions_for(other, false);
        assert!(!other_actions.contains(&ShellCustomAction::OpenInViewer));
        assert!(!other_actions.contains(&ShellCustomAction::SetGalleryFolder));
        assert!(other_actions.contains(&ShellCustomAction::OpenInExplorer));
    }
}
