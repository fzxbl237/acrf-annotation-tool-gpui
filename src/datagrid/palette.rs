//! Theme-derived grid palette and shared visual helpers (row backgrounds,
//! pinned-column seams, scrollbar metrics, icons, tags, checkboxes, menu items).

use gpui_icons::{LucideIcon, lucide};
use gpui_kit::{prelude::*, *};
use gpuicn::theme::{ThemeMode, UiTheme};

use super::GridLayout;

const SUBTLE: u32 = 0xf5f5f5;
const HIGHLIGHTED_BG: u32 = 0xfff1b8;
const HIGHLIGHTED_HOVER_BG: u32 = 0xffeb9e;
const HIGHLIGHTED_SELECTED_BG: u32 = 0xffe484;
const SEARCH_FILL: u32 = 0xfff3b0;
const CURRENT_SEARCH_FILL: u32 = 0xffe082;
const ERROR_ACCENT: u32 = 0xff4d4f;
const ERROR_FILL: u32 = 0xfff2f0;
const ERROR_TEXT: u32 = 0xcf1322;
const SUCCESS_FILL: u32 = 0xf6ffed;
const SUCCESS_TEXT: u32 = 0x389e0d;
const INFO_FILL: u32 = 0xe6f4ff;
const INFO_TEXT: u32 = 0x0958d9;

pub(super) struct GridPalette {
    pub surface: Rgba,
    pub header_bg: Rgba,
    pub header_text: Rgba,
    pub text: Rgba,
    pub muted_text: Rgba,
    pub border: Rgba,
    pub divider: Rgba,
    pub hover_bg: Rgba,
    pub selected_bg: Rgba,
    pub highlighted_bg: Rgba,
    pub highlighted_hover_bg: Rgba,
    pub highlighted_selected_bg: Rgba,
    pub search_fill: Rgba,
    pub current_search_fill: Rgba,
    pub error_accent: Rgba,
    pub error_fill: Rgba,
    pub error_text: Rgba,
    pub link: Rgba,
    pub scrollbar_track: Rgba,
    pub scrollbar_thumb: Rgba,
    pub popover: Rgba,
    pub popover_fg: Rgba,
    pub accent: Rgba,
    pub dark: bool,
}

impl GridPalette {
    pub fn from_theme(theme: &UiTheme) -> Self {
        let dark = theme.mode == ThemeMode::Dark;
        if dark {
            Self {
                surface: theme.colors.card,
                header_bg: theme.colors.muted,
                header_text: theme.colors.foreground,
                text: theme.colors.foreground,
                muted_text: theme.colors.muted_foreground,
                border: theme.colors.border,
                divider: theme.colors.border,
                hover_bg: theme.colors.accent.opacity(0.6),
                selected_bg: theme.colors.primary.opacity(0.22),
                highlighted_bg: rgba(0x854d0e44),
                highlighted_hover_bg: rgba(0x854d0e66),
                highlighted_selected_bg: rgba(0xa1620780),
                search_fill: rgba(0xca8a0444),
                current_search_fill: rgba(0xeab30877),
                error_accent: theme.colors.destructive,
                error_fill: theme.colors.destructive.opacity(0.18),
                error_text: theme.colors.destructive,
                link: theme.colors.primary,
                scrollbar_track: theme.colors.muted.opacity(0.5),
                scrollbar_thumb: theme.colors.muted_foreground.opacity(0.45),
                popover: theme.colors.popover,
                popover_fg: theme.colors.popover_foreground,
                accent: theme.colors.accent,
                dark: true,
            }
        } else {
            Self {
                surface: theme.colors.card,
                header_bg: theme.colors.muted.opacity(0.65),
                header_text: theme.colors.foreground,
                text: theme.colors.foreground,
                muted_text: theme.colors.muted_foreground,
                border: theme.colors.border,
                divider: theme.colors.border.opacity(0.85),
                hover_bg: theme.colors.muted.opacity(0.75),
                selected_bg: theme.colors.primary.opacity(0.10),
                highlighted_bg: rgb(HIGHLIGHTED_BG),
                highlighted_hover_bg: rgb(HIGHLIGHTED_HOVER_BG),
                highlighted_selected_bg: rgb(HIGHLIGHTED_SELECTED_BG),
                search_fill: rgb(SEARCH_FILL),
                current_search_fill: rgb(CURRENT_SEARCH_FILL),
                error_accent: rgb(ERROR_ACCENT),
                error_fill: rgb(ERROR_FILL),
                error_text: rgb(ERROR_TEXT),
                link: theme.colors.primary,
                scrollbar_track: theme.colors.muted.opacity(0.6),
                scrollbar_thumb: theme.colors.muted_foreground.opacity(0.35),
                popover: theme.colors.popover,
                popover_fg: theme.colors.popover_foreground,
                accent: theme.colors.accent,
                dark: false,
            }
        }
    }

    pub fn row_bg(&self, highlighted: bool, selected: bool, hovered: bool) -> Rgba {
        if highlighted {
            if selected {
                self.highlighted_selected_bg
            } else if hovered {
                self.highlighted_hover_bg
            } else {
                self.highlighted_bg
            }
        } else if selected {
            self.selected_bg
        } else if hovered {
            self.hover_bg
        } else {
            self.surface
        }
    }
}

pub(super) struct ScrollbarMetrics {
    pub track: f64,
    pub thumb: f64,
    pub travel: f64,
    pub offset: f64,
}

impl ScrollbarMetrics {
    pub fn compute(viewport: f64, content: f64, scroll: f64, max_scroll: f64, bar_size: f64) -> Self {
        let track = (viewport - bar_size).max(1.);
        let thumb = if content <= 0. {
            track
        } else {
            (track * viewport / content).clamp(24f64.min(track), track)
        };
        let travel = (track - thumb).max(1.);
        let offset = if max_scroll > 0. {
            (scroll / max_scroll * travel).clamp(0., travel)
        } else {
            0.
        };
        Self { track, thumb, travel, offset }
    }
}

pub(super) fn append_pinned_seams(
    mut container: Stateful<Div>,
    layout: &GridLayout,
    scroll_x: f64,
    pal: &GridPalette,
) -> Stateful<Div> {
    let scroll_left = layout.left_width;
    let show_left_seam = layout.left_width > 0. && scroll_x > 0.5;
    let show_right_seam = layout.right_width > 0. && scroll_x < layout.max_scroll_x() - 0.5;
    if show_left_seam {
        container = container
            .child(
                div()
                    .absolute()
                    .left(px(scroll_left as f32))
                    .top_0()
                    .w(px(1.))
                    .h_full()
                    .bg(pal.border),
            )
            .child(
                div()
                    .absolute()
                    .left(px((scroll_left + 1.) as f32))
                    .top_0()
                    .w(px(4.))
                    .h_full()
                    .bg(pal.border.opacity(0.25)),
            );
    }
    if show_right_seam {
        let seam_x = (layout.viewport_width - layout.right_width).max(0.);
        container = container
            .child(
                div()
                    .absolute()
                    .left(px((seam_x - 4.).max(0.) as f32))
                    .top_0()
                    .w(px(4.))
                    .h_full()
                    .bg(pal.border.opacity(0.25)),
            )
            .child(
                div()
                    .absolute()
                    .left(px((seam_x - 1.).max(0.) as f32))
                    .top_0()
                    .w(px(1.))
                    .h_full()
                    .bg(pal.border),
            );
    }
    container
}

pub(super) fn grid_icon(icon: LucideIcon, size: f32, color: Rgba) -> Svg {
    lucide(icon).size(px(size)).flex_shrink_0().text_color(color)
}

pub(super) fn grid_btn_content(icon: LucideIcon, label: impl Into<SharedString>, color: Rgba) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(4.))
        .child(grid_icon(icon, 12., color))
        .child(label.into())
}

pub(super) fn tag_colors(kind: &str, dark: bool) -> (Rgba, Rgba) {
    match (kind.to_lowercase().as_str(), dark) {
        ("header", false) => (rgb(INFO_FILL), rgb(INFO_TEXT)),
        ("header", true) => (rgba(0x1d4ed833), rgb(0x93c5fd)),
        ("variable", false) => (rgb(SUCCESS_FILL), rgb(SUCCESS_TEXT)),
        ("variable", true) => (rgba(0x15803d33), rgb(0x86efac)),
        ("value", false) => (rgb(0xfff7e6), rgb(0xd46b08)),
        ("value", true) => (rgba(0xb4530933), rgb(0xfcd34d)),
        (_, false) => (rgb(SUBTLE), rgb(0x595959)),
        (_, true) => (rgba(0x52525b44), rgb(0xd4d4d8)),
    }
}

pub(super) fn clean(text: &str) -> String {
    text.replace(['\r', '\n'], " ")
}

pub(super) fn menu_item(
    id: impl Into<ElementId>,
    icon: LucideIcon,
    label: impl Into<SharedString>,
    enabled: bool,
    pal: &GridPalette,
    theme: &UiTheme,
    action: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let fg = if enabled { pal.popover_fg } else { pal.muted_text };
    let icon_fg = if enabled { pal.muted_text } else { pal.muted_text.opacity(0.6) };
    let hover_bg = pal.accent;
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(8.))
        .h(px(28.))
        .mx(px(4.))
        .px(px(8.))
        .rounded(theme.radius.sm)
        .text_size(px(12.))
        .text_color(fg)
        .when(enabled, |d| {
            d.cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_click(action)
        })
        .child(grid_icon(icon, 13., icon_fg))
        .child(label.into())
}

pub(super) fn checkbox_box(checked: bool, indeterminate: bool, theme: &UiTheme) -> Div {
    let active = checked || indeterminate;
    div()
        .flex_none()
        .w(px(15.))
        .h(px(15.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .border_1()
        .border_color(if active { theme.colors.primary } else { theme.control().border })
        .bg(if active { theme.colors.primary } else { theme.control().background })
        .when(checked, |d| d.child(grid_icon(LucideIcon::Check, 11., theme.colors.primary_foreground)))
        .when(!checked && indeterminate, |d| d.child(grid_icon(LucideIcon::Minus, 11., theme.colors.primary_foreground)))
}
