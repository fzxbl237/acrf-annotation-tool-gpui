//! Transient popups, menus, column chooser, AutoComplete list, and batch adjust dialog.

use gpui_icons::LucideIcon;
use gpui_kit::{prelude::*, *};
use gpuicn::{
    button::{Button, ButtonSize, ButtonVariant},
    input::Input,
    separator::Separator,
    theme::UiTheme,
};

use crate::model::SHAPES;

use super::{
    ActivePopup, AdjustDialog, AdjustOp, ComboPopup, ContextMenu, FilterMatchMode, FilterPopup,
    GridView, ROW_HEIGHT, STATUS_BAR_HEIGHT,
    palette::{GridPalette, checkbox_box, clean, grid_btn_content, grid_icon, menu_item},
    view::{SUGGEST_ITEM_HEIGHT, SUGGEST_VISIBLE},
};

fn popup_at(
    x: f64,
    y: f64,
    body_top: f64,
    width: f64,
    est_height: f64,
    viewport_w: f64,
    panel_h: f64,
    theme: &UiTheme,
) -> Div {
    let left = x.max(4.).min((viewport_w - width - 4.).max(4.));
    let raw_top = body_top + y;
    let flipped = if raw_top + est_height > panel_h - 4. && raw_top - est_height >= 4. {
        raw_top - est_height
    } else {
        raw_top
    };
    let max_top = (panel_h - est_height - 4.).max(4.);
    let top = flipped.clamp(4., max_top);
    div()
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .absolute()
        .left(px(left as f32))
        .top(px(top as f32))
        .w(px(width as f32))
        .bg(theme.colors.popover)
        .text_color(theme.colors.popover_foreground)
        .border_1()
        .border_color(theme.colors.border)
        .rounded(theme.radius.lg)
        .shadow(theme.shadows.lg.to_vec())
}

impl GridView {
    pub(super) fn backdrop(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        div()
            .id("grid-popup-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.close_popups(window, cx)))
            .on_mouse_down(MouseButton::Right, cx.listener(|this, _, window, cx| this.close_popups(window, cx)))
    }

    pub(super) fn render_suggestions(
        &self,
        x: f64,
        y: f64,
        cell_w: f64,
        body_top: f64,
        theme: &UiTheme,
        pal: &GridPalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let len = self.state.suggestions.len();
        let start = self.state.suggest_scroll.min(len.saturating_sub(SUGGEST_VISIBLE));
        let end = (start + SUGGEST_VISIBLE).min(len);
        let shown = end - start;
        let height = shown as f64 * SUGGEST_ITEM_HEIGHT + 8.;
        let width = cell_w.max(380.).min((self.state.viewport_w - 8.).max(220.));
        let left = x.max(4.).min((self.state.viewport_w - width - 4.).max(4.));
        let below = self.state.viewport_h - (y + ROW_HEIGHT);
        let top = if below >= height.min(120.) { y + ROW_HEIGHT } else { (y - height).max(0.) };
        let mut list = div().id("suggest-list").flex().flex_col().py(px(4.));
        let hover_bg = pal.accent;
        for index in start..end {
            let Some(item) = self.state.suggestions.get(index) else { continue; };
            let active = self.state.suggest_index == Some(index);
            let mut row = div()
                .id(("suggest-item", index))
                .flex()
                .items_center()
                .gap(px(8.))
                .h(px(SUGGEST_ITEM_HEIGHT as f32))
                .mx(px(4.))
                .px(px(8.))
                .rounded(theme.radius.sm)
                .text_size(px(12.))
                .cursor_pointer()
                .when(active, |d| d.bg(pal.selected_bg))
                .hover(move |s| s.bg(hover_bg))
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, window, cx| {
                    this.accept_suggestion(index, window, cx);
                    cx.stop_propagation();
                }))
                .child(div().flex_none().text_color(pal.popover_fg).child(clean(&item.content)));
            if let Some(description) = &item.description {
                row = row.child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_color(pal.muted_text)
                        .text_size(px(11.))
                        .child(clean(description)),
                );
            }
            list = list.child(row);
        }
        let max_scroll = len.saturating_sub(SUGGEST_VISIBLE);
        div()
            .id("suggest-popup")
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .absolute()
            .left(px(left as f32))
            .top(px((body_top + top) as f32))
            .w(px(width as f32))
            .h(px(height as f32))
            .overflow_hidden()
            .bg(pal.popover)
            .border_1()
            .border_color(pal.border)
            .rounded(theme.radius.lg)
            .shadow(theme.shadows.lg.to_vec())
            .on_scroll(cx.listener(move |this, e: &ScrollEvent, _, cx| {
                let step = match e.delta {
                    ScrollDelta::Pixels(p) => if f32::from(p.y) < 0. { 1 } else { -1 },
                    ScrollDelta::Lines(p) => if p.y < 0. { 1 } else { -1 },
                };
                let next = (this.state.suggest_scroll as i32 + step).clamp(0, max_scroll as i32) as usize;
                if next != this.state.suggest_scroll {
                    this.state.suggest_scroll = next;
                    cx.notify();
                }
                cx.stop_propagation();
            }))
            .child(list)
    }

    pub(super) fn render_popup(
        &self,
        popup: &ActivePopup,
        body_top: f64,
        panel_h: f64,
        theme: &UiTheme,
        pal: &GridPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match popup {
            ActivePopup::Context(menu) => self.render_context_menu(menu, body_top, panel_h, theme, pal, cx).into_any_element(),
            ActivePopup::Header(x, y) => self.render_header_menu((*x, *y), body_top, panel_h, theme, pal, cx).into_any_element(),
            ActivePopup::ColumnChooser => self.render_column_chooser(body_top, panel_h, theme, pal, cx).into_any_element(),
            ActivePopup::Combo(combo) => self.render_combo_popup(combo, body_top, panel_h, theme, pal, cx).into_any_element(),
            ActivePopup::Filter(filter) => self.render_filter_popup(filter, body_top, panel_h, theme, pal, cx).into_any_element(),
            ActivePopup::Adjust(dialog) => self.render_adjust_dialog(dialog, theme, pal, cx).into_any_element(),
        }
    }

    fn render_context_menu(
        &self,
        menu: &ContextMenu,
        body_top: f64,
        panel_h: f64,
        theme: &UiTheme,
        pal: &GridPalette,
        cx: &mut Context<Self>,
    ) -> Div {
        let highlighted = self.rows.get(menu.source).is_some_and(|r| r.is_highlighted);
        let editable = !self.read_only;
        let has_targets = editable && !self.state.selected.is_empty();
        let error_hover = theme.control().destructive_background;
        let mut m = popup_at(menu.x, menu.y, body_top, 196., 208., self.state.viewport_w, panel_h, theme)
            .flex()
            .flex_col()
            .py(px(4.))
            .child(menu_item("menu-copy", LucideIcon::Copy, "复制", editable, pal, theme, cx.listener(|this, _, _, cx| {
                if let Some(ActivePopup::Context(m)) = this.state.popup.take() {
                    this.popup_sub = None;
                    this.copy_row(m.source, cx);
                }
            })))
            .child(menu_item("menu-uppercase", LucideIcon::CaseSensitive, "大写", editable, pal, theme, cx.listener(|this, _, _, cx| {
                if let Some(ActivePopup::Context(m)) = this.state.popup.take() {
                    this.popup_sub = None;
                    this.uppercase_targets(m.source, cx);
                }
            })))
            .child(menu_item(
                "menu-highlight",
                LucideIcon::Highlighter,
                if highlighted { "取消高亮" } else { "高亮" },
                editable,
                pal,
                theme,
                cx.listener(|this, _, _, cx| {
                    if let Some(ActivePopup::Context(m)) = this.state.popup.take() {
                        this.popup_sub = None;
                        this.toggle_highlight(m.source, cx);
                    }
                }),
            ))
            .child(div().h(px(1.)).bg(pal.divider).my(px(4.)))
            .child(menu_item("menu-adjust-x", LucideIcon::SlidersHorizontal, "批量修改选中行 X", has_targets, pal, theme, cx.listener(|this, _, window, cx| {
                if let Some(ActivePopup::Context(m)) = this.state.popup.take() {
                    let ids = this.context_target_ids(m.source);
                    this.open_adjust(AdjustOp::X, ids, window, cx);
                }
            })))
            .child(menu_item("menu-adjust-y", LucideIcon::SlidersHorizontal, "批量修改选中行 Y", has_targets, pal, theme, cx.listener(|this, _, window, cx| {
                if let Some(ActivePopup::Context(m)) = this.state.popup.take() {
                    let ids = this.context_target_ids(m.source);
                    this.open_adjust(AdjustOp::Y, ids, window, cx);
                }
            })))
            .child(div().h(px(1.)).bg(pal.divider).my(px(4.)));
        let delete_fg = if has_targets { pal.error_text } else { pal.muted_text };
        m = m.child(
            div()
                .id("menu-delete")
                .flex()
                .items_center()
                .gap(px(8.))
                .h(px(28.))
                .mx(px(4.))
                .px(px(8.))
                .rounded(theme.radius.sm)
                .text_size(px(12.))
                .text_color(delete_fg)
                .when(has_targets, |d| {
                    d.cursor_pointer()
                        .hover(move |s| s.bg(error_hover))
                        .on_click(cx.listener(|this, _, _, cx| this.delete_selected(cx)))
                })
                .child(grid_icon(LucideIcon::Trash2, 13., delete_fg))
                .child("删除"),
        );
        m
    }

    fn render_header_menu(
        &self,
        anchor: (f64, f64),
        body_top: f64,
        panel_h: f64,
        theme: &UiTheme,
        pal: &GridPalette,
        cx: &mut Context<Self>,
    ) -> Div {
        popup_at(anchor.0, anchor.1, body_top, 176., 72., self.state.viewport_w, panel_h, theme)
            .flex()
            .flex_col()
            .py(px(4.))
            .child(menu_item("header-columns", LucideIcon::Columns3, "列选择", true, pal, theme, cx.listener(|this, _, _, cx| {
                this.popup_sub = None;
                this.state.popup = Some(ActivePopup::ColumnChooser);
                cx.notify();
            })))
            .child(menu_item("header-clear-filters", LucideIcon::FunnelX, "取消所有筛选", true, pal, theme, cx.listener(|this, _, window, cx| {
                this.clear_all_filters(window, cx);
            })))
    }

    fn render_column_chooser(
        &self,
        body_top: f64,
        panel_h: f64,
        theme: &UiTheme,
        pal: &GridPalette,
        cx: &mut Context<Self>,
    ) -> Div {
        let x = (self.state.viewport_w - 236.).max(4.);
        let hover_bg = pal.accent;
        let mut list = div()
            .id("column-chooser-list")
            .flex()
            .flex_col()
            .py(px(4.))
            .max_h(px(300.))
            .overflow_y_scroll();
        for (i, column) in self.state.columns.iter().enumerate() {
            let visible = column.visible;
            list = list.child(
                div()
                    .id(("col-choose", i))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(26.))
                    .mx(px(4.))
                    .px(px(8.))
                    .rounded(theme.radius.sm)
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_column(i, cx)))
                    .child(checkbox_box(visible, false, theme))
                    .child(div().truncate().child(column.header)),
            );
        }
        let est_h = (self.state.columns.len() as f64 * 26. + 44.).min(340.);
        popup_at(x, 0., body_top, 232., est_h, self.state.viewport_w, panel_h, theme)
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .px(px(12.))
                    .py(px(8.))
                    .border_b_1()
                    .border_color(pal.divider)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("列选择"),
            )
            .child(list)
    }

    fn render_combo_popup(
        &self,
        popup: &ComboPopup,
        body_top: f64,
        panel_h: f64,
        theme: &UiTheme,
        pal: &GridPalette,
        cx: &mut Context<Self>,
    ) -> Div {
        let hover_bg = pal.accent;
        let mut list = div().flex().flex_col().py(px(4.));
        for (i, shape) in SHAPES.iter().enumerate() {
            let selected = popup.selected == *shape;
            list = list.child(
                div()
                    .id(("combo-item", i))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h(px(26.))
                    .mx(px(4.))
                    .px(px(8.))
                    .rounded(theme.radius.sm)
                    .cursor_pointer()
                    .when(selected, |d| d.bg(pal.selected_bg))
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(cx.listener(move |this, _, window, cx| this.choose_combo(shape, window, cx)))
                    .child(div().w(px(14.)).flex().items_center().justify_center().when(selected, |d| {
                        d.child(grid_icon(LucideIcon::Check, 12., pal.link))
                    }))
                    .child(div().child(*shape)),
            );
        }
        let est_h = SHAPES.len() as f64 * 26. + 8.;
        popup_at(popup.x, popup.y, body_top, 168., est_h, self.state.viewport_w, panel_h, theme).child(list)
    }

    fn render_filter_popup(
        &self,
        popup: &FilterPopup,
        body_top: f64,
        panel_h: f64,
        theme: &UiTheme,
        pal: &GridPalette,
        cx: &mut Context<Self>,
    ) -> Div {
        let tri = popup.all_visible_checked();
        let hover_bg = pal.accent;
        let mut modes = div().flex().flex_wrap().gap(px(4.)).px(px(10.));
        for (i, mode) in FilterMatchMode::ALL.iter().enumerate() {
            let active = popup.match_mode == *mode;
            modes = modes.child(
                div()
                    .id(("filter-mode", i))
                    .px(px(7.))
                    .py(px(2.))
                    .rounded(theme.radius.sm)
                    .border_1()
                    .border_color(if active { pal.link } else { pal.border })
                    .bg(if active { pal.selected_bg } else { pal.surface })
                    .text_color(if active { pal.link } else { pal.text })
                    .text_size(px(11.))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.set_filter_mode(*mode, cx)))
                    .child(mode.label()),
            );
        }
        const FILTER_VISIBLE: usize = 8;
        let total_filtered = popup.filtered.len();
        let max_scroll = total_filtered.saturating_sub(FILTER_VISIBLE);
        let start = popup.scroll.min(max_scroll);
        let end = (start + FILTER_VISIBLE).min(total_filtered);
        let mut list = div()
            .id("filter-value-list")
            .flex()
            .flex_col()
            .py(px(4.))
            .max_h(px(200.))
            .overflow_hidden()
            .on_scroll(cx.listener(move |this, e: &ScrollEvent, _, cx| {
                if let Some(ActivePopup::Filter(p)) = &mut this.state.popup {
                    let step = match e.delta {
                        ScrollDelta::Pixels(pt) => if f32::from(pt.y) < 0. { 2 } else { -2 },
                        ScrollDelta::Lines(pt) => if pt.y < 0. { 2 } else { -2 },
                    };
                    let max_s = p.filtered.len().saturating_sub(FILTER_VISIBLE);
                    let next = (p.scroll as i32 + step).clamp(0, max_s as i32) as usize;
                    if next != p.scroll {
                        p.scroll = next;
                        cx.notify();
                    }
                }
                cx.stop_propagation();
            }));
        if total_filtered == 0 {
            list = list.child(div().px(px(10.)).py(px(6.)).text_color(pal.muted_text).child("没有匹配的值"));
        }
        for &val_idx in &popup.filtered[start..end] {
            let Some((value, key)) = popup.values.get(val_idx) else { continue; };
            let checked = popup.checked.contains(key);
            let display = if value.is_empty() { "(空白)".to_string() } else { clean(value) };
            let toggle_key = key.clone();
            list = list.child(
                div()
                    .id(("filter-item", val_idx))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(24.))
                    .mx(px(4.))
                    .px(px(6.))
                    .rounded(theme.radius.sm)
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_filter_value(&toggle_key, cx)))
                    .child(checkbox_box(checked, false, theme))
                    .child(div().min_w_0().flex_1().truncate().child(display)),
            );
        }
        let est_h = (end - start).max(1) as f64 * 24. + 176.;
        popup_at(popup.x, popup.y, body_top, 286., est_h, self.state.viewport_w, panel_h, theme)
            .flex()
            .flex_col()
            .gap(px(6.))
            .py(px(8.))
            .child(div().px(px(10.)).child(Input::new(&popup.search_input).aria_label("筛选值").h(px(26.)).text_size(px(12.))))
            .child(modes)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(10.))
                    .child(
                        Button::new("filter-sort-asc")
                            .variant(ButtonVariant::Outline)
                            .size(ButtonSize::Xs)
                            .aria_label("升序排序")
                            .on_click(cx.listener(|this, _, _, cx| this.sort_filter_values(true, cx)))
                            .child(grid_btn_content(LucideIcon::ArrowUp, "A-Z", theme.colors.foreground)),
                    )
                    .child(
                        Button::new("filter-sort-desc")
                            .variant(ButtonVariant::Outline)
                            .size(ButtonSize::Xs)
                            .aria_label("降序排序")
                            .on_click(cx.listener(|this, _, _, cx| this.sort_filter_values(false, cx)))
                            .child(grid_btn_content(LucideIcon::ArrowDown, "Z-A", theme.colors.foreground)),
                    ),
            )
            .child(
                div()
                    .id("filter-select-all")
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(26.))
                    .px(px(10.))
                    .border_t_1()
                    .border_b_1()
                    .border_color(pal.divider)
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_filter_all(cx)))
                    .child(checkbox_box(tri == Some(true), tri.is_none(), theme))
                    .child("全选"),
            )
            .child(list)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .child(
                        Button::new("filter-clear")
                            .variant(ButtonVariant::Ghost)
                            .size(ButtonSize::Xs)
                            .label("清除")
                            .on_click(cx.listener(|this, _, window, cx| this.clear_filter_popup(window, cx))),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("filter-ok")
                            .variant(ButtonVariant::Default)
                            .size(ButtonSize::Xs)
                            .label("确定")
                            .on_click(cx.listener(|this, _, window, cx| this.apply_filter(window, cx))),
                    ),
            )
    }

    fn render_adjust_dialog(
        &self,
        dialog: &AdjustDialog,
        theme: &UiTheme,
        pal: &GridPalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let left = ((self.state.viewport_w - 340.) / 2.).max(12.);
        let _ = STATUS_BAR_HEIGHT;
        div()
            .id("adjust-backdrop")
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(theme.colors.overlay)
            .child(
                div()
                    .absolute()
                    .left(px(left as f32))
                    .top(px(80.))
                    .w(px(340.))
                    .bg(theme.colors.card)
                    .text_color(theme.colors.card_foreground)
                    .border_1()
                    .border_color(theme.colors.border)
                    .rounded(theme.radius.xl)
                    .shadow(theme.shadows.lg.to_vec())
                    .p(px(18.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(dialog.op.title()))
                    .child(div().text_color(pal.muted_text).text_size(px(12.)).child(format!("将作用于 {} 行", dialog.targets.len())))
                    .child(Separator::new("sep-adjust"))
                    .child(div().text_color(pal.muted_text).text_size(px(12.)).child("输入坐标偏移量（整数，可为负数）："))
                    .child(Input::new(&dialog.input).aria_label("坐标偏移量").h(px(30.)).text_size(px(12.)))
                    .when(!dialog.error.is_empty(), |d| {
                        d.child(div().text_color(pal.error_text).text_size(px(12.)).child(dialog.error.clone()))
                    })
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .pt(px(4.))
                            .child(
                                Button::new("adjust-cancel")
                                    .variant(ButtonVariant::Outline)
                                    .size(ButtonSize::Sm)
                                    .label("取消")
                                    .on_click(cx.listener(|this, _, window, cx| this.cancel_adjust(window, cx))),
                            )
                            .child(
                                Button::new("adjust-ok")
                                    .variant(ButtonVariant::Default)
                                    .size(ButtonSize::Sm)
                                    .label("确定")
                                    .on_click(cx.listener(|this, _, window, cx| this.confirm_adjust(window, cx))),
                            ),
                    ),
            )
    }
}
