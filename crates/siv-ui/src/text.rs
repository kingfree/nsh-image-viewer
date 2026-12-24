// SPDX-License-Identifier: GPL-3.0-only
//! Typography helpers: the viewer's type roles on NSH's text scale
//! (text-xs 12 / text-sm 14 / text-base 16 / text-lg 18). Feature code uses
//! these instead of setting text sizes, weights and colours by hand.

use nsh_core::element::StyleRefinement;
use nsh_core::prelude::*;

use crate::theme::tokens;

/// Body label: text-sm, foreground.
pub fn label(content: impl IntoReactive<SharedString>) -> Text {
    text(content)
        .text_sm()
        .text_color(move || tokens().foreground)
}

/// Emphasised label: text-sm medium, foreground.
pub fn strong(content: impl IntoReactive<SharedString>) -> Text {
    text(content)
        .text_sm()
        .font_weight(FontWeight::MEDIUM)
        .text_color(move || tokens().foreground)
}

/// Section heading inside a page or panel: text-base semibold, foreground.
pub fn heading(content: impl IntoReactive<SharedString>) -> Text {
    text(content)
        .text_base()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(move || tokens().foreground)
}

/// Dialog / alert title: text-lg semibold, foreground.
pub fn title(content: impl IntoReactive<SharedString>) -> Text {
    text(content)
        .text_lg()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(move || tokens().foreground)
}

/// Small section eyebrow (upstream's teal section headings, settings groups):
/// text-xs semibold, accent_2. Not uppercased: the same helper serves CJK.
pub fn section_heading(content: impl IntoReactive<SharedString>) -> Text {
    text(content)
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(move || tokens().accent_2)
}

/// Secondary text: text-sm, muted-foreground (help text, descriptions).
pub fn muted(content: impl IntoReactive<SharedString>) -> Text {
    text(content)
        .text_sm()
        .text_color(move || tokens().muted_foreground)
}

/// Caption / metadata: text-xs, muted-foreground.
pub fn caption(content: impl IntoReactive<SharedString>) -> Text {
    text(content)
        .text_xs()
        .text_color(move || tokens().muted_foreground)
}

/// Error or validation line: text-xs, danger.
pub fn error_text(content: impl IntoReactive<SharedString>) -> Text {
    text(content).text_xs().text_color(move || tokens().danger)
}

/// Keyboard shortcut or aligned numeric text: text-xs, muted-foreground,
/// tabular figures.
pub fn shortcut(content: impl IntoReactive<SharedString>) -> Text {
    text(content)
        .text_xs()
        .text_color(move || tokens().muted_foreground)
        .tabular_nums()
}

fn osd_shadow(s: StyleRefinement) -> StyleRefinement {
    let shadow = color(tokens().osd_shadow);
    s.text_shadow([
        TextShadow {
            color: shadow.into(),
            offset_x: px(0.0),
            offset_y: px(1.0),
            radius: px(2.0),
        },
        TextShadow {
            color: shadow.into(),
            offset_x: px(0.0),
            offset_y: px(0.0),
            radius: px(6.0),
        },
    ])
}

/// OSD status line drawn over the image: text-xs, osd-text with a halo.
pub fn osd_text(content: impl IntoReactive<SharedString>) -> Text {
    text(content)
        .text_xs()
        .text_color(move || tokens().osd_text)
        .style_with(osd_shadow)
}

/// OSD secondary line: text-xs, osd-hint with a halo.
pub fn osd_hint(content: impl IntoReactive<SharedString>) -> Text {
    text(content)
        .text_xs()
        .text_color(move || tokens().osd_hint)
        .style_with(osd_shadow)
}

/// OSD error line: text-sm medium, danger with a halo.
pub fn osd_error(content: impl IntoReactive<SharedString>) -> Text {
    text(content)
        .text_sm()
        .font_weight(FontWeight::MEDIUM)
        .text_color(move || tokens().danger)
        .style_with(osd_shadow)
}
