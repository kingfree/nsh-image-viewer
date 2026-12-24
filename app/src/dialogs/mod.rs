// SPDX-License-Identifier: GPL-3.0-only
//! Upstream dialogs as `siv_ui` modal dialogs, wired to the app state.
//!
//! Mounted from the root view inside `when(dialog == Some(..), ..)` so
//! closing a dialog removes it from the tree (Escape, backdrop press and the
//! close button all call `on_close`, which clears the signal). This module
//! owns the simple dialogs (Goto, EXIF, XMP, pixel region) and the generic
//! confirm/alert; file copy/cut, wallpaper and file associations live in
//! their own files.

pub mod copy_cut;
pub mod file_assoc;
pub mod wallpaper;

use std::path::{Path, PathBuf};

use nsh_core::element::{blocking, set_clipboard_text, spawn};
use nsh_core::prelude::*;
use siv_extras::metadata::{self, MetadataError, TagRow};
use siv_ui::prelude::*;
use siv_ui::theme::tokens;

use crate::i18n::tr;
use crate::state::AppState;

/// Upstream labels with a leading emoji glyph, stripped for the design
/// system's plain-glyph rule ("ℹ EXIF Information" -> "EXIF Information").
fn clean(locale: &Signal<&'static str>, key: &str) -> String {
    crate::context_menu::plain_label(&tr(locale, key))
}

/// The non-alert modal dialog currently open (one at a time).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DialogId {
    Goto,
    Exif,
    Xmp,
    CopyTo,
    CutTo,
    PixelRegion,
    Wallpaper,
    FileAssoc,
}

/// What confirming a generic alert does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AlertAction {
    /// Informational alert only.
    None,
    /// Turn on recursive scanning after the user confirmed it.
    EnableRecursive,
    /// Remove the Windows file associations (worker: siv-extras registry writes).
    RemoveAssociations,
    /// Delete the current image (worker: recycle bin / permanent delete).
    DeleteCurrent { permanent: bool },
}

/// A generic confirm / informational modal, rendered with `modal_dialog` in
/// the alert role so its buttons can carry localized labels.
#[derive(Debug, Clone, PartialEq)]
pub struct AlertState {
    pub title: String,
    pub message: String,
    pub confirm_label: String,
    pub cancel_label: Option<String>,
    pub destructive: bool,
    pub action: AlertAction,
}

/// Pixel-region viewer data. `pixels` is row-major `[r, g, b, a]`; `None`
/// while the pixel inspector backend (siv-extras) has not answered.
#[derive(Debug, Clone, PartialEq)]
pub struct PixelRegionState {
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
    pub pixels: Option<Vec<[u8; 4]>>,
    /// `format_region_summary` of the extracted grid (set with the pixels).
    pub summary: Option<String>,
}

/// Loading state of an off-thread metadata fetch (EXIF / XMP dialogs).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum MetaStatus {
    #[default]
    Idle,
    /// The worker is reading / parsing the file.
    Loading,
    /// Rows arrived (shown in `exif_data` / `xmp_data`).
    Ready,
    /// The file has no metadata of this kind (`NoExifData` / `NoXmpData`).
    Empty,
    /// Read / parse failure; the message is shown in the dialog.
    Error(String),
}

/// One metadata row shown in the EXIF / XMP dialogs (group / label / value).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagView {
    /// Group label: "File" | "EXIF" | "GPS" | "Interop" | "XMP".
    pub group: &'static str,
    /// Raw tag name (e.g. `Exif.Image.Make`, `dc:creator`).
    pub key: String,
    /// Friendly label (`Camera make`, `Creator`).
    pub label: String,
    pub value: String,
}

impl TagView {
    pub fn from_row(row: TagRow) -> Self {
        Self {
            group: row.group.label(),
            key: row.key,
            label: row.label,
            value: row.value,
        }
    }
}

/// XMP data: flattened tag rows plus the raw XML packet.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct XmpData {
    pub rows: Vec<TagView>,
    pub xml: String,
}

/// Goto input validation errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GotoError {
    Empty,
    NotANumber,
    OutOfRange,
}

/// Parses the Goto dialog input (1-based image number) into a 0-based index.
/// Out-of-range numbers are rejected (upstream ignores them silently; the
/// dialog keeps the error visible instead).
pub fn parse_goto(input: &str, total: usize) -> Result<usize, GotoError> {
    let text = input.trim();
    if text.is_empty() {
        return Err(GotoError::Empty);
    }
    let Ok(number) = text.parse::<usize>() else {
        return Err(GotoError::NotANumber);
    };
    if total == 0 || number == 0 || number > total {
        return Err(GotoError::OutOfRange);
    }
    Ok(number - 1)
}

/// The error line shown under the Goto input for `error`.
pub fn goto_error_text(locale: &Signal<&'static str>, error: GotoError, total: usize) -> String {
    let _ = locale.get();
    match error {
        GotoError::Empty => rust_i18n::t!("goto.err.empty").into_owned(),
        GotoError::NotANumber => rust_i18n::t!("goto.err.invalid").into_owned(),
        GotoError::OutOfRange => rust_i18n::t!("goto.err.out_of_range", total = total).into_owned(),
    }
}

impl AppState {
    /// Opens a modal dialog, dismissing any other dialog or alert.
    pub fn open_dialog(&self, id: DialogId) {
        self.alert.set(None);
        self.dialog.set(Some(id));
    }

    /// Closes the current modal dialog.
    pub fn close_dialog(&self) {
        if self.dialog.get_untracked().is_some() {
            self.dialog.set(None);
        }
    }

    /// Toggles a modal dialog (hotkeys open it, a second press closes it).
    pub fn toggle_dialog(&self, id: DialogId) {
        if self.dialog.get_untracked() == Some(id) {
            self.close_dialog();
        } else {
            self.open_dialog(id);
        }
    }

    /// Shows a confirm / alert modal, dismissing any open dialog.
    pub fn show_alert(&self, alert: AlertState) {
        self.dialog.set(None);
        self.alert.set(Some(alert));
    }

    /// Dismisses the alert without running its action.
    pub fn close_alert(&self) {
        if self.alert.get_untracked().is_some() {
            self.alert.set(None);
        }
    }

    /// Opens the Goto dialog with a fresh input and no error.
    pub fn open_goto_dialog(&self) {
        self.goto_input.set(String::new());
        self.goto_error.set(None);
        self.open_dialog(DialogId::Goto);
    }

    /// Validates the Goto input and jumps to the image; keeps the dialog open
    /// with an error line when the input is invalid.
    pub fn submit_goto(&self) {
        let total = self.total.get_untracked();
        match parse_goto(&self.goto_input.get_untracked(), total) {
            Ok(index) => {
                self.send_command(siv_viewer::ViewerCommand::Goto(index));
                self.close_dialog();
                let _ = self.locale.get();
                self.note(
                    rust_i18n::t!("goto.success", position = index + 1).into_owned(),
                );
            }
            Err(error) => {
                self.goto_error
                    .set(Some(goto_error_text(&self.locale, error, total)));
            }
        }
    }

    /// Runs the pending alert's action (the confirm button was pressed).
    pub fn confirm_alert(&self) {
        let Some(alert) = self.alert.get_untracked() else {
            return;
        };
        self.alert.set(None);
        match alert.action {
            AlertAction::None => {}
            AlertAction::EnableRecursive => self.set_recursive(true),
            AlertAction::RemoveAssociations => self.remove_associations(),
            AlertAction::DeleteCurrent { permanent } => self.delete_current(permanent),
        }
    }

    /// Opens the EXIF dialog and reads the tags on a worker thread
    /// (`siv_extras::metadata::read_exif_rows`); stale answers are dropped when
    /// the dialog closed or the current image changed meanwhile.
    pub fn open_exif_dialog(&self) {
        self.exif_data.set(None);
        self.exif_status.set(MetaStatus::Idle);
        self.open_dialog(DialogId::Exif);
        let Some(path) = self.file_path.get_untracked().map(PathBuf::from) else {
            self.exif_status.set(MetaStatus::Empty);
            return;
        };
        self.exif_status.set(MetaStatus::Loading);
        let state = self.clone();
        let expected = path.clone();
        spawn(async move {
            let result = blocking(move || metadata::read_exif_rows(&path)).await;
            if state.dialog.get_untracked() != Some(DialogId::Exif)
                || state.file_path.get_untracked().as_deref() != Some(expected.to_string_lossy().as_ref())
            {
                return;
            }
            match result {
                Ok(Ok(rows)) if !rows.is_empty() => {
                    state.exif_data.set(Some(rows.into_iter().map(TagView::from_row).collect()));
                    state.exif_status.set(MetaStatus::Ready);
                }
                Ok(Ok(_)) | Ok(Err(MetadataError::NoExifData)) => {
                    state.exif_data.set(None);
                    state.exif_status.set(MetaStatus::Empty);
                }
                Ok(Err(err)) => {
                    state.exif_data.set(None);
                    state.exif_status.set(MetaStatus::Error(err.to_string()));
                }
                Err(err) => {
                    state.exif_data.set(None);
                    state.exif_status.set(MetaStatus::Error(format!("metadata worker failed: {err}")));
                }
            }
        });
    }

    /// Opens the XMP dialog and reads the packet + rows on a worker thread
    /// (`siv_extras::metadata::read_xmp`).
    pub fn open_xmp_dialog(&self) {
        self.xmp_data.set(None);
        self.xmp_status.set(MetaStatus::Idle);
        self.open_dialog(DialogId::Xmp);
        let Some(path) = self.file_path.get_untracked().map(PathBuf::from) else {
            self.xmp_status.set(MetaStatus::Empty);
            return;
        };
        self.xmp_status.set(MetaStatus::Loading);
        let state = self.clone();
        let expected = path.clone();
        spawn(async move {
            let result = blocking(move || metadata::read_xmp(&path)).await;
            if state.dialog.get_untracked() != Some(DialogId::Xmp)
                || state.file_path.get_untracked().as_deref() != Some(expected.to_string_lossy().as_ref())
            {
                return;
            }
            match result {
                Ok(Ok(meta)) => {
                    let rows: Vec<TagView> = meta.rows.into_iter().map(TagView::from_row).collect();
                    if rows.is_empty() && meta.xml.trim().is_empty() {
                        state.xmp_data.set(None);
                        state.xmp_status.set(MetaStatus::Empty);
                    } else {
                        state.xmp_data.set(Some(XmpData { rows, xml: meta.xml }));
                        state.xmp_status.set(MetaStatus::Ready);
                    }
                }
                Ok(Err(MetadataError::NoXmpData)) => {
                    state.xmp_data.set(None);
                    state.xmp_status.set(MetaStatus::Empty);
                }
                Ok(Err(err)) => {
                    state.xmp_data.set(None);
                    state.xmp_status.set(MetaStatus::Error(err.to_string()));
                }
                Err(err) => {
                    state.xmp_data.set(None);
                    state.xmp_status.set(MetaStatus::Error(format!("metadata worker failed: {err}")));
                }
            }
        });
    }
}

/// Whether the active dialog still shows `path` (guards stale workers).
pub(crate) fn dialog_shows_path(state: &AppState, dialog: DialogId, path: &Path) -> bool {
    state.dialog.get_untracked() == Some(dialog)
        && state.file_path.get_untracked().as_deref() == Some(path.to_string_lossy().as_ref())
}

/// A fixed-height scroll region for modal bodies. `siv_ui::scroll_area` is
/// `flex: 1` (flex-basis 0), which collapses to zero height inside an
/// auto-height dialog body; a sized, non-growing wrapper gives the scroll
/// view a bounded height to fill.
pub(crate) fn scroll_box(height: f32, content: impl IntoElement + 'static) -> impl IntoElement + 'static {
    view()
        .flex_col()
        .flex_none()
        .h(px(height))
        .child(scroll_area().child(content))
}

/// All modal dialogs and the alert, each mounted while its signal matches.
pub fn mount_dialogs(state: AppState) -> impl IntoElement + 'static {
    macro_rules! dlg {
        ($id:expr, $builder:expr) => {{
            let cond = state.clone();
            let inner = state.clone();
            when(
                move || cond.dialog.get() == Some($id),
                move || ($builder)(inner.clone()),
            )
        }};
    }
    let alert_cond = state.clone();
    let alert_state = state.clone();
    view()
        .child(dlg!(DialogId::Goto, goto_dialog))
        .child(dlg!(DialogId::Exif, exif_dialog))
        .child(dlg!(DialogId::Xmp, xmp_dialog))
        .child(dlg!(DialogId::PixelRegion, pixel_region_dialog))
        .child(dlg!(DialogId::CopyTo, |s: AppState| copy_cut::copy_cut_dialog(s, false)))
        .child(dlg!(DialogId::CutTo, |s: AppState| copy_cut::copy_cut_dialog(s, true)))
        .child(dlg!(DialogId::Wallpaper, wallpaper::wallpaper_dialog))
        .child(dlg!(DialogId::FileAssoc, file_assoc::file_assoc_dialog))
        .child(when(
            move || alert_cond.alert.get().is_some(),
            move || alert_modal(alert_state.clone()),
        ))
}

/// The generic confirm / informational modal (alert role).
fn alert_modal(state: AppState) -> impl IntoElement + 'static {
    let s_title = state.clone();
    let s_message = state.clone();
    let s_cancel = state.clone();
    let s_confirm = state.clone();
    let s_button = state.clone();
    let s_close = state.clone();
    let s_footer = state.clone();
    let has_cancel = move || s_footer.alert.get().is_some_and(|a| a.cancel_label.is_some());

    modal_dialog()
        .alert(true)
        .width(420.0)
        .title(move || s_title.alert.get().map(|a| a.title).unwrap_or_default())
        .on_close(move || s_close.close_alert())
        .footer(
            view()
                .flex_row()
                .items_center()
                .justify_end()
                .gap_2()
                .child(when(has_cancel, move || {
                    let s_label = s_cancel.clone();
                    let s_press = s_cancel.clone();
                    button(
                        move || s_label.alert.get().and_then(|a| a.cancel_label).unwrap_or_default(),
                        ButtonVariant::Secondary,
                        ControlSize::Medium,
                        move || s_press.close_alert(),
                    )
                }))
                .child(button(
                    move || s_button.alert.get().map(|a| a.confirm_label).unwrap_or_default(),
                    ButtonVariant::Primary,
                    ControlSize::Medium,
                    move || s_confirm.confirm_alert(),
                )),
        )
        .child(
            text(move || s_message.alert.get().map(|a| a.message).unwrap_or_default())
                .text_sm()
                .text_color(move || tokens().foreground),
        )
}

/// The Goto dialog: numeric image number -> `ViewerCommand::Goto`.
fn goto_dialog(state: AppState) -> impl IntoElement + 'static {
    let s_title = state.clone();
    let s_desc = state.clone();
    let s_close = state.clone();
    let s_cancel = state.clone();
    let s_go = state.clone();
    let s_input = state.clone();
    let s_input_enter = state.clone();
    let s_placeholder = state.clone();
    let s_err_cond = state.clone();
    let s_err = state.clone();

    modal_dialog()
        .title(move || tr(&s_title.locale, "goto.title"))
        .description(move || {
            let _ = s_desc.locale.get();
            Some(SharedString::from(
                rust_i18n::t!("goto.hint", total = s_desc.total.get()).into_owned(),
            ))
        })
        .width(360.0)
        .on_close(move || s_close.close_dialog())
        .footer(
            view()
                .flex_row()
                .items_center()
                .justify_end()
                .gap_2()
                .child(button(
                    move || tr(&s_cancel.locale, "btn.cancel"),
                    ButtonVariant::Secondary,
                    ControlSize::Medium,
                    move || s_cancel.close_dialog(),
                ))
                .child(button(
                    move || tr(&s_go.locale, "btn.go"),
                    ButtonVariant::Primary,
                    ControlSize::Medium,
                    {
                        let s_press = s_go.clone();
                        move || s_press.submit_goto()
                    },
                )),
        )
        .child(
            view()
                .flex_col()
                .gap_2()
                .child(
                    text_input(
                        move || s_input.goto_input.get(),
                        move || {
                            let p = s_placeholder.position.get();
                            if p == 0 { String::new() } else { p.to_string() }
                        },
                        ControlSize::Medium,
                        move |v| s_input.set_goto_input(v),
                    )
                    .auto_focus(true)
                    .on_submit(move |_text: &str| s_input_enter.submit_goto()),
                )
                .child(when(
                    move || s_err_cond.goto_error.get().is_some(),
                    move || {
                        let s_inner = s_err.clone();
                        error_text(move || s_inner.goto_error.get().unwrap_or_default())
                    },
                )),
        )
}

/// Writes the Goto input and clears any previous error line.
impl AppState {
    fn set_goto_input(&self, value: &str) {
        if self.goto_input.get_untracked() != value {
            self.goto_input.set(value.to_owned());
        }
        if self.goto_error.get_untracked().is_some() {
            self.goto_error.set(None);
        }
    }
}

/// The EXIF viewer: loading / empty / error states and scrollable tag rows
/// (group, label, value) read off-thread by `siv_extras::metadata`. Clicking a
/// value copies it to the clipboard.
fn exif_dialog(state: AppState) -> impl IntoElement + 'static {
    let s_title = state.clone();
    let s_desc = state.clone();
    let s_close = state.clone();
    let s_btn_cancel = state.clone();
    let s_btn_copy = state.clone();
    let s_copy = state.clone();
    let s_ready = state.clone();
    let s_rows = state.clone();
    let s_loading = state.clone();
    let s_empty = state.clone();
    let s_error = state.clone();
    let s_hint = state;

    modal_dialog()
        .title(move || clean(&s_title.locale, "exif.title"))
        .description(move || s_desc.file_name.get().map(SharedString::from))
        .width(560.0)
        .on_close(move || s_close.close_dialog())
        .footer(
            view()
                .flex_row()
                .items_center()
                .justify_end()
                .gap_2()
                .child(button(
                    move || clean(&s_btn_copy.locale, "exif.copy"),
                    ButtonVariant::Secondary,
                    ControlSize::Medium,
                    {
                        let s_press = s_copy.clone();
                        move || s_press.copy_exif()
                    },
                )
                .disabled(move || s_copy.exif_data.get().is_none()))
                .child(button(
                    move || tr(&s_btn_cancel.locale, "btn.close"),
                    ButtonVariant::Primary,
                    ControlSize::Medium,
                    move || s_btn_cancel.close_dialog(),
                )),
        )
        .child(
            view()
                .flex_col()
                .gap_2()
                .child(when(
                    move || s_ready.exif_status.get() == MetaStatus::Ready,
                    move || {
                        let s = s_rows.clone();
                        let rows = s.exif_data.get_untracked().unwrap_or_default();
                        scroll_box(
                            260.0,
                            view().flex_col().gap_1().children(rows.into_iter().map(|row| {
                                tag_row(row, s.clone())
                            })),
                        )
                    },
                ))
                .child(when(
                    move || s_loading.exif_status.get() == MetaStatus::Loading,
                    move || {
                        let s = s_loading.clone();
                        meta_placeholder(
                            move || clean(&s.locale, "exif.loading"),
                            move || s.file_name.get().unwrap_or_default(),
                        )
                    },
                ))
                .child(when(
                    move || matches!(s_empty.exif_status.get(), MetaStatus::Empty | MetaStatus::Idle),
                    move || {
                        let s = s_empty.clone();
                        meta_placeholder(
                            move || clean(&s.locale, "exif.no_data"),
                            move || tr(&s.locale, "meta.format_hint"),
                        )
                    },
                ))
                .child(when(
                    move || matches!(s_error.exif_status.get(), MetaStatus::Error(_)),
                    move || {
                        let s = s_error.clone();
                        meta_error_placeholder(move || {
                            let _ = s.locale.get();
                            match s.exif_status.get() {
                                MetaStatus::Error(message) => message,
                                _ => String::new(),
                            }
                        })
                    },
                ))
                .child(caption(move || tr(&s_hint.locale, "meta.click_copy_hint"))),
        )
}

/// The XMP viewer: tag rows plus the raw XML packet (off-thread read).
fn xmp_dialog(state: AppState) -> impl IntoElement + 'static {
    let s_title = state.clone();
    let s_desc = state.clone();
    let s_close = state.clone();
    let s_btn_close = state.clone();
    let s_btn_text = state.clone();
    let s_copy_text = state.clone();
    let s_copy_xml = state.clone();
    let s_ready = state.clone();
    let s_rows = state.clone();
    let s_xml = state.clone();
    let s_loading = state.clone();
    let s_empty = state.clone();
    let s_error = state.clone();
    let s_hint = state;

    modal_dialog()
        .title(move || clean(&s_title.locale, "xmp.title"))
        .description(move || s_desc.file_name.get().map(SharedString::from))
        .width(560.0)
        .on_close(move || s_close.close_dialog())
        .footer(
            view()
                .flex_row()
                .items_center()
                .justify_end()
                .gap_2()
                .child(button(
                    move || clean(&s_btn_text.locale, "xmp.copy_text"),
                    ButtonVariant::Secondary,
                    ControlSize::Medium,
                    {
                        let s_press = s_copy_text.clone();
                        move || s_press.copy_xmp(false)
                    },
                )
                .disabled(move || s_copy_text.xmp_status.get() != MetaStatus::Ready))
                .child(button(
                    move || clean(&s_btn_close.locale, "xmp.copy_xml"),
                    ButtonVariant::Secondary,
                    ControlSize::Medium,
                    {
                        let s_press = s_copy_xml.clone();
                        move || s_press.copy_xmp(true)
                    },
                )
                .disabled(move || s_copy_xml.xmp_status.get() != MetaStatus::Ready))
                .child(button(
                    move || tr(&s_btn_close.locale, "btn.close"),
                    ButtonVariant::Primary,
                    ControlSize::Medium,
                    move || s_btn_close.close_dialog(),
                )),
        )
        .child(
            view()
                .flex_col()
                .gap_2()
                .child(when(
                    move || s_ready.xmp_status.get() == MetaStatus::Ready,
                    move || {
                        let s = s_rows.clone();
                        let rows = s.xmp_data.get_untracked().map(|d| d.rows).unwrap_or_default();
                        scroll_box(
                            220.0,
                            view().flex_col().gap_1().children(rows.into_iter().map(|row| {
                                tag_row(row, s.clone())
                            })),
                        )
                    },
                ))
                .child(when(
                    move || s_ready.xmp_status.get() == MetaStatus::Ready,
                    move || {
                        let s = s_xml.clone();
                        scroll_box(
                            120.0,
                            view().p_2().child(
                                text(move || s.xmp_data.get().map(|d| d.xml).unwrap_or_default())
                                    .text_xs()
                                    .text_color(move || tokens().muted_foreground),
                            ),
                        )
                    },
                ))
                .child(when(
                    move || s_loading.xmp_status.get() == MetaStatus::Loading,
                    move || {
                        let s = s_loading.clone();
                        meta_placeholder(
                            move || clean(&s.locale, "xmp.loading"),
                            move || s.file_name.get().unwrap_or_default(),
                        )
                    },
                ))
                .child(when(
                    move || matches!(s_empty.xmp_status.get(), MetaStatus::Empty | MetaStatus::Idle),
                    move || {
                        let s = s_empty.clone();
                        meta_placeholder(
                            move || clean(&s.locale, "xmp.no_data"),
                            move || tr(&s.locale, "meta.format_hint"),
                        )
                    },
                ))
                .child(when(
                    move || matches!(s_error.xmp_status.get(), MetaStatus::Error(_)),
                    move || {
                        let s = s_error.clone();
                        meta_error_placeholder(move || {
                            let _ = s.locale.get();
                            match s.xmp_status.get() {
                                MetaStatus::Error(message) => message,
                                _ => String::new(),
                            }
                        })
                    },
                ))
                .child(caption(move || tr(&s_hint.locale, "meta.click_copy_hint"))),
        )
}

/// One metadata row: group tag, friendly label, and the value as a ghost
/// button that copies the value to the clipboard on click.
fn tag_row(tag: TagView, state: AppState) -> impl IntoElement + 'static {
    let value_for_copy = tag.value.clone();
    let label_for_tip = tag.label.clone();
    let s_copy = state.clone();
    view()
        .flex_row()
        .items_center()
        .gap_2()
        .min_h(px(24.0))
        .child(
            caption(tag.group)
                .w(px(48.0))
                .flex_shrink_0(),
        )
        .child(
            caption(tag.label)
                .w(px(150.0))
                .flex_shrink_0()
                .truncate(),
        )
        .child(
            button(
                SharedString::from(tag.value),
                ButtonVariant::Ghost,
                ControlSize::Small,
                move || {
                    let _ = set_clipboard_text(value_for_copy.clone());
                    s_copy.note(format!("Copied {}: {}", label_for_tip, value_for_copy));
                },
            )
            .flex_1()
            .min_w(px(0.0)),
        )
}

fn meta_placeholder(
    title: impl Fn() -> String + 'static,
    detail: impl Fn() -> String + 'static,
) -> impl IntoElement + 'static {
    view()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_2()
        .py_6()
        .px_4()
        .rounded(px(tokens().radius))
        .bg(move || tokens().muted)
        .child(label(title).text_color(move || tokens().muted_foreground))
        .child(caption(detail))
}

/// Error state of a metadata read: message in the danger colour on the muted
/// placeholder surface.
fn meta_error_placeholder(message: impl Fn() -> String + 'static) -> impl IntoElement + 'static {
    view()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_2()
        .py_6()
        .px_4()
        .rounded(px(tokens().radius))
        .bg(move || tokens().muted)
        .child(error_text(message))
}

/// Copies the metadata tag lines to the clipboard ("Label: value" per line).
pub fn format_tag_lines(rows: &[TagView]) -> String {
    rows.iter()
        .map(|row| format!("{}: {}", row.label, row.value))
        .collect::<Vec<_>>()
        .join("\n")
}

impl AppState {
    fn copy_exif(&self) {
        let Some(data) = self.exif_data.get_untracked() else {
            return;
        };
        let _ = set_clipboard_text(format_tag_lines(&data));
        self.note("EXIF copied to clipboard");
    }

    fn copy_xmp(&self, xml: bool) {
        let Some(data) = self.xmp_data.get_untracked() else {
            return;
        };
        let payload = if xml {
            data.xml.clone()
        } else {
            format_tag_lines(&data.rows)
        };
        let _ = set_clipboard_text(payload);
        self.note(if xml { "XMP XML copied to clipboard" } else { "XMP text copied to clipboard" });
    }
}

/// The pixel-region dialog: the extracted grid (swatch per pixel with its
/// RRGGBBAA hex), summary line and copy-text button; the loading placeholder
/// shows while the worker extracts the region.
fn pixel_region_dialog(state: AppState) -> impl IntoElement + 'static {
    let s_title = state.clone();
    let s_close = state.clone();
    let s_ok = state.clone();
    let s_copy = state.clone();
    let s_copy_press = state.clone();
    let s_note = state.clone();
    let s_summary = state.clone();
    let s_warn = state.clone();
    let s_grid_cond = state.clone();
    let s_grid = state.clone();
    let s_placeholder = state.clone();

    modal_dialog()
        .title(move || {
            let _ = s_title.locale.get();
            let r = s_title.pixel_region.get().unwrap_or(PixelRegionState {
                x0: 0,
                y0: 0,
                x1: 0,
                y1: 0,
                pixels: None,
                summary: None,
            });
            rust_i18n::t!(
                "pixel_inspector.title",
                x0 = r.x0.to_string(),
                x1 = r.x1.saturating_sub(1).to_string(),
                y0 = r.y0.to_string(),
                y1 = r.y1.saturating_sub(1).to_string()
            )
            .into_owned()
        })
        .width(640.0)
        .on_close(move || s_close.close_dialog())
        .footer(
            view()
                .flex_row()
                .items_center()
                .justify_end()
                .gap_2()
                .child(button(
                    move || tr(&s_copy.locale, "pixel_inspector.copy_text"),
                    ButtonVariant::Secondary,
                    ControlSize::Medium,
                    move || {
                        if let Some(text) = s_copy_press.pixel_region_text() {
                            let _ = set_clipboard_text(text);
                            s_copy_press.note("Pixel region copied to clipboard");
                        }
                    },
                )
                .disabled(move || s_copy.pixel_region.get().is_none_or(|r| r.pixels.is_none())))
                .child(button(
                    move || tr(&s_ok.locale, "btn.ok"),
                    ButtonVariant::Primary,
                    ControlSize::Medium,
                    move || s_ok.close_dialog(),
                )),
        )
        .child(
            view()
                .flex_col()
                .gap_2()
                .child(when(
                    move || s_summary.pixel_region.get().is_some_and(|r| r.summary.is_some()),
                    move || {
                        let s = s_summary.clone();
                        label(move || {
                            s.pixel_region
                                .get()
                                .and_then(|r| r.summary)
                                .unwrap_or_default()
                        })
                        .text_sm()
                    },
                ))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(caption(move || tr(&s_note.locale, "pixel_inspector.format_note")))
                        .child(when({
                            let s_large = s_warn.clone();
                            move || s_large.region_is_large()
                        }, move || {
                            let s = s_warn.clone();
                            error_text(move || {
                                let _ = s.locale.get();
                                let r = s.pixel_region.get();
                                let (w, h) = r
                                    .map(|r| (r.x1.saturating_sub(r.x0), r.y1.saturating_sub(r.y0)))
                                    .unwrap_or((0, 0));
                                rust_i18n::t!(
                                    "pixel_inspector.region_size_warning",
                                    w = w.to_string(),
                                    h = h.to_string()
                                )
                                .into_owned()
                            })
                        })),
                )
                .child(when(
                    move || s_grid_cond.pixel_region.get().is_some_and(|r| r.pixels.is_some()),
                    move || pixel_grid(s_grid.clone()),
                ))
                .child(when(
                    move || s_placeholder.pixel_region.get().is_none_or(|r| r.pixels.is_none()),
                    move || {
                        let s = s_placeholder.clone();
                        view()
                            .flex_col()
                            .items_center()
                            .justify_center()
                            .gap_2()
                            .py_6()
                            .child(label(move || clean(&s.locale, "pixel_inspector.loading")))
                            .child(caption(move || tr(&s.locale, "pixel_inspector.extract_hint")))
                    },
                )),
        )
}

impl AppState {
    fn region_is_large(&self) -> bool {
        self.pixel_region.get().is_some_and(|r| {
            let w = r.x1.saturating_sub(r.x0);
            let h = r.y1.saturating_sub(r.y0);
            w >= 64 || h >= 64
        })
    }
}

/// The pixel grid: header row of X coordinates, then one row per Y with
/// `RRGGBBAA` swatches (raw pixel colours are data, not theme tokens).
fn pixel_grid(state: AppState) -> impl IntoElement + 'static {
    let s = state.clone();
    let region = s.pixel_region.get_untracked().unwrap_or(PixelRegionState {
        x0: 0,
        y0: 0,
        x1: 0,
        y1: 0,
        pixels: None,
        summary: None,
    });
    let pixels = region.pixels.unwrap_or_default();
    let w = region.x1.saturating_sub(region.x0) as usize;
    let h = region.y1.saturating_sub(region.y0) as usize;
    if w == 0 || h == 0 || pixels.is_empty() {
        return view()
            .py_6()
            .flex_col()
            .items_center()
            .child(caption(tr(&s.locale, "pixel_inspector.region_empty")));
    }
    let mut grid = view().flex_col().gap_1();
    let mut header = view().flex_row().gap_1().child(caption("Y\\X").w(px(40.0)));
    for x in region.x0..region.x1 {
        header = header.child(caption(x.to_string()).w(px(72.0)).flex_shrink_0());
    }
    grid = grid.child(header);
    for row in 0..h {
        let mut line = view().flex_row().gap_1().child(caption((region.y0 + row as u32).to_string()).w(px(40.0)));
        for col in 0..w {
            let Some([r, g, b, a]) = pixels.get(row * w + col).copied() else {
                continue;
            };
            let foreground = if relative_luminance(r, g, b) > 0.13 {
                tokens().background
            } else {
                tokens().foreground
            };
            let fg = if relative_luminance(r, g, b) > 0.13 { rgb(0x000000) } else { rgb(0xffffff) };
            let _ = foreground;
            line = line.child(
                view()
                    .w(px(72.0))
                    .h(px(22.0))
                    .flex_shrink_0()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .rounded(px(tokens().radius_sm))
                    .bg(rgb(((r as u32) << 16) | ((g as u32) << 8) | b as u32))
                    .child(
                        text(format!("{r:02X}{g:02X}{b:02X}{a:02X}"))
                            .text_xs()
                            .text_color(fg),
                    ),
            );
        }
        grid = grid.child(line);
    }
    view().child(scroll_box(360.0, grid))
}

/// Relative sRGB luminance used to pick black or white text on a swatch.
pub fn relative_luminance(r: u8, g: u8, b: u8) -> f32 {
    let lin = |c: u8| (c as f32 / 255.0).powf(2.2);
    0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goto_accepts_one_based_numbers_in_range() {
        assert_eq!(parse_goto("1", 10), Ok(0));
        assert_eq!(parse_goto(" 10 ", 10), Ok(9));
        assert_eq!(parse_goto("5", 10), Ok(4));
    }

    #[test]
    fn goto_rejects_empty_non_numeric_and_out_of_range() {
        assert_eq!(parse_goto("", 10), Err(GotoError::Empty));
        assert_eq!(parse_goto("   ", 10), Err(GotoError::Empty));
        assert_eq!(parse_goto("abc", 10), Err(GotoError::NotANumber));
        assert_eq!(parse_goto("3.5", 10), Err(GotoError::NotANumber));
        assert_eq!(parse_goto("-1", 10), Err(GotoError::NotANumber));
        assert_eq!(parse_goto("0", 10), Err(GotoError::OutOfRange));
        assert_eq!(parse_goto("11", 10), Err(GotoError::OutOfRange));
        assert_eq!(parse_goto("1", 0), Err(GotoError::OutOfRange));
    }

    #[test]
    fn tag_lines_are_key_value_pairs() {
        let view = |label: &str, value: &str| TagView {
            group: "EXIF",
            key: label.into(),
            label: label.into(),
            value: value.into(),
        };
        let lines = format_tag_lines(&[view("Camera", "X100"), view("ISO", "400")]);
        assert_eq!(lines, "Camera: X100\nISO: 400");
    }

    #[test]
    fn tag_view_keeps_group_label_and_value() {
        let row = TagRow {
            group: siv_extras::metadata::TagGroup::Exif,
            key: "Exif.Image.Make".into(),
            label: "Camera make".into(),
            value: "Fujifilm".into(),
        };
        let view = TagView::from_row(row);
        assert_eq!(view.group, "EXIF");
        assert_eq!(view.key, "Exif.Image.Make");
        assert_eq!(view.label, "Camera make");
        assert_eq!(view.value, "Fujifilm");
    }

    #[test]
    fn luminance_picks_contrast_for_black_and_white() {
        assert!(relative_luminance(255, 255, 255) > 0.13);
        assert!(relative_luminance(0, 0, 0) < 0.13);
    }
}