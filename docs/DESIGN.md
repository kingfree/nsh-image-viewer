# Simple Image Viewer — design system (`siv-ui`)

NSH Rust-mode port of SimpleImageViewer (GPL-3.0-only). This document is the app's design
standard: the semantic theme tokens, the styled control layer built on `nsh_base` 0.11, the
motion tokens and the first screens' motion inventory, density/typography rules, and what was
verified on the running app in dark and light.

The look reproduces upstream's compact desktop viewer: a dark-first, dense, low-chrome window
with the image as the content, steel-blue primary actions, a teal secondary accent for section
headings and the music HUD, and a warm light palette for daylight use. All tokens live in
`crates/siv-ui/src/theme.json`; all look decisions live in `crates/siv-ui/src/**`. Feature
code (the `app` role) composes `siv_ui` controls and never imports `nsh_base` controls, writes
raw colours or styles parts itself.

## 1. Using the design system from the app

```rust
// Cargo.toml (app): siv-ui = { path = "../crates/siv-ui" }
use nsh_core::prelude::*;
use siv_ui::prelude::*;          // Size -> ControlSize, buttons, inputs, tabs, dialogs, ...
use siv_ui::theme;               // module (scheme, scale, fonts, tokens)
use siv_ui::theme::tokens;       // explicit import: disambiguates from nsh_core's tokens()
```

1. **Theme file in `nsh.json` (required for a flash-free first frame).** Add
   `"theme": "crates/siv-ui/src/theme.json"` and `"appearance": "dark"` (or omit it to follow
   the system) to the root `nsh.json`. NSH loads the tokens at engine start, so the handful
   of non-reactive geometry reads (radius values) are right on the first build.
2. **Runtime init (once, at the top of the root component, before building UI):**

   ```rust
   siv_ui::theme::init(Scheme::Dark);      // set_tokens(theme.json) + set_color_scheme(Dark)
   siv_ui::primitives::install_scrollbars(); // built-in slim scrollbars for every scroll/list
   ```

   `theme::install()` alone installs tokens (for an embedding host or a build without the
   nsh.json theme entry); `theme::apply_scheme(Scheme::{Dark,Light,System})` switches the
   appearance natively (all `AdaptiveColor` tokens flip with no rebuild). Keep the preference
   in a signal and mirror it: `effect(move || theme::apply_scheme(scheme.get()))`.
3. **Interface text size.** `theme::set_ui_scale(Some(px))` holds 12–32 px and maps it onto
   NSH's `set_font_scale` relative to the 16 pt base; `set_ui_scale(None)` follows the user's
   system text size. NSH 0.11 scales text at run time; controls use minimum heights and
   padding so frames grow with their labels, and the settings panel widens its sidebar/panel
   with `font_scale()`.
4. **Font family (upstream "Font & UI").** `theme::set_font_family(Some("Segoe UI"))` sets the
   `font-sans` token (re-applies theme.json plus the family); `None` restores the platform UI
   font. Register a downloaded font with `nsh_core::element::register_font` first; system
   fonts (Segoe UI, Microsoft YaHei, Consolas, …) work directly. Verified in the gallery: the
   whole UI reflows to Consolas immediately.
5. **Language (i18n).** Owned by the app: `nsh_core::i18n::set_locale` / `add_translations` and
   the upstream `locales/*.yaml`. `siv_ui` takes every visible label as a parameter (a string
   or closure, e.g. `move || t!("btn.ok").to_string()`), so copy follows the locale reactively.
   The only built-in strings are accessibility names on structural parts ("Close", "Close
   settings", "Expand"/"Collapse", "Scroll", "Settings sections"); pass your own where a
   user-visible label is shown.
6. **Reading tokens.** `theme::tokens()` returns a typed struct of adaptive colours and radii:
   `tokens().primary`, `tokens().canvas`, `tokens().osd_text`, `tokens().radius`. Read it inside
   a binding (`.bg(move || tokens().card)`) to follow theme changes. Built-in shadcn tokens also
   remain available as `nsh_base::theme().primary` etc., and Tailwind classes such as
   `bg-accent` / `text-muted-foreground` resolve the same tokens inside the few class strings
   the `siv_ui` layer needs for base-component parts.

## 2. Semantic tokens

`theme.json` is a shadcn `cssVars` theme (light + dark values, plus four radius tokens in
`theme`). Dark is the default. Colours come from upstream `src/theme.rs` (`ThemePalette::dark` /
`::light`) mapped onto semantic roles and adjusted only where contrast required it (e.g. dark
`primary-foreground` is deep ink on the steel-blue fill; light `primary` keeps upstream's
`#2563eb`; `danger` is separate from the destructive fill so error text stays ≥ 4.5:1).

| Token | Role | Dark | Light | Used by |
|---|---|---|---|---|
| `background` | App surface / window base; text on it | `#0d0d0f` | `#f2efe9` | Main root background, default text |
| `foreground` | Primary text and icons | `#f0f0f0` | `#1b263b` | All body text, icons |
| `card` | Panels and cards (settings panel body, grouped sections) | `#18191b` | `#fcfaf7` | Settings panel, catalogue cards, grouped forms |
| `card-foreground` | Text on card | `#f0f0f0` | `#1b263b` | Panel labels |
| `popover` | Floating surfaces: menus, select/combobox lists, tooltips, dialogs | `#1e2025` | `#fffdfa` | Shared popup surface, modal dialog panel |
| `popover-foreground` | Text on popover | `#f0f0f0` | `#1b263b` | Menu items, dialog body, tooltip text |
| `primary` | Principal action fill, selection emphasis, links | `#4a90e2` | `#2563eb` | Primary button, progress fill, slider range/thumb, checkbox/switch checked, focus accents, selected tile |
| `primary-foreground` | Text/icon on primary fill | `#0b1220` | `#ffffff` | Primary button label, check mark on checked box |
| `primary-hover / -active` | Primary fill states | `#5b9ce8 / —` | `#1f5ae0 / —` | Primary button hover / pressed |
| `secondary` | Quiet filled controls | `#2a2d33` | `#ece9e2` | Secondary surface token (hover/pressed bases) |
| `secondary-foreground` | Text on secondary | `#f0f0f0` | `#1b263b` | Secondary button label |
| `secondary-hover / -active` | Secondary button states | `#33373e / —` | `#e3dfd6 / —` | Secondary button hover / pressed |
| `muted` | Muted surfaces and tracks | `#24262b` | `#ece9e2` | Segmented tab track, slider rail back, badge neutral bg, switch off track, skeleton/progress track |
| `muted-foreground` | Secondary text: hints, captions, placeholders, icons | `#a9aeb8` | `#5f6368` | Captions, help lines, placeholders, shortcut text, tab labels |
| `accent` | Hover / selected wash of rows and menu items | `#2a2e36` | `#e4e9f2` | List/tree row hover & selected fill, menu item focus/hover, ghost/outline button hover, select trigger focus? |
| `accent-foreground` | Text on accent | `#f0f0f0` | `#1b263b` | Default when accent is used as a text-bearing surface |
| `destructive` | Destructive action fill | `#c62a39` | `#cf2f3d` | Destructive button, destructive badge, alert confirm |
| `destructive-foreground` | Text on destructive fill | `#ffffff` | `#ffffff` | Destructive button label (white) |
| `destructive-hover / -active` | Destructive fill states | `#d6383f / —` | `#b92736 / —` | Destructive button hover / pressed |
| `danger` | Destructive meaning as text/icon on surfaces | `#ff6b6b` | `#c62a39` | Error text, OSD error, danger menu item, invalid hints |
| `border` | Hairlines between regions | `#30343b` | `#d5d2cb` | Card borders, separators, dividers, panel header/footer rules |
| `input` | Form-field borders | `#5f6774` | `#7f8792` | Text/number/select/combobox borders at rest |
| `ring` | Keyboard focus ring | `#6fb1f5` | `#2563eb` | focus-visible outline (2 pt, offset 2), input focus outline |
| `selection` | Text selection highlight | `rgba(74, 144, 226, 0.35)` | `rgba(37, 99, 235, 0.22)` | Input selection highlight (theme().selection()) |
| `accent-2` | Secondary teal accent | `#00d4b4` | `#3d6b5a` | Section eyebrows, settings sidebar selection tint, HUD title and seek accent, menu check mark |
| `canvas` | Image canvas backdrop behind the picture | `#0d0d0f` | `#f2efe9` | GPU view container background, OSD/HUD demo canvas |
| `header` | Panel / title bar strip | `#18191b` | `#fcfaf7` | Settings panel title bar, custom window bar |
| `toolbar` | Toolbar strip | `#1b1d20` | `#f7f4ef` | Reserved for the viewer toolbar |
| `statusbar` | Bottom status bar | `#151618` | `#ece9e2` | StatusBar strip |
| `hint-icon` | Empty-state hint icon | `#3c3f45` | `#d5d2cb` | Empty state placeholder glyph (muted) |
| `hint-text` | Empty-state hint text | `#8c919b` | `#80868b` | Empty state explanation |
| `osd-text` | OSD status text over the image | `#f0f0f0` | `#1b263b` | osd_text(): file name, zoom, dimensions |
| `osd-hint` | OSD secondary line | `#b4b4b9` | `#5f6368` | osd_hint(): secondary status (HDR line, hints) |
| `osd-shadow` | OSD text halo | `rgba(0, 0, 0, 0.85)` | `rgba(252, 250, 247, 0.9)` | Dual-layer text shadow on all OSD text |
| `osd-bg` | Translucent OSD backing pill (optional) | `rgba(13, 13, 15, 0.62)` | `rgba(252, 250, 247, 0.78)` | Reserved for a backing behind OSD lines |
| `hud-bg` | Music HUD surface | `rgba(24, 25, 27, 0.88)` | `rgba(252, 250, 247, 0.92)` | Hud container background |
| `hud-foreground` | HUD primary text | `#f0f0f0` | `#1b263b` | Reserved (HUD title uses accent-2) |
| `hud-muted` | HUD times and status | `#b4b4b9` | `#5f6368` | Elapsed/total time, Playing/Paused, seek rail |
| `icon` | Default icon tint in text helpers | `#c9ccd3` | `#3b4252` | icon() helper (e.g. toolbar glyphs) |
| `icon-muted` | Quiet icons | `#7d828c` | `#7c828d` | List row leading glyph at rest, hint icons |
| `tile-border` | Thumbnail tile / canvas frame border | `#30343b` | `#d5d2cb` | Gallery canvas frame, thumbnail tiles |
| `tile-selected` | Selected thumbnail tile | `#4a90e2` | `#2563eb` | Tile selection outline/fill |
| `debug` | Debug / measurement overlay | `#f6a609` | `#b45309` | Tiling, bounds and debug overlays |
| `overlay` | Modal scrim behind dialogs and settings | `rgba(0, 0, 0, 0.6)` | `rgba(27, 38, 59, 0.28)` | Dialog / settings / alert backdrop |
| `scrollbar` | Built-in scrollbar thumb at rest | `rgba(255, 255, 255, 0.22)` | `rgba(27, 38, 59, 0.20)` | Scroll area thumb |
| `scrollbar-hover` | Scrollbar thumb hovered | `rgba(255, 255, 255, 0.40)` | `rgba(27, 38, 59, 0.38)` | Scroll area thumb hover |
| `success` | Success status | `#3fb950` | `#1a7f37` | Success badge only |
| `warning` | Warning status | `#f0a020` | `#b45309` | Warning badge only |

**Radii** (theme numbers, points): `radius` 6 (controls, popups), `radius-sm` 4 (small
controls, check boxes, badges, menu rows, tooltips), `radius-lg` 8 (segmented tab track,
HUD, frames holding controls), `radius-xl` 12 (dialogs, settings panel, catalogue cards).
Nested shapes are concentric (e.g. tab track `radius-lg` 8 with 4 pt inset → indicator
`radius-sm` 4; dialog `radius-xl` 12 with 16 pt inset → fields `radius` 6).

**Contrast (WCAG 2.x, computed from theme.json; all pass the thresholds used):**

| Pair | Dark | Light | Required |
|---|---|---|---|
| foreground on background | 17.04 | 13.19 | 4.5 |
| foreground on card | 15.44 | 14.53 | 4.5 |
| muted-foreground on card | 7.90 | 5.81 | 4.5 |
| muted-foreground on muted | 6.80 | 4.99 | 4.5 |
| primary on card (links, selected text) | 5.34 | 4.96 | 4.5 |
| primary-foreground on primary / hover / active | 5.69 / 6.57 / 4.82 | 5.17 / 5.84 / 6.94 | 4.5 |
| secondary-foreground on secondary / hover / active | 12.11 / 10.49 / 9.00 | 12.49 / 11.39 / 10.25 | 4.5 |
| destructive-foreground on destructive / hover / active | 5.54 / 4.67 / 6.53 | 5.09 / 6.16 / 7.70 | 4.5 |
| danger (error text) on card | 6.34 | 5.32 | 4.5 |
| accent-2 on card | 9.28 | 5.84 | 4.5 |
| icon on card | 10.94 | 9.66 | 4.5 |
| ring on card / background | 7.78 / 8.58 | 4.96 / 4.50 | 3.0 |
| input border on card | 3.08 | 3.49 | 3.0 |
| hud-foreground / hud-muted / accent-2 on hud-bg | 15.44 / 8.52 / 9.28 | 14.53 / 5.81 / 5.84 | 4.5 |
| hint-text on background | 6.14 | 3.21 | 3.0 |

OSD lines are always drawn with a two-layer halo (`osd-shadow`) and validated visually over
the mock canvas in dark and light (tests `gallery-dark-bottom.png`, `gallery-light-bottom.png`).

## 3. Typography, density, spacing

**Type scale** (NSH `text-xs` 12 / `text-sm` 14 / `text-base` 16 / `text-lg` 18; no literal
font sizes anywhere in `siv_ui`; all follow `font_scale()`):

| Helper (`siv_ui::text`) | Style | Use |
|---|---|---|
| `title(content)` | text-lg (18) semibold, foreground | Dialog / alert title |
| `heading(content)` | text-base (16) semibold, foreground | Section heading in a page/panel |
| `section_heading(content)` | text-xs (12) semibold, accent-2 | Settings group eyebrow (not uppercased: serves CJK) |
| `label(content)` / `strong(content)` | text-sm (14) regular / medium, foreground | Labels and emphasised labels |
| `muted(content)` | text-sm, muted-foreground | Help and description lines |
| `caption(content)` | text-xs, muted-foreground | Metadata, counts, captions |
| `error_text(content)` | text-xs, danger | Validation / error line |
| `shortcut(content)` | text-xs, muted-foreground, tabular figures | Shortcut hints and aligned numbers |
| `osd_text / osd_hint / osd_error` | text-xs / text-xs / text-sm medium with osd halo | On-image OSD lines |
| Controls | text-xs on `Small`, text-sm on `Medium`; buttons medium weight | Buttons, inputs, tabs, menu rows, list rows |

**Density and sizes** — compact desktop, 1180×820 default window at 100% (NSH default 16 pt
text, rendered at the display's scale):

| Control size | Min height | Horizontal padding | Text | Icon glyph | Radius |
|---|---|---|---|---|---|
| `ControlSize::Small` | 24 pt | 8 pt (tabs 12, rows 8) | text-xs 12 | 12–14 pt | `radius-sm` 4 |
| `ControlSize::Medium` (default) | 30 pt | 12 pt | text-sm 14 | 16 pt | `radius` 6 |

Rows: list/tree rows 28 pt; menu rows 28 pt (8 pt horizontal, 4 pt vertical, `radius-sm`);
tabs 24 pt inside a 4 pt padded track; settings rows 32 pt minimum; panel title bar 40 pt;
HUD 400 pt wide (max 94 %); modals 400 pt (alert), 420 pt default, 440 pt (gallery rename),
440 pt settings panel body inside a 580 pt × 460 pt panel (grows with text scale to 1.3× / 1.7×).

**Spacing:** Tailwind's 4 pt steps through the typed builders (`gap_1` 4, `gap_2` 8,
`gap_3` 12, `gap_4` 16, `p_4` 16) plus the documented component tokens above; no invented
spacing literals in feature-facing APIs. **Icons** are one family of plain Unicode symbols set
in the icon tint (`icon` / `icon-muted`, never emoji-presentation glyphs: ▶ ❚❚ ◀◀ ▶▶ |◀ ▶| ✕ ＋
− ⌦ ⚙ ▾ ▸ ✓ – ♪ ⧉ ⓘ ⎙), with `IconSize::Small` (12 pt at text-xs) and `IconSize::Medium` (16 pt).

## 4. Control inventory

Everything is exported from `siv_ui::prelude` (plus `Theme / Scheme` from `siv_ui::theme`).
Constructors are plain functions returning the base builder (or a `View`) so callers keep all
`nsh_base` capabilities (`.disabled(..)`, `.selected(..)`, `.test_id(..)`, `.element_ref(..)`)
while look, states and motion stay inside `siv_ui`. Reactive values are always closures or
signals; components run once.

| Control | API (file) | Variants / sizes | States, slots, notes |
|---|---|---|---|
| Button | `button(label, variant, size, on_press)`, `button_with_icon(glyph, label, variant, size, on_press)` (`button.rs`) | `ButtonVariant::{Primary, Secondary, Outline, Ghost, Destructive}` × `ControlSize::{Small, Medium}` | Leading icon slot; hover, pressed (opacity wash + scale 0.97), focus-visible ring 2 pt offset 2, disabled opacity 0.45 (no hover), selected (accent fill on Secondary/Outline/Ghost), loading = `.busy(..) + .disabled(..)` keeps label and dims, refuses presses |
| Icon button | `icon_button(glyph, label, variant, size, on_press)` (`button.rs`) | same variants and sizes | Square 24/30 pt, glyph reactive (`IntoReactive<SharedString>`) for play/pause, accessible name + tooltip (hover/focus), press scale 0.95, selected fill; glyph view fills the button so the tooltip hit area is the whole square |
| Checkbox | `checkbox(checked, label, on_change)`, `checkbox_with_indeterminate(checked, indeterminate, label, on_change)` (`toggle.rs`) | single | 16 pt box, check ✓ / dash – mark, checked & indeterminate fill primary, disabled 0.5, row focus-visible ring, colour transition 180 ms |
| Switch | `switch(checked, label, on_change)` (`toggle.rs`) | single | 36×20 track, 14 pt thumb travelling 16 pt on transform (180 ms soft settle), track colour 180 ms, disabled 0.5, focus-visible ring |
| Slider | `slider(label, value, min, max, step, format, disabled, on_change)` (`slider.rs`) | single value row | Label, track, formatted value (tabular, end aligned, 40 pt min); 4 pt rail, 14 pt thumb, filled range, thumb hover/press scale + focus ring via `thumb_class`, disabled 0.5; base keyboard/pointer/screen-reader behaviour |
| Text input | `text_input(value, placeholder, size, on_change) -> Input`, `text_input_uncontrolled(default_value, placeholder, size) -> Input` (`input.rs`) | Small / Medium | Controlled or uncontrolled; placeholder/caret/selection colours; border `input` → `ring` + soft 2 pt outline on focus (any focus); disabled/readonly via the base builder (`.disabled(..)` / .readonly(..)); returns the raw `Input` so `.on_submit`, `.element_ref` etc. chain |
| Number input | `number_input(label, value, min, max, step, size, on_change) -> NumberInputElement` (`input.rs`) | Small / Medium | − / + stepper buttons (hover/active via part classes, disabled at min/max), card field with focus border, step/min/max/typing from `nsh_base::number_input` |
| Select | `select(items, value, placeholder, label, size, on_change) -> SelectElement` (`select.rs`) | single choice | Trigger shows chosen title or muted placeholder + ▾, focus/open states follow the select; popup = shared popup surface (popover, border, `radius`, shadow-lg, padding 4, min 160) with popup enter/exit motion; rows: 14 pt, `radius-sm`, hover/accent, selected accent + medium, disabled 0.4, typeahead and search natively |
| Combobox | `combobox(items, value, placeholder, label, size, on_change) -> ComboboxElement` (`select.rs`) | single or `.multiple(true)` | Editable filter field in the same frame, clear button, same popup/rows; `.filterable(false)`, `.footer`, `.empty` chain on the result |
| Tabs | `tabs(options, selected, on_change, accessibility_label)` (`tabs.rs`) | segmented (horizontal) | One rounded muted track, single card-coloured indicator sliding natively (spring, instant under reduced motion); selected label foreground, others muted; focus ring 2 pt; arrow/Home/End + tablist roles from `nsh_base::tabs`; result is `impl IntoElement` |
| Vertical tabs | `vertical_tabs(options, selected, on_change, accessibility_label)` (`tabs.rs`) | settings sidebar | 32 pt rows, teal-tinted selected fill (accent-2 at 16 % + 35 % border) sliding natively; label wraps inside the row at large text scales |
| Text helpers | `label, strong, heading, title, section_heading, muted, caption, error_text, shortcut, osd_text, osd_hint, osd_error` (`text.rs`) | — | See typography table; return `Text` with reactive colour |
| Badge | `badge(content, variant, size)` (`primitives.rs`) | `BadgeVariant::{Neutral, Primary, Success, Warning, Destructive, Outline}` × `BadgeSize::{Small, Medium}` | `radius-sm` chip, 18/22 pt minimum height, text-xs medium; semantic variants are scarce (status only) |
| Progress | `progress_bar(value, kind, label)` (`primitives.rs`) | `ProgressKind::{Determinate, Indeterminate}` | 6 pt full-radius rail on `muted`, `primary` indicator (35 % width while indeterminate), accessible label, determinate width animates 240 ms |
| Separator | `separator(Orientation::{Horizontal, Vertical})` (`primitives.rs`) | horizontal / vertical | 1 pt `border` hairline, full width or min 16 pt tall; drawn once by the boundary owner |
| Tooltip | `tip(label) -> TooltipElement` (`primitives.rs`) | — | Shared popup surface, 4 pt radius, text-xs, 450 ms hover delay, shown on keyboard focus; enter/exit popup motion; attach with `view().tooltip(tip(..))` (a plain view, not a component root) |
| Scroll area | `scroll_area() -> Scroll`, `install_scrollbars()`, `scrollbar_theme()` (`primitives.rs`) | vertical (+ horizontal look) | Flex-1 scroll view using NSH's built-in bar: 12 pt hit lane, 4 pt `radius-full` thumb in `scrollbar` / `scrollbar-hover`, fades in 180 ms, lingers 1.2 s, fades out 240 ms, min thumb 32 pt; content padding belongs to the child |
| List row | `list_row(label, leading, selected, on_press)`, `list_row_meta(label, meta, leading, selected, on_press)` (`list.rs`) | single | 28 pt, full-width hover wash `accent`, active `muted`, persistent selected `accent`, leading glyph lane 16 pt, optional trailing meta (tabular), inset focus ring (-2 pt) so clipping ancestors never hide it |
| Tree row | `tree_row(label, depth, has_children, expanded, selected, on_toggle, on_press)` (`list.rs`) | single | 16 pt per level indent, 24 pt twisty button (▸/▾, accessible name), label row like `list_row`; `TREE_INDENT` / `ROW_HEIGHT` exported |
| Dialog | `modal_dialog()` builder → `.title(..) .description(..) .width(..) .footer(..) .on_close(..) .child(..)`, events `DialogEvent::Close` (`dialog.rs`) | width 400–440 pt, max 92 % width / 94 % height | Native modal layer (`nsh_base::dialog`: own layer above everything, focus trap, Escape, back, backdrop press), dim `overlay` scrim, `popover` panel `radius-xl`, title text-lg semibold + close icon button, optional description (also accessibility description), scrolling body, end-aligned footer band on `card`; enters with rise 10 pt + fade + 0.97→1 over SLOW; returns focus to the trigger on close |
| Alert dialog | `alert_dialog(title, description, confirm_label, cancel_label: Option<&'static str>, destructive, on_confirm, on_close)` (`dialog.rs`) | informative (one button) or confirm (Cancel + Primary/Destructive) | In-app modal with role `alertdialog`, name and description exposed to screen readers; destructive confirm styled `Destructive`; cancel styled `Secondary`; same motion as Dialog |
| Context menu | `context_menu(trigger, entries, on_select) -> ContextMenuElement`, `dropdown_menu(trigger, entries, on_select) -> MenuElement` (`menu.rs`) | data model `MenuEntry::{Item(MenuAction), Separator, Submenu { label, icon, items }}` | `MenuAction::new(id, label).icon(glyph).shortcut(text).disabled(bool).danger(bool).checked(bool)`; rows 28 pt, leading icon lane 16 pt, ✓ check mark in accent-2 when checkable, trailing shortcut text-xs tabular, submenu chevron ▸ cascading via `nsh_base::submenu`; hover/focus accent wash, danger items danger text + 12 % danger wash, disabled 0.45; shared popup surface + enter/exit motion; on_select receives the chosen id |
| Settings panel | `settings_panel(title, tabs, selected, on_select, on_close, content)`, `settings_section(title, children)`, `setting_row(title, control)`, `setting_row_help(title, help, control)` (`settings_panel.rs`) | 580×460 pt (min 0, max 96 %/94 %), sidebar 132 pt; both grow with `font_scale()` (panel ≤1.3×, sidebar ≤1.7×) | Floating modal on the native dialog layer (Escape, backdrop press, close ✕ call `on_close`); title bar on `header` with hairline, close icon button, vertical-tab sidebar, scrollable content column (padding 16, gap 16); setting rows are label + optional help line on the left and a shrink-wrapped control on the right, wrapping at large text instead of squeezing labels. Mount inside `when(open, ..)`; leaving it out closes it |
| Status bar | `status_bar(left, right)` (`osd.rs`) | left / right slots | 24 pt strip on `statusbar` with top hairline, text-sm/xs muted children; 12 pt horizontal padding |
| OSD layer | `osd_layer() -> View` + `osd_text / osd_hint / osd_error` (`osd.rs`, `text.rs`) | — | Bottom-left absolute layer (12 pt padding, 4 pt gap), non-interactive (`pointer-events: none`) so canvas drag/wheel/selection keep working; text carries the adaptive two-layer halo |
| HUD | `hud(title, position, duration, playing, on_seek, on_prev, on_rewind, on_toggle_play, on_forward, on_next)` (`osd.rs`) | single | 400 pt wide (max 94 %), `radius-lg`, translucent `hud-bg`, 1 pt accent-2 35 % border, shadow-lg; title row (♪ + teal semibold truncated title + Playing/Paused), transport row (5 ghost icon buttons: prev, rewind, reactive ▶ / ❚❚, forward, next, with bar-ended prev/next glyphs and tooltips) + elapsed / seek slider / total (m:ss, tabular); caller positions it (upstream: bottom centre, 100 pt above the bottom edge) |

## 5. Motion

**Tokens** (`crates/siv-ui/src/motion.rs`): durations `INSTANT` 120 ms (hover wash),
`FAST` 180 ms (press / control state), `BASE` 240 ms (menu leaving, progress fill, popups),
`SLOW` 360 ms (reveals: dialog, alert, settings panel), `SLOWER` 500 ms (reserved: list
waves). Easings: `EASE_SOFT_SETTLE` `cubic-bezier(0.22, 1, 0.36, 1)` (presses, switch/thumb),
`EASE_ENTER` `cubic-bezier(0.16, 1, 0.3, 1)` (dialog rise), `EASE_IN_OUT`. Distances: `SM` 4,
`MD` 8, `LG` 16, `DIALOG_RISE` 10 pt. Scales: `PRESS_SCALE` 0.97, `PRESS_SCALE_ICON` 0.95,
`ENTER_SCALE` 0.97. Preset helpers: `hover_colors` (colours, 120 ms, ease-out),
`control` (all animatable properties, 180 ms, soft settle), `toggle_track`, `toggle_thumb`,
`popup` (240 ms, ease-out), `popup_enter` / `popup_exit` (opacity 0 + scale 0.97),
`rise_in(distance)` / `dialog_in()` / `fade_in(ms)` motion specs.

Reduced motion is honoured natively: NSH style transitions jump to their end state and
`motion().entering(..)` lands at the final frame when the OS asks for less motion; the tabs
indicator's spring and scrollbar fades are disabled by NSH as well. Nothing in `siv_ui` keeps
its own animation clocks.

**Motion inventory — first screens** (written before screen work; verified lines marked ✔ in
the running gallery unless noted):

| Screen / change | Motion | Reduced motion |
|---|---|---|
| **All controls** — hover on buttons, rows, tabs, menu items | Colour wash: `hover_colors` colours 120 ms ease-out (rows, tabs, menu) / `control` 180 ms soft settle (buttons, inputs, selects) ✔ (button hover in tooltip shot; hovered select row in light select shot) | Instant colour change |
| **All controls** — press on buttons / icon buttons | Wash deepens to variant active colour; whole control scales to 0.97 (icon 0.95) on the 180 ms soft settle ✔ (hover/press states rendered by NSH state styles; not captured mid-press) | Instant, no scale |
| **All controls** — keyboard focus | 2 pt `ring` outline with 2 pt offset appears (rows use inset −2 pt); no animation (state change must be immediate) ✔ (gallery-dark-focus.png on a button; focus borders seen on select trigger and inputs) | Same (no motion) |
| **All controls** — disabled / loading | Opacity drops (0.45–0.5); no hover/press response; button label unchanged while busy ✔ | Same |
| **Checkbox / Switch** — toggle | Box fill/border 180 ms ease-out; switch track colours 180 ms; thumb travels 16 pt on transform 180 ms soft settle; check mark swaps in place (no jump) ✔ (screenshots show both states; transition inspected in source/runtime via NSH, not captured frame-by-frame) | Instant state |
| **Slider** — drag / step | Thumb follows the pointer 1:1 with no easing; filled range recolours 120 ms ease-out; thumb hover 1.1 / press 1.05 on 180 ms soft settle ✔ (rendered states; drag not captured) | Range recolours instantly; no thumb scale |
| **Text / number input** — focus, typing | Border to `ring` + 35 % outline on 120 ms colours; caret and selection colours from tokens ✔ (focus border on select trigger and inputs) | Instant |
| **Tabs / vertical tabs** — selection moves | One indicator view follows the selected tab natively with `nsh_base::tabs` spring (280 ms response, 0.85 damping ratio); labels recolour 180 ms; the indicator exists once and slides — it does not blink per tab ✔ (Library selected in dark/light shots; Appearance vs Display in settings shots) | Indicator jumps to place |
| **Select / Combobox** — open / close | Popup surface fades in and scales 0.97→1 (opacity + transform, 240 ms ease-out); leaves the same way faster in perception (one 240 ms clock) ✔ (light select open screenshot; popup placement/surface) | Appears/vansishes at once |
| **Context menu / Dropdown** — open / close, submenu | Same popup enter/exit on the shared surface; submenu cascades beside its row on hover/focus ✔ (dark context menu and submenu screenshots) | Appears at once |
| **Tooltip** — hover / keyboard focus | After 450 ms: shared popup surface fades/scales in with popup motion; keyboard focus shows it at once (NSH); leaves with popup exit ✔ (gallery-dark-tooltip.png) | Appears at once |
| **Dialog / Alert dialog** — open | Scrim fades in 180 ms; panel rises 10 pt, fades 0→1 and scales 0.97→1 over 360 ms `EASE_ENTER` (one `motion().entering` bound to the panel) ✔ (dialog and alert screenshots at rest; entrance observed during manual run) | Panel and scrim appear at final state instantly |
| **Dialog / Alert dialog** — close / Escape / backdrop press | Native modal dismissal: leaving the tree removes the layer immediately (NSH `ModalAnimation::None` path for in-app dialogs); focus returns to the trigger, visible as a focus ring where the keyboard had focus ✔ (Esc closed dialog/alert; focus ring returned to the Dialog…/Alert… trigger) | Same |
| **Settings panel** — open / tab switch | Same scrim fade + panel rise as Dialog; tab indicator slides (see tabs); panel content switches in place without remounting (panels kept mounted and hidden) so scroll offset and drafts survive ✔ (dark/light settings screenshots; Display→Appearance switch observed) | Panel at final state; indicator jumps |
| **Settings panel** — text size / font change | No animation: layout reflows immediately at the new scale; sidebar and panel widths follow `font_scale()` ✔ (gallery-dark-settings-scale.png at 24 px; Consolas font run) | Same |
| **Main viewer** — OSD lines appear / change | No motion: text updates in place (status changes many times a second during zoom/pan and loading); the halo keeps it legible over any image ✔ (OSD in dark/light bottom shots) | Same |
| **Main viewer** — HUD show / hide, play ↔ pause | When the app mounts/unmounts the HUD it should fade/slide with popup motion (app-owned); play ↔ pause swaps the glyph in place (the `icon_button` glyph binding updates; no animated swap) and updates the Playing/Paused label ✔ (HUD in dark/light bottom shots) | Instant show/hide, glyph swap unchanged |
| **Progress bar** — value changes | Determinate indicator width 240 ms ease-out; indeterminate shows a static 35 % segment (no loop in `siv_ui`; the app may animate with an animated value if needed) ✔ | Width changes instantly |
| **List rows arriving (viewer list / future panels)** | Not played by `siv_ui`; reserved `SLOWER` 500 ms / 4–16 pt distances for a staggered entrance once a real list screen exists | — |

## 6. Gallery harness, screenshots and verification

The throwaway gallery lives outside the repo at
`%TEMP%\harness-ui` (own `Cargo.toml`, `nsh.json` with
`"theme": "theme.json"` copied from `crates/siv-ui/src/theme.json`, `src/lib.rs` = `App`
showing every control, variant, size and state, with top-bar scheme tabs, interactive
dialogs, alert, settings panel with four tabs, context/dropdown menus, OSD/HUD mock canvas
and a text-size slider). It depends on this worktree's `siv-ui` by path and runs with
`cargo run` / `nsh run` from the harness directory (Windows 10 1809+, display at 200 % here,
so the window is 2386×1711 physical = 1180×820 logical + frame).

Screenshots (all captured from the running app after the final build, in
local verification screenshots under `local screenshot `, not committed):

| File | Shows |
|---|---|
| `gallery-dark-top.png`, `gallery-light-top.png` | Buttons (5 variants × 2 sizes, icon buttons, loading/disabled/selected), icon buttons, checkbox/switch, inputs/number/select/combobox, sliders, tabs, typography, badges, separators |
| `gallery-dark-focus.png` | Keyboard focus ring after Tab (focus-visible on a Secondary button) |
| `gallery-dark-tooltip.png` | Icon-button hover state + tooltip bubble on the shared popup surface |
| `gallery-dark-context-menu.png` | Context menu with icons, shortcuts, checkable submenu row, disabled item, danger item |
| `gallery-dark-dialog.png`, `gallery-dark-alert.png` | Modal dialog (input, select, checkbox, footer) and destructive alert dialog over the dim scrim |
| `gallery-dark-settings.png`, `gallery-dark-settings-appearance.png` | Settings panel (compact two-row layout, vertical tabs, switches, selects, slider) and the Appearance tab |
| `gallery-dark-settings-scale.png` | Interface text size at 24 px: layout reflows, settings panel widens, rows wrap cleanly |
| `gallery-dark-bottom.png`, `gallery-light-bottom.png` | Lower catalogue (progress, list/tree rows with selection, menu triggers) and the OSD, HUD and status bar in dark and light |
| `gallery-light-select-open.png` | Select trigger focused, dropdown open with hovered and selected rows on the shared popup surface |
| `gallery-light-settings.png`, `gallery-light-settings-appearance.png` | Same settings panel in the light palette (switched live while open) |
| `gallery-light-font-consolas.png` (extra local capture) | `theme::set_font_family(Some("Consolas"))` applied across the UI from the settings select |

**Verified on the running app (dark and light):** theme switching live with every control
re-coloured (no stale colours after the switch); all five button variants in both sizes with
hover, focus-visible, selected, disabled and busy states; icon-button tooltip on hover;
checkbox checked/unchecked/indeterminate/disabled; switch on/off/disabled; text input focus
border, placeholder, caret; number stepper; select open/selected/hover; combobox closed
field; sliders (values, disabled, thumb); segmented tabs and vertical tabs selection;
badges; progress; list and tree rows selected; context menu items (normal, disabled, danger,
checkable, submenu) and dropdown; dialog/alert open, Escape close, focus return; settings
panel Display and Appearance tabs, live theme change inside the panel, text size 24 px
reflow, font family change; OSD text/hint/error with halo; HUD title, transport buttons,
seek slider and times; status bar. Unit tests: `cargo test -p siv-ui --lib` — theme.json
parses with zero left-out entries, all 51 colour roles exist, radii are 6/4/8/12, scheme
mapping (3 tests pass).

**Finishing checklist (design guides), run against the screenshots in light and dark:**

- **Radius — passed.** Only `radius`, `radius-sm`, `radius-lg`, `radius-xl` and intentional
  `rounded_full` (switch track/thumb, slider rail/thumb, badges? no — badges use `radius-sm`,
  progress rail, scrollbar thumb, avatar-style circles). Concentric: tab track 8 → indicator 4,
  dialog 12 → fields 6, panel 12 → popup 6. Everything sits inside rounded corners
  (`overflow_hidden` on dialog/panel/HUD/OSD card).
- **Typography — passed.** Every size is one of text-xs/sm/base/lg (no literal font sizes in
  `siv_ui`); each screen uses ≤4 sizes and 2 weights; system UI font for interface text,
  tabular figures for numbers/shortcuts; secondary text uses muted-foreground as well as size;
  no text below 12 pt; long labels truncate or wrap (tree labels truncate, HUD title truncates,
  setting rows wrap at 24 px text, menu labels are single-line with a max width of 320 pt).
- **Spacing and gaps — passed.** Gaps/padding come from the 4 pt Tailwind steps or the
  documented component sizes; relationships order correctly (control internals 4–8 < related
  controls 8 < groups 12–16 < sections 20); padding lives in components, gaps in parents;
  no doubled insets.
- **Alignment — passed.** Shared spines per surface: card padding 16; settings panel title/body
  inset 16; list rows share a 16 pt leading icon lane and right-aligned meta; menu rows share
  a 16 pt icon/check lane and trailing shortcut; dialog header/body/footer share 16 pt;
  footer buttons end-align with 8 pt gap. Equal gaps measured from the screenshots are equal
  (e.g. tabs track padding 4 on all sides; footer bands identical).
- **Color and surfaces — passed.** Presentation code uses only tokens (grep for hex/rgb in
  `crates/siv-ui/src/*.rs` finds colours only in `theme.json`); one primary action per surface
  (dialog/alert/settings have one Primary; gallery shows all variants as a catalogue);
  popups share `popup_surface`; shadows only on floating surfaces; light and dark balanced.
- **Hover — passed.** Every pressable control has a hover wash (buttons, icon buttons, tabs,
  rows, menu items, inputs/selects border or wash, numeric steppers, scrollbar thumb);
  hover is weaker than pressed and never changes size/layout; rows fill the full hit area
  inside `radius-sm`; hover colours are absent on disabled controls (NSH `disabled` overrides
  states).
- **Pressed — passed.** Every pressable has a variant active colour deeper than hover; buttons
  scale 0.97 / icon buttons 0.95 on the soft settle; rows/menu items deepen to `muted` instead
  of scaling; no layout shift; disabled controls show no response. One NSH limitation: a
  control has a single transition clock, so buttons use 180 ms soft settle for both wash and
  scale (hover-only surfaces use 120 ms).
- **The ui layer — passed.** `siv_ui` exports the core set; the gallery page shows every
  variant/size/state in dark and light; feature-facing APIs take variants/sizes/states/slots,
  never colours, radii, paddings or fonts.
- **Component standards — passed (with notes).** One size drives height, padding, text, icon
  and radius; state colours come from per-variant tokens; one popup surface; focus rings sit
  outside the border (inset only on rows inside clipping scroll areas); submenus cascade
  (nsh_base). Note: base parts that only accept classes (select/combobox rows, number stepper
  buttons, slider thumbs, scrollbar thumb) use a small set of token-backed class strings in
  `siv_ui` (not in feature code).
- **Other states — passed.** Focus-visible on every keyboard-reachable control; selected,
  disabled and loading are distinct from hover; icon buttons are square, same size within a
  group, each with an accessible label and tooltip; one glyph family and weight.
- **Motion and sound — passed (with limits).** Motion inventory above; durations/easings come
  from `motion.rs`; reduced motion honoured natively (not toggled in the OS during this pass —
  NSH's transition/motion code paths were inspected in the 0.11 sources and document it);
  no sound (a viewer should stay silent; upstream has none).
- **Accessibility and keyboard (blocking) — passed within scope.** Verified with real input:
  Tab moves focus with visible ring; Escape closes dialog and alert and returns focus to the
  trigger; select opens with a click and lists focus/hover states; menus open on right click,
  hover opens submenus. Not individually exercised in this pass (rely on `nsh_base` behaviour
  and roles): full keyboard traversal inside menus/lists/sliders, typeahead, and a real
  screen-reader session. Roles/names come from `nsh_base` (button, checkbox, switch, slider,
  tablist/tab, dialog/alertdialog, menu/menuitem, listbox/option, tooltip) and our
  `accessibility_label` wrappers. Contrast passes in both themes (table above). Nothing relies
  on colour alone (marks, labels, text states accompany colour).
- **Platforms — desktop passed.** Desktop design (compact controls, pointer+keyboard, hover,
  tooltips, context menus, modal overlays). No custom window title bar in `siv-ui`: the app
  shell owns the window and should hide the system title bar and use `tokens().header` /
  `title_bar` helpers (see gaps); the gallery uses the system title bar.
- **Content states — partial.** The component layer provides the pieces for empty states
  (`hint_icon` / `hint_text` tokens, `muted`/`caption` text), loading (busy button, progress,
  disabled states) and errors (`error_text`, `danger`, destructive alert); real viewer empty /
  loading / error screens are the app role's next step. Checked at 24 px text; minimum window
  size 900×600 (gallery) / 640×400 (app) not exhaustively resized in this pass.

## 7. Gaps and NSH 0.11 API limits hit

- **Runtime whole-surface UI zoom is not exposed.** `Core::set_ui_scale` exists in `nsh-core`
  but app code can only call `set_font_scale` (text). `theme::set_ui_scale(px)` therefore maps
  the 12–32 px range onto text scaling (px / 16); spacing, radii and icons do not grow.
  Controls use minimum heights so most frames grow with text; icon glyph boxes stay at their
  size steps (12/14/16 pt) and can look small at 24–32 px text. The app's "Interface text
  size" setting should be labelled as text size; if true zoom is wanted, NSH would need to
  expose `ui_scale` to app code.
- **Theme must be known at startup for static geometry.** `set_tokens` is a queued core
  action; calling `theme::install()` in the first component body updates reactive colours after
  the first commit, but non-reactive reads (radii, fixed widths) at first build use NSH's
  default theme until a rebuild. Hence step 1: add `"theme": "crates/siv-ui/src/theme.json"`
  to the app's `nsh.json`. `set_font_family` re-applies tokens at run time and is fine
  because bindings re-run.
- **Part styles are not typed for hover/focus/disabled.** `StyleRefinement` (the closure
  argument of `track_style`, `thumb_style`, `input_style`, `popup_style` …) only supports
  `checked` / `indeterminate` state blocks; hover/focus/disabled on base parts must be class
  strings (`item_class`, `thumb_class`, `input_class`, `decrement_button_class`,
  `clear_button_class`, scrollbar `thumb_class`). Used inside `siv_ui` only; features never
  write classes.
- **One transition clock per element.** `ViewStyle` has a single transition duration/easing, so
  popups use 240 ms for both opening and leaving (the guide would prefer 360 ms in /
  240 ms out), and buttons use one 180 ms soft-settle clock for the hover wash and press
  scale (no separate 120 ms hover). Starting/ending styles exist only on popup-like surfaces
  (menu/select/combobox/tooltip/popover); dialogs animate their entrance with
  `motion().entering(..)` and exit instantly.
- **Native `alert_dialog()` cannot be themed.** `nsh_base::alert_dialog()` is the platform's
  OS alert (its look follows Windows, not the viewer's tokens). `siv_ui::alert_dialog` is an
  in-app modal on the native `dialog()` layer (own window layer above everything, focus trap,
  Escape, backdrop press, role `alertdialog`), so it looks and behaves identically in dark and
  light; it has no action-sheet form or text-input-in-alert. If a platform-native confirm is
  ever required on touch targets, that is a separate API decision.
- **Text shadow is not a reactive prop.** `text_shadow(layers)` takes resolved colours, so
  OSD shadows are applied with `style_with` reading `tokens().osd_shadow`; they follow theme
  changes reactively, but a plain `.text_shadow(..)` call would not.
- **Tooltip attachment.** Tooltips must be attached to a plain view (`view().tooltip(tip(..))`);
  attaching to a component root (e.g. a `ButtonElement`) made the bubble render beneath
  sibling content in 0.11. `icon_button` wraps its glyph in such a view that fills the square.
  Tooltips are presented in a separate native popup layer (not part of the main window
  surface, so fixed-window capture misses them; verified with a desktop screenshot).
- **Submenu placement near the window edge.** In the gallery the "Set as wallpaper" submenu
  opened past the right edge of the window when the parent menu was triggered 8 pt from the
  edge (nsh_base places submenus on the trailing side; no flip was observed). Worth an
  upstream issue or keeping context menus away from the rightmost ~220 pt.
- **Icons are glyph text, not SVG.** The repo has no icon set; `siv_ui` uses plain Unicode
  symbols (`icon()`, glyph parameters) at the text scale. They are monochrome, follow text
  colour/scale and render consistently in Segoe UI/Segoe UI Symbol on Windows 10/11, but the
  exact shapes vary by platform font. Emoji-presentation glyphs (⏸ ⏭ 🗑 …) were rejected
  during visual review because Windows rendered them in colour; a future `icons.rs` with SVG
  assets would remove the font dependency.
- **Scrollbar theme is global.** `install_scrollbars` sets one look for every scroll view and
  list (built-in bar). A single view can still opt into the platform indicator or its own
  `ScrollbarTheme` via `.scrollbar(..)`; the viewer uses the global look.
- **No drag-value control.** `nsh_base` 0.11 has `number_input` (stepper + typing) but no
  drag-to-scrub numeric widget; upstream's drag values should use `number_input` (with a
  slider where scrubbing matters) until NSH provides one.
- **Fonts.** `set_font_family` sets `font-sans` for text; the monospace family (`font-mono`)
  is still NSH's default and `siv_ui` does not expose a mono picker yet (shortcuts/numbers use
  tabular figures in the UI font).
- **Testing scope.** Visual verification was done on Windows desktop at 200 % display scale
  in dark and light; macOS/Linux and the web, a real screen-reader pass, and the
  reduced-motion toggle were not run in this round (NSH handles those at the platform layer).

## 8. Wire wave — directory tree, pixel inspector, metadata and backend dialogs

New surfaces added when the real backends were wired in (round 3); all compose `siv_ui`
controls and read `tokens()` only.

| Surface | Composition | States |
|---|---|---|
| Directory tree sidebar | `view()` column on `card` with a 1 pt `border` right hairline, 32 pt title strip (`strong` title + `caption` busy text + Ghost icon buttons ⧉ / ✕), sort header (three Ghost Small buttons Name/Size/Modified, active column `.selected` = accent fill, plus a ▴/▾ Ghost icon button), virtualized `nsh_core::element::list` (`content_padding` 4, rows recycled via `dynamic` from snapshot data, `key_at` row identity) | loading caption in the title strip, error line in `danger` under the header, empty state (`label` muted + `caption` hint), row second line "Loading…" (`caption`) or scan error (`error_text`) indented under the row; rows: twisty `icon_button` (▸ / ▾ / … while loading, or a 24 pt spacer), kind glyph in `icon_muted`, label `list_row` (hover `accent`, selected fill, inset focus ring); chevron/placeholder glyphs are plain Unicode symbols |
| Sidebar resize divider | 5 pt `view` with `cursor(ColResize)`; `hover` wash uses `accent` (shared motion preset); drag clamps 180–520 pt, width persisted in `Settings::directory_tree_embedded_panel_width` | hover wash; no animation during drag (like canvas pan) |
| Status bar | existing 24 pt `status_bar`; right slot now shows the pixel hover readout (`x, y  #RRGGBB  RGBA(r, g, b, a)`, tabular, `muted_foreground`, falls back to pointer coords) and the directory-tree toggle `icon_button` (▤, `.selected` when the sidebar is open) | readout "—, —" without a pointer, "x, y  …" while a tiled pixel is not resident |
| Pixel inspector overlay | `canvas(move || Painter::new()…)` absolute over the GPU view with `pointer_events(None)`: hover pixel cell outline (1 pt `foreground` inside a 2.5 pt `canvas` halo) and the Shift+click selection rectangle (1.5 pt / 4 pt halo) — high-contrast double stroke like upstream | no motion (follows the pointer); drawn only while hovering the image or while a selection is in progress |
| EXIF / XMP dialogs | 560 pt `modal_dialog` with fixed-height scroll body; rows = `caption` group (48 pt) + `caption` label (150 pt, truncate) + Ghost Small `button` value (click copies the value, hover wash); footer Secondary "Copy EXIF/XMP" + Primary Close | loading placeholder (muted surface, label + caption), empty placeholder + format hint, error placeholder with `error_text`, caption "Click a value to copy…" |
| Pixel-region dialog | 640 pt `modal_dialog`: summary line (`label`), format caption + large-region warning (`error_text`), scrolling swatch grid (data colours, black/white text by luminance), footer Secondary "Copy Text" (disabled until loaded) + Primary OK | loading placeholder (muted surface, label "Loading pixel data…" + hint), empty-region caption, warning line while ≥ 64 px per side |
| Copy/Cut, Wallpaper, File-association dialogs | existing `modal_dialog` layouts; seam hint boxes removed; wallpaper shows the current system wallpaper (`caption` label + 2-line `text_xs` muted path, "Querying system wallpaper…" while loading), target select rebuilt through `dynamic` when monitors arrive; associations show a status summary caption ("Registered for N of M listed formats"), per-format ✓ in `success`, Apply `.busy` + `.disabled` while a worker runs | loading captions, busy buttons, failure `modal_dialog().alert(true)` alerts (title + message + Primary OK) |

**Motion inventory additions:** rows reuse `hover_colors` 120 ms and the base button press states; the
divider hover wash uses the same 120 ms preset; the overlay, hover readout and metadata rows have no
motion (state changes are immediate, like the OSD). Dialogs keep the shared `modal_dialog` entrance.

**Finishing checklist (wire surfaces, checked on `local screenshot app-wire-*.png`, dark; light via the
same `tokens()` roles):**

- **Radius / nesting — passed.** Sidebar is a flat panel (no card radius); rows 4 pt (`radius-sm`),
  dialogs 12 pt with 6 pt controls; overlay rectangles are intentionally square (pixel-accurate cells).
- **Typography — passed.** Tree title `strong` (text-sm medium), busy/empty/status `caption` (xs),
  row label text-sm, second line xs; dialogs use the existing label/caption/error roles.
- **Spacing — passed.** Tree: 4 pt list padding, 8 pt title inset, 12 pt header fix, 16 pt per depth
  level (TREE_INDENT), 4 pt gap between twisty / glyph / label; rows 28 pt.
- **Colour — passed.** Only `tokens()`: `card`, `border`, `accent`, `foreground`, `muted_foreground`,
  `icon_muted`, `danger`, `success`, `canvas`; the overlay resolves `foreground`/`canvas` for the
  active scheme; no raw colours in the new feature code except the pixel-swatch data grid (pixel data).
- **Hover / pressed / focus — passed.** Rows: accent hover wash, muted active, selected accent fill,
  inset −2 pt ring; twisty and icon buttons: Ghost variant with shared states + focus-visible ring;
  divider hover wash; tag values are Ghost buttons with hover wash; all disabled/busy controls dim.
- **Content states — passed.** Loading (busy captions, placeholders, busy button), empty (tree, EXIF,
  XMP, pixel region), error (places error / scan error second line / metadata error / file-op and
  wallpaper alerts), success notes in the status bar.
- **Accessibility — partial.** Rows/buttons carry accessible names (`list_row` label, icon-button
  labels "Expand"/"Collapse", "Hide directory tree", "Open in new window", "Toggle directory tree");
  the overlay is decorative (pointer-events none) and the status readout carries the same values as
  text. Nothing relies on colour alone (✓ mark, captions, error text).
- **Limits.** The sidebar divider is pointer-drag only (no keyboard resize); the tree list's row
  recycle uses `dynamic` per cell (visible cells rebuilt on snapshot change — fine for dozens of rows,
  revisit if the tree grows to thousands of visible rows); icon glyphs are Unicode (no SVG icon set).

## 9. Appearance runtime (VeloFiles port)

The Appearance (Font & UI) tab and the token runtime are ported from VeloFiles (MIT, see
`THIRD-PARTY-NOTICES.md`). The palette math lives in `crates/siv-ui/src/appearance.rs`
(`build_palette`, `build_theme`, accent presets, custom-hex derivation, surface tinting,
monochrome palette, hex normalization) and is applied with `siv_ui::theme::apply_appearance`:

```rust
use siv_ui::theme::{self, Accent, Appearance, ColorStyle, Scheme, WindowBackdrop};
theme::apply_appearance(Appearance {
    scheme: Scheme::DarkGray,          // System | Light | Dark | DarkGray
    accent: Accent::Rose,              // System | Blue | Purple | Green | Orange | Rose | Slate | Custom
    custom_hex: "#e11d48".into(),
    style: ColorStyle::Ambient,        // Vibrant | Ambient | Soft | Monochrome
    backdrop: WindowBackdrop::Window,  // None (solid) | Window (Mica) | Sidebar (Mica Alt) | Popover (Acrylic)
    system_accent_hex: Some("#1179be".into()), // HKCU\...\DWM\AccentColor on a worker; None -> blue
    font_family: None,                 // None = platform UI font, Some("Consolas") = installed family
});
theme::apply_font_size(theme::FontSize::Px(14.0)); // or FontSize::System (follows OS text scale)
```

- **Base palettes** (`appearance.rs`): the VeloFiles `BASE_LIGHT`, `BASE_DARK` and
  `DARK_GRAY_SURFACE` mapped onto our tokens; their `sidebar` is our `header`, `sidebar-accent`
  our `toolbar`. Viewer-only roles (canvas, OSD, HUD, tiles, debug, scrollbars) sit alongside.
- **Accent**: six presets with light/dark `primary`, `primary-foreground`, `accent`, `ring`;
  `System` derives from the Windows accent hex (blue preset when unknown); `Custom` derives through
  `derive_accent_palette_from_hex` (darkens bright colors for light surfaces, lightens deep colors
  for dark surfaces, picks contrasting ink). `primary-hover/active`, `secondary-hover/active`,
  `destructive-hover/active`, `danger` and `selection` are derived in `finish_palette`.
- **Color style**: `Vibrant` keeps neutral surfaces; `Ambient` tints background/header/card/
  popover/secondary/muted/muted-foreground/toolbar/border/input with the accent's clamped tint;
  `Soft` uses the same tint at 35 % strength and a softened seed; `Monochrome` ignores the accent
  and uses grayscale highlights (`#18181b` light / `#f4f4f5` dark).
- **Dark gray**: the dark half of the palette uses the slate-gray surfaces (`#26282c` background,
  `#2f3237` card, `#383c42` popover, `#434850` border); the scheme still renders as dark.
- **Window backdrop**: `desktop::Backdrop` on the main window (`Window` = Mica /
  `DWMWA_SYSTEMBACKDROP_TYPE` 2, `Sidebar` = Mica Alt 4, `Popover` = Acrylic 3, `None` = 1;
  Windows 11 22H2+; older systems stay solid). Transitions are staged like VeloFiles: native
  material first behind the opaque shell, translucent tokens after ~70 ms; reversing makes the
  shell opaque first, then clears the DWM attribute. While translucent, `background` (0.72),
  `card` (0.84), `popover` (0.96), `header` (0.55), `toolbar` (0.66), `statusbar` (0.60),
  `muted` (0.62) and `secondary` (0.70) carry alpha so the sidebar, panels and bars reveal the
  material; text, borders, accents and the image `canvas` stay opaque (the image is judged against
  a stable backdrop).
- **`theme.json`** is the generated first frame for the default appearance (dark, vibrant,
  system accent → blue preset, solid); the test `theme_json_is_the_default_dark_appearance`
  keeps it equal to `build_theme(Appearance::default())`.
- **Typography**: `FontSize::Px(px)` scales by `px / 14` (presets 12/13/14/15/16/18; persisted
  values up to 32 still apply); `FontSize::System` passes `None` to `set_font_scale`. Installed
  families come from `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts` on a blocking
  worker (`app/src/system_appearance.rs`, face entries collapsed to families, deduped, sorted;
  246 families on the test machine) and apply through the `font-sans` token.
- **Settings** (`siv_core::settings::Settings`): `theme` (`dark_gray` / alias `dark-gray`),
  `accent_color`, `custom_accent_color`, `color_style`, `window_backdrop`,
  `font_size_follow_system`, with serde defaults so older YAML files load unchanged and invalid
  values normalize back to the defaults.
- **UI** (`app/src/settings_ui/appearance.rs` + `siv_ui::choice`): theme chips, accent rows
  (system hex from the registry, six preset swatches in a three-column grid, custom row with an
  inline hex editor that applies valid `#RGB`/`#RRGGBB` input live and shows an error line while
  invalid), four color-style cards with palette-preview dots, window-material chips and the
  Font & size section (reset, System default / Installed fonts chips, searchable 168 pt font list
  with specimen rows and refresh, − / badge / + stepper, size preset chips, live preview card).

**Screenshots** (captured from the running app at 200 % scaling, 1200×800 logical window):
`app-appearance-dark-gray-rose-ambient-top.png` / `-typography.png`,
`app-appearance-light-purple-vibrant-top.png` / `-typography.png`,
`app-appearance-dark-green-soft-top.png` / `-styles.png`,
`app-appearance-dark-custom-monochrome.png`,
`app-appearance-light-blue-vibrant-yahei16.png`, `app-appearance-light-fonts-picker.png`,
`app-appearance-en-dark-gray-purple-vibrant.png` (English locale),
`app-appearance-mica-dark-gray-ambient.png` (sidebar over Mica),
`app-appearance-solid-dark-gray-ambient.png` (same look, solid: sidebar pixel `#2e3a47` vs
`#2c3744` with Mica; DWM attribute 2 vs 1), `app-appearance-mica-alt-dark-purple.png`
(attribute 4), `app-appearance-acrylic-light-orange-soft.png` (attribute 3),
`app-appearance-mica-live-settings.png` (Mica chosen live in the panel),
`app-appearance-custom-hex-live-mica.png` (`#22c55e` typed live over Mica).

**Finishing checklist (Appearance tab, run against the screenshots above):**

- **Radius — passed.** Chips/cards use `radius` (6) and `radius_lg` (8), nested inputs/buttons
  use `radius` / `radius_sm` (4), dots are intentional circles (`rounded_full`).
- **Typography — passed.** text-xs / text-sm only (plus the `section_heading` eyebrow); family and
  size follow the live tokens; preview shows the active family and size; font rows render their
  own family with an "Aa 中文" specimen; counts use tabular figures.
- **Spacing — passed.** 4/8/12/16 pt gaps throughout; section = eyebrow → caption → controls
  (8 pt inside, 16 pt between sections); card padding 12, chips padding 10×2, picker padding 8.
- **Alignment — passed.** Every section starts on the same content spine; accent swatches form
  a 3 × 2 grid with equal widths (122 pt) and 8 pt gaps; color-style cards and the system/custom
  rows span the full content width; the size stepper and badge are end-aligned; the preview card
  shares the cards' 12 pt inset.
- **Color and surfaces — passed.** Feature code uses only `tokens()` and `siv_ui::choice`
  controls (no raw colors; accent preview dots come from `theme::accent_swatch` /
  `theme::style_swatches`); selected = accent wash + primary border + ✓; error = `danger`;
  monochrome note is muted caption; light and dark both checked.
- **Hover / pressed / focus — passed.** Chips, swatch rows, cards, font rows and buttons use
  `motion::hover_colors` with accent/muted washes and press scale; focus-visible uses the ring
  token (+2 pt outside, −2 pt inset on scrolling font rows); disabled controls dim to 0.45.
- **Other states — passed.** Selected (✓ + wash), disabled (reset and refresh), loading
  ("正在读取系统已安装字体…"), empty ("未找到包含…的系统字体。"), invalid hex error, custom
  editor open state; the picker expands inline under the chips.
- **Accessibility — partial notes.** Chips/cards/rows are `nsh_base::button`s (role, accessible
  name from the label); swatch dots are decorative; the badge/counter is visible text. The 246
  font rows are created at once inside the scroll area (NSH `each` without virtualisation) —
  cheap, but noted for very large font collections.
- **Platforms — desktop passed.** Windows 11 backdrop materials verified live (DWM attribute
  2/3/4/1); fonts and the system accent are read from the registry off the engine thread.