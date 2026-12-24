// SPDX-License-Identifier: GPL-3.0-only
//! Shared styled primitives: the popup surface, separators, badges, progress,
//! tooltips, the scroll area and the icon glyph helper.

use nsh_base::{
    ScrollbarEntrance, ScrollbarLook, ScrollbarMode, ScrollbarMotion, ScrollbarTheme,
    TooltipElement, progress, set_scrollbar_theme, tooltip,
};
use nsh_core::element::{Style, StyleRefinement};
use nsh_core::prelude::*;

use crate::motion;
use crate::theme::tokens;

/// Builds a Style from the typed style builder (for props that take a
/// resolved Style, such as ScrollbarLook fields).
pub(crate) fn style(f: impl FnOnce(StyleRefinement) -> StyleRefinement) -> Style {
    Style::from(f(StyleRefinement::default()))
}

/// The one popup surface shared by menus, context menus, selects, comboboxes,
/// popovers and tooltips: popover background, hairline border, control
/// radius and a floating shadow. Pass a StyleRefinement; returns the styled one.
pub fn popup_surface(s: StyleRefinement) -> StyleRefinement {
    s.min_w(px(160.0))
        .p_1()
        .rounded(px(tokens().radius))
        .border_1()
        .border_color(move || tokens().border)
        .bg(move || tokens().popover)
        .shadow_lg()
}

/// A line between regions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SeparatorOrientation {
    /// A horizontal rule (one point tall, full width).
    #[default]
    Horizontal,
    /// A vertical rule (one point wide, stretched to the row height).
    Vertical,
}

/// A hairline separator drawn once by the boundary's owner.
pub fn separator(orientation: SeparatorOrientation) -> impl IntoElement {
    match orientation {
        SeparatorOrientation::Horizontal => view()
            .w_full()
            .h(px(1.0))
            .flex_shrink_0()
            .bg(move || tokens().border),
        SeparatorOrientation::Vertical => view()
            .w(px(1.0))
            .min_h(px(16.0))
            .self_stretch()
            .flex_shrink_0()
            .bg(move || tokens().border),
    }
}

/// The meaning of a [badge]. Keep most badges neutral; semantic colours are
/// only for states that carry that meaning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BadgeVariant {
    /// Quiet metadata badge.
    #[default]
    Neutral,
    /// Informational, primary emphasis.
    Primary,
    /// Success state.
    Success,
    /// Warning state.
    Warning,
    /// Destructive state.
    Destructive,
    /// Outlined, no fill.
    Outline,
}

/// Badge size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BadgeSize {
    /// 18 pt tall, text-xs.
    #[default]
    Small,
    /// 22 pt tall, text-xs with more padding.
    Medium,
}

/// A short state, count or classification label. Text stays readable without
/// colour: the label itself carries the meaning.
pub fn badge(
    content: impl IntoReactive<SharedString>,
    variant: BadgeVariant,
    size: BadgeSize,
) -> impl IntoElement {
    let chip = view()
        .flex_row()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .rounded(px(tokens().radius_sm))
        .border_1()
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap();
    let (chip, fg) = match variant {
        BadgeVariant::Neutral => (
            chip.bg(move || tokens().muted)
                .border_color(move || tokens().border)
                .text_color(move || tokens().muted_foreground),
            (),
        ),
        BadgeVariant::Primary => (
            chip.bg(move || tokens().primary)
                .border_color(move || tokens().primary)
                .text_color(move || tokens().primary_foreground),
            (),
        ),
        BadgeVariant::Success => (
            chip.bg(move || tokens().success.opacity(0.16))
                .border_color(move || tokens().success.opacity(0.4))
                .text_color(move || tokens().success),
            (),
        ),
        BadgeVariant::Warning => (
            chip.bg(move || tokens().warning.opacity(0.16))
                .border_color(move || tokens().warning.opacity(0.4))
                .text_color(move || tokens().warning),
            (),
        ),
        BadgeVariant::Destructive => (
            chip.bg(move || tokens().destructive)
                .border_color(move || tokens().destructive)
                .text_color(move || tokens().destructive_foreground),
            (),
        ),
        BadgeVariant::Outline => (
            chip.bg(move || AdaptiveColor::TRANSPARENT)
                .border_color(move || tokens().border)
                .text_color(move || tokens().foreground),
            (),
        ),
    };
    let _ = fg;
    let chip = match size {
        BadgeSize::Small => chip.min_h(px(18.0)).px(px(6.0)).py(px(1.0)),
        BadgeSize::Medium => chip.min_h(px(22.0)).px(px(8.0)).py(px(2.0)),
    };
    chip.child(text(content))
}

/// Which progress bar to draw.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProgressKind {
    /// Known extent: value 0..=100 fills that share of the track.
    #[default]
    Determinate,
    /// Unknown extent: a short moving segment of the track.
    Indeterminate,
}

/// A slim linear progress bar (6 pt track). Pass a reactive percentage for
/// [ProgressKind::Determinate]; the label (if any) is left to the caller.
pub fn progress_bar(
    value: impl IntoReactive<f32>,
    kind: ProgressKind,
    label: Option<SharedString>,
) -> impl IntoElement {
    let mut bar = progress()
        .value(value)
        .indeterminate(kind == ProgressKind::Indeterminate)
        .h(px(6.0))
        .w_full()
        .flex_shrink_0()
        .rounded_full()
        .overflow_hidden()
        .bg(move || tokens().muted)
        .track_style(move |s| {
            s.h(px(6.0))
                .w_full()
                .rounded_full()
                .bg(move || tokens().muted)
                .overflow_hidden()
        })
        .indicator_style(move |s| {
            let s = s
                .h_full()
                .rounded_full()
                .bg(move || tokens().primary)
                .transition_colors()
                .duration(motion::BASE)
                .ease_out();
            match kind {
                ProgressKind::Determinate => s,
                ProgressKind::Indeterminate => s.w(relative(0.35)),
            }
        });
    if let Some(label) = label {
        bar = bar.accessibility_label(label);
    } else {
        bar = bar.accessibility_label("Progress");
    }
    bar
}

/// The viewer's tooltip bubble: shared popup surface, compact padding, text-xs
/// popover-foreground; enters and leaves with the popup motion. Attach it
/// with .tooltip(tip("...")) on any view or control.
pub fn tip(label: impl IntoReactive<SharedString>) -> TooltipElement {
    let label = Prop::<SharedString>::from(label.into_reactive());
    let bubble = tooltip().delay(450.0).offset(px(6.0));
    let bubble = motion::popup(bubble);
    bubble
        .px_2()
        .py_1()
        .rounded(px(tokens().radius_sm))
        .border_1()
        .border_color(move || tokens().border)
        .bg(move || tokens().popover)
        .shadow_md()
        .starting_style(motion::popup_enter)
        .ending_style(motion::popup_exit)
        .child(
            text(move || label.get())
                .text_xs()
                .text_color(move || tokens().popover_foreground),
        )
}

/// The scrollbar look the viewer installs for every scroll view and list
/// (set_builtin_scrollbars through set_scrollbar_theme): a slim rounded
/// thumb that fades in while scrolling and lingers briefly.
pub fn scrollbar_theme() -> ScrollbarTheme {
    let vertical = {
        let mut look = ScrollbarLook::default();
        look.style = style(|s| {
            s.absolute()
                .top_0()
                .bottom_0()
                .right_0()
                .w(px(12.0))
                .p(px(2.0))
        });
        look.thumb_class = Some(SharedString::from(
            "bg-scrollbar hover:bg-scrollbar-hover transition-colors duration-180 ease-out",
        ));
        look.thumb_style = style(|s| s.w_full().h_full().rounded_full());
        look.accessibility_label = Some(SharedString::from("Scroll"));
        look
    };
    let horizontal = {
        let mut look = ScrollbarLook::default();
        look.style = style(|s| {
            s.absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .h(px(12.0))
                .p(px(2.0))
        });
        look.thumb_class = Some(SharedString::from(
            "bg-scrollbar hover:bg-scrollbar-hover transition-colors duration-180 ease-out",
        ));
        look.thumb_style = style(|s| s.w_full().h_full().rounded_full());
        look.accessibility_label = Some(SharedString::from("Scroll"));
        look
    };
    let mut motion_settings = ScrollbarMotion::default();
    motion_settings.idle = 1200.0;
    motion_settings.enter = motion::FAST as f64;
    motion_settings.exit = motion::BASE as f64;
    motion_settings.entrance = ScrollbarEntrance::Fade;
    motion_settings.thumb_hover_entrance = ScrollbarEntrance::Fade;
    let mut theme = ScrollbarTheme::default();
    theme.mode = ScrollbarMode::Scrolling;
    theme.motion = motion_settings;
    theme.min_thumb_length = px(32.0);
    theme.vertical = Some(vertical);
    theme.horizontal = Some(horizontal);
    theme
}

/// Installs the viewer's scrollbar look for every scroll view and list.
/// Call once at startup (after theme::install).
pub fn install_scrollbars() {
    set_scrollbar_theme(Some(scrollbar_theme()));
}

/// A vertical scroll area with the viewer's scrollbar. It fills the space it
/// is given (.flex_1()); put padding and gaps on a child view, not on the
/// scroll view itself.
pub fn scroll_area() -> Scroll {
    scroll().flex_1().min_h(px(0.0)).scrollbar(true)
}

/// A small icon glyph set in the icon tint. The viewer uses one glyph family
/// (plain geometric / media symbols, never emoji) at the text scale.
pub fn icon(glyph: &'static str, size: IconSize) -> Text {
    let text = text(glyph).text_color(move || tokens().icon).select_none();
    match size {
        IconSize::Small => text.text_xs(),
        IconSize::Medium => text.text_base(),
    }
}

/// Icon glyph size: 14 pt (sm) or 16 pt (md).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IconSize {
    /// 14 pt, next to small controls.
    Small,
    /// 16 pt, next to medium controls and in toolbars.
    #[default]
    Medium,
}
