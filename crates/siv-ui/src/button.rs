// SPDX-License-Identifier: GPL-3.0-only
//! Buttons: the viewer's primary, secondary, outline, ghost and destructive
//! variants in two sizes, built on nsh_base::button (behaviour, focus,
//! keyboard and the disabled/selected states).

use nsh_base::{ButtonElement, button as base_button};
use nsh_core::prelude::*;

use crate::ControlSize;
use crate::motion;
use crate::primitives::tip;
use crate::theme::tokens;

/// The visual weight of a button.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ButtonVariant {
    /// Solid primary fill: the one default commitment of a decision area.
    Primary,
    /// Card fill, hairline border, small shadow: ordinary visible actions.
    #[default]
    Secondary,
    /// No fill, hairline border: actions that need a boundary with less weight.
    Outline,
    /// No fill and no border: quiet toolbar and inline actions; hover wash only.
    Ghost,
    /// Solid destructive fill: actions that discard data or open such a confirm.
    Destructive,
}

fn label_color(variant: ButtonVariant) -> AdaptiveColor {
    match variant {
        ButtonVariant::Primary => tokens().primary_foreground,
        ButtonVariant::Secondary => tokens().secondary_foreground,
        ButtonVariant::Outline | ButtonVariant::Ghost => tokens().foreground,
        ButtonVariant::Destructive => tokens().destructive_foreground,
    }
}

fn surface(mut b: ButtonElement, variant: ButtonVariant, size: ControlSize) -> ButtonElement {
    let radius = match size {
        ControlSize::Small => tokens().radius_sm,
        ControlSize::Medium => tokens().radius,
    };
    let gap = match size {
        ControlSize::Small => 4.0,
        ControlSize::Medium => 8.0,
    };
    let padding_x = match size {
        ControlSize::Small => 8.0,
        ControlSize::Medium => 12.0,
    };
    b = b
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(gap))
        .min_h(px(size.height()))
        .px(px(padding_x))
        .py(px(2.0))
        .rounded(px(radius))
        .focus_visible(|s| {
            s.outline(px(2.0))
                .outline_color(move || tokens().ring)
                .outline_offset(px(2.0))
        })
        .disabled_style(|s| s.opacity(0.45))
        .active(|s| s.scale(motion::PRESS_SCALE));
    b = match variant {
        ButtonVariant::Primary => b
            .bg(move || tokens().primary)
            .hover(|s| s.bg(move || tokens().primary_hover))
            .active(|s| {
                s.bg(move || tokens().primary_active)
                    .scale(motion::PRESS_SCALE)
            }),
        ButtonVariant::Secondary => b
            .bg(move || tokens().card)
            .border_1()
            .border_color(move || tokens().border)
            .shadow_sm()
            .hover(|s| s.bg(move || tokens().secondary_hover))
            .active(|s| {
                s.bg(move || tokens().secondary_active)
                    .scale(motion::PRESS_SCALE)
            })
            .selected_style(|s| s.bg(move || tokens().accent)),
        ButtonVariant::Outline => b
            .bg(move || AdaptiveColor::TRANSPARENT)
            .border_1()
            .border_color(move || tokens().border)
            .hover(|s| s.bg(move || tokens().accent))
            .active(|s| s.bg(move || tokens().muted).scale(motion::PRESS_SCALE))
            .selected_style(|s| s.bg(move || tokens().accent)),
        ButtonVariant::Ghost => b
            .bg(move || AdaptiveColor::TRANSPARENT)
            .hover(|s| s.bg(move || tokens().accent))
            .active(|s| s.bg(move || tokens().muted).scale(motion::PRESS_SCALE))
            .selected_style(|s| s.bg(move || tokens().accent)),
        ButtonVariant::Destructive => b
            .bg(move || tokens().destructive)
            .hover(|s| s.bg(move || tokens().destructive_hover))
            .active(|s| {
                s.bg(move || tokens().destructive_active)
                    .scale(motion::PRESS_SCALE)
            }),
    };
    motion::control(b)
}

fn glyph(glyph: &'static str, variant: ButtonVariant, size: ControlSize) -> Text {
    let t = text(glyph)
        .text_color(move || label_color(variant))
        .select_none();
    match size {
        ControlSize::Small => t.text_xs(),
        ControlSize::Medium => t.text_sm(),
    }
}

/// A styled button with a text label.
///
/// Chain nsh_base's own methods on the result for states and naming:
/// .disabled(..), .selected(..), .busy(..), .accessibility_label(..),
/// .test_id(..). For a loading action set both .busy(..) and .disabled(..):
/// the button dims, keeps its label and refuses duplicate presses.
pub fn button(
    label: impl IntoReactive<SharedString>,
    variant: ButtonVariant,
    size: ControlSize,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    let label = Prop::<SharedString>::from(label.into_reactive());
    let b = base_button().on_press(on_press);
    let b = surface(b, variant, size);
    let t = text(move || label.get())
        .font_weight(FontWeight::MEDIUM)
        .text_color(move || label_color(variant));
    let t = match size {
        ControlSize::Small => t.text_xs(),
        ControlSize::Medium => t.text_sm(),
    };
    b.child(t)
}

/// A styled button with a leading glyph icon and a text label.
pub fn button_with_icon(
    glyph_text: &'static str,
    label: impl IntoReactive<SharedString>,
    variant: ButtonVariant,
    size: ControlSize,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    let label = Prop::<SharedString>::from(label.into_reactive());
    let b = base_button().on_press(on_press);
    let b = surface(b, variant, size);
    let t = text(move || label.get())
        .font_weight(FontWeight::MEDIUM)
        .text_color(move || label_color(variant));
    let t = match size {
        ControlSize::Small => t.text_xs(),
        ControlSize::Medium => t.text_sm(),
    };
    b.child(glyph(glyph_text, variant, size)).child(t)
}

/// A square icon-only button: icon centred, square of the control height
/// (24 pt small / 30 pt medium). The accessible label is also the tooltip.
pub fn icon_button(
    glyph_text: impl IntoReactive<SharedString>,
    accessible_label: impl IntoReactive<SharedString>,
    variant: ButtonVariant,
    size: ControlSize,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    let label = Prop::<SharedString>::from(accessible_label.into_reactive());
    let glyph_p = Prop::<SharedString>::from(glyph_text.into_reactive());
    let h = size.height();
    let radius = match size {
        ControlSize::Small => tokens().radius_sm,
        ControlSize::Medium => tokens().radius,
    };
    let b = base_button()
        .on_press(on_press)
        .accessibility_label(move || Some(label.get()))
        .flex_row()
        .items_center()
        .justify_center()
        .min_w(px(h))
        .min_h(px(h))
        .p(px(0.0))
        .flex_shrink_0()
        .rounded(px(radius))
        .focus_visible(|s| {
            s.outline(px(2.0))
                .outline_color(move || tokens().ring)
                .outline_offset(px(2.0))
        })
        .disabled_style(|s| s.opacity(0.4))
        .active(|s| s.scale(motion::PRESS_SCALE_ICON));
    let b = match variant {
        ButtonVariant::Primary => b
            .bg(move || tokens().primary)
            .hover(|s| s.bg(move || tokens().primary_hover))
            .active(|s| {
                s.bg(move || tokens().primary_active)
                    .scale(motion::PRESS_SCALE_ICON)
            }),
        ButtonVariant::Secondary => b
            .bg(move || tokens().card)
            .border_1()
            .border_color(move || tokens().border)
            .shadow_sm()
            .hover(|s| s.bg(move || tokens().secondary_hover))
            .active(|s| {
                s.bg(move || tokens().secondary_active)
                    .scale(motion::PRESS_SCALE_ICON)
            })
            .selected_style(|s| s.bg(move || tokens().accent)),
        ButtonVariant::Outline => b
            .bg(move || AdaptiveColor::TRANSPARENT)
            .border_1()
            .border_color(move || tokens().border)
            .hover(|s| s.bg(move || tokens().accent))
            .active(|s| s.bg(move || tokens().muted).scale(motion::PRESS_SCALE_ICON))
            .selected_style(|s| s.bg(move || tokens().accent)),
        ButtonVariant::Ghost => b
            .bg(move || AdaptiveColor::TRANSPARENT)
            .hover(|s| s.bg(move || tokens().accent))
            .active(|s| s.bg(move || tokens().muted).scale(motion::PRESS_SCALE_ICON))
            .selected_style(|s| s.bg(move || tokens().accent)),
        ButtonVariant::Destructive => b
            .bg(move || tokens().destructive)
            .hover(|s| s.bg(move || tokens().destructive_hover))
            .active(|s| {
                s.bg(move || tokens().destructive_active)
                    .scale(motion::PRESS_SCALE_ICON)
            }),
    };
    let b = motion::control(b);
    let t = text(move || glyph_p.get())
        .text_color(move || label_color(variant))
        .select_none();
    // Function icons read better slightly larger than the label text of the
    // same control size: 16 pt in the 24 pt button, 18 pt in the 30 pt one.
    let t = match size {
        ControlSize::Small => t.text_base(),
        ControlSize::Medium => t.text_lg(),
    };
    let hover_label = label;
    b.child(
        view()
            .tooltip(tip(move || hover_label.get()))
            .flex_1()
            .self_stretch()
            .flex_row()
            .items_center()
            .justify_center()
            .child(t),
    )
}
