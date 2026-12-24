// SPDX-License-Identifier: GPL-3.0-only
//! Modal dialog and alert dialog: a native modal layer (nsh_base::dialog:
//! own window layer above everything, focus trap, Escape and backdrop press)
//! with the viewer's dim scrim, surface, title row, close button, body and
//! footer actions. Mount the dialog inside the app's when(open, ..) so
//! leaving it out dismisses it, exactly like nsh_base::dialog.

use std::rc::Rc;

use nsh_base::dialog as base_dialog;
use nsh_core::prelude::*;

use crate::button::{ButtonVariant, button, icon_button};
use crate::motion;
use crate::theme::tokens;

/// Events of [modal_dialog].
#[derive(Debug, Clone, PartialEq, Event)]
pub enum DialogEvent {
    /// Escape, a backdrop press or the close button asked to dismiss it.
    Close,
}

/// Props of [modal_dialog].
#[derive(Clone, PartialEq, Props)]
pub struct DialogProps {
    /// Dialog title, shown in the header and read as the dialog's name.
    pub title: Prop<SharedString>,
    /// Optional supporting line under the title (also read as the
    /// accessibility description).
    #[prop(default)]
    pub description: Prop<Option<SharedString>>,
    /// Panel width in points (default 420). The panel never exceeds 92% of
    /// the window and its body scrolls when content is too tall.
    #[prop(default = 420.0)]
    pub width: Prop<f32>,
    /// Present as an alert dialog (role alertdialog): for confirmations.
    #[prop(default)]
    pub alert: Prop<bool>,
    /// Footer actions, laid out end-aligned in a footer band.
    #[prop(default)]
    pub footer: Prop<Option<Slot>>,
    /// Body content.
    pub children: Prop<Children>,
}

/// A modal dialog panel. Rises into place and fades in over SLOW with
/// ease-out; reduced motion lands it in place at once. Close button, Escape
/// and backdrop press all emit [DialogEvent::Close] (.on_close(..)).
#[component]
pub fn ModalDialog(props: DialogProps, cx: Scope<DialogEvent>) -> impl IntoElement {
    let title = props.title;
    let description = props.description;
    let width = props.width;
    let alert = props.alert;
    let is_alert = alert.get_untracked();
    let role = if is_alert {
        AccessibilityRole::AlertDialog
    } else {
        AccessibilityRole::Dialog
    };
    let close_label = "Close";
    let cancel = move |_e: &()| cx.emit(DialogEvent::Close);
    let backdrop_close = move || cx.emit(DialogEvent::Close);
    let close_button = {
        let close = move || cx.emit(DialogEvent::Close);
        icon_button(
            "✕",
            close_label,
            ButtonVariant::Ghost,
            crate::ControlSize::Small,
            close,
        )
    };
    let enter = motion().entering(motion::dialog_in());
    let scrim = motion().entering(motion::fade_in(motion::FAST));
    let footer = props.footer;
    let has_footer = move || footer.with(Option::is_some);
    let footer_el = move || {
        footer.place(|f| {
            f.flex_row()
                .items_center()
                .justify_end()
                .gap_2()
                .px_4()
                .py_3()
                .border_t_1()
                .border_color(move || tokens().border)
                .bg(move || tokens().card)
        })
    };
    let description_el = move || {
        let d = description.get().unwrap_or_default();
        text(d)
            .text_sm()
            .text_color(move || tokens().muted_foreground)
    };
    let has_description = move || description.with(Option::is_some);
    let labelled = move || title.get();
    let described = move || description.get();
    base_dialog()
        .label(labelled)
        .accessibility_description(move || described().unwrap_or_default())
        .role(role)
        .on_cancel(cancel)
        .child(
            view()
                .absolute()
                .inset(px(0.0))
                .flex_col()
                .items_center()
                .justify_center()
                .p_4()
                .child(
                    view()
                        .absolute()
                        .inset(px(0.0))
                        .bg(move || tokens().overlay)
                        .bind_motion(&scrim)
                        .on_press(backdrop_close),
                )
                .child(
                    view()
                        .w(px(width.get_untracked()))
                        .max_w(relative(0.92))
                        .max_h(relative(0.94))
                        .flex_col()
                        .rounded(px(tokens().radius_xl))
                        .border_1()
                        .border_color(move || tokens().border)
                        .bg(move || tokens().popover)
                        .shadow_lg()
                        .overflow_hidden()
                        .bind_motion(&enter)
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .px_4()
                                .pt_3()
                                .pb_2()
                                .child(
                                    text(labelled)
                                        .text_lg()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(move || tokens().foreground)
                                        .flex_1()
                                        .min_w(px(0.0)),
                                )
                                .child(close_button),
                        )
                        .child(
                            view()
                                .px_4()
                                .pb_4()
                                .pt_1()
                                .gap_3()
                                .flex_col()
                                .min_h(px(0.0))
                                .overflow_hidden()
                                .child(when(has_description, move || {
                                    view().child(description_el())
                                }))
                                .child(
                                    view()
                                        .flex_col()
                                        .gap_3()
                                        .min_h(px(0.0))
                                        .flex_shrink(1.0)
                                        .overflow_hidden()
                                        .child(props.children),
                                ),
                        )
                        .child(when(has_footer, footer_el)),
                ),
        )
}

/// A confirmation or informational alert dialog: title, body message, and
/// one or two actions. Confirm is destructive-styled when destructive is
/// true, otherwise the primary action. With cancel_label None there is only
/// the confirm button (an informational alert).
#[allow(clippy::too_many_arguments)]
pub fn alert_dialog(
    title: impl IntoReactive<SharedString>,
    description: impl IntoReactive<SharedString>,
    confirm_label: impl IntoReactive<SharedString>,
    cancel_label: Option<&'static str>,
    destructive: bool,
    on_confirm: impl Fn() + 'static,
    on_close: impl Fn() + 'static,
) -> impl IntoElement {
    let title_p = Prop::<SharedString>::from(title.into_reactive());
    let description_p = Prop::<SharedString>::from(description.into_reactive());
    let confirm_p = Prop::<SharedString>::from(confirm_label.into_reactive());
    let on_confirm: Rc<dyn Fn()> = Rc::new(on_confirm);
    let on_close: Rc<dyn Fn()> = Rc::new(on_close);
    let confirm_call = on_confirm.clone();
    let confirm = button(
        move || confirm_p.get(),
        if destructive {
            ButtonVariant::Destructive
        } else {
            ButtonVariant::Primary
        },
        crate::ControlSize::Medium,
        move || confirm_call(),
    );
    let mut footer = view().flex_row().items_center().justify_end().gap_2();
    if let Some(label) = cancel_label {
        let cancel_call = on_close.clone();
        footer = footer.child(button(
            label,
            ButtonVariant::Secondary,
            crate::ControlSize::Medium,
            move || cancel_call(),
        ));
    }
    let footer = footer.child(confirm);
    let dialog_close = {
        let close = on_close.clone();
        move || close()
    };
    modal_dialog()
        .alert(true)
        .width(400.0)
        .title(move || title_p.get())
        .description(move || Some(description_p.get()))
        .on_close(dialog_close)
        .footer(footer)
        .min_h(px(0.0))
        .flex_col()
}
