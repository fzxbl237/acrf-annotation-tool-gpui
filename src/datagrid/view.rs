//! GPUI rendering for the annotation grid (`GridView`).

use std::cell::Cell;
use std::rc::Rc;

use gpui_icons::LucideIcon;
use gpui_kit::{prelude::*, *};
use gpuicn::{
    badge::{Badge, BadgeVariant},
    button::{Button, ButtonSize, ButtonVariant},
    empty::{Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyMediaVariant, EmptyTitle},
    input::{Input, InputEvent, InputState},
    theme::UiTheme,
    tooltip::{AnchoredTooltip as _, text_tooltip},
};

use crate::model::Row;

use super::{
    ActivePopup, CellVal, ColKind, GridState, HEADER_HEIGHT, ROW_HEIGHT, Region,
    SEARCH_BAR_HEIGHT, STATUS_BAR_HEIGHT, cell_error,
    palette::{
        GridPalette, ScrollbarMetrics, append_pinned_seams, checkbox_box, clean, grid_btn_content,
        grid_icon, tag_colors,
    },
};

pub(super) const RESIZE_HANDLE: f64 = 5.;
pub(super) const FILTER_ZONE: f64 = 24.;
pub(super) const SCROLLBAR: f64 = 10.;
pub(super) const REPLACE_BAR_HEIGHT: f64 = 34.;
pub(super) const SUGGEST_ITEM_HEIGHT: f64 = 30.;
pub(super) const SUGGEST_VISIBLE: usize = 7;

#[derive(Clone, Debug)]
pub enum GridEvent {
    /// Rows were mutated by an in-grid action. `record` asks the host to
    /// snapshot undo history before replacing its rows.
    RowsChanged { rows: Vec<Row>, record: bool, message: String },
    /// Active/selected row changed. `source` is the source row index.
    SelectionChanged { source: Option<usize> },
    Undo,
    Redo,
    Message { text: String, error: bool },
    /// Host should query AutoComplete suggestions for the annotation editor.
    Suggest { seq: u64, context: String },
}

pub struct GridView {
    pub state: GridState,
    pub rows: Vec<Row>,
    pub chinese: bool,
    pub(super) read_only: bool,
    pub(super) focus: FocusHandle,
    pub(super) body_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub(super) header_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub(super) search_input: Entity<InputState>,
    pub(super) replace_input: Entity<InputState>,
    pub(super) replace_open: bool,
    pub(super) edit_sub: Option<Subscription>,
    pub(super) popup_sub: Option<Subscription>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<GridEvent> for GridView {}

impl GridView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder("搜索…"));
        let replace_input = cx.new(|cx| InputState::new(window, cx).placeholder("替换为…"));
        let search_sub = cx.subscribe_in(&search_input, window, |this, entity, event, window, cx| match event {
            InputEvent::Change => {
                let query = entity.read(cx).value().to_string();
                this.state.set_search(&this.rows, query);
                if matches!(this.state.popup, Some(ActivePopup::Filter(_))) {
                    this.state.popup = None;
                    this.popup_sub = None;
                }
                this.emit_selection(cx);
                cx.notify();
            }
            InputEvent::PressEnter { shift, .. } => this.step_search(!*shift, window, cx),
            _ => {}
        });
        let replace_sub = cx.subscribe_in(&replace_input, window, |this, _, event, _window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.replace_one(cx);
            }
        });
        Self {
            state: GridState::new(),
            rows: Vec::new(),
            chinese: false,
            read_only: false,
            focus: cx.focus_handle(),
            body_bounds: Rc::new(Cell::new(Bounds::default())),
            header_bounds: Rc::new(Cell::new(Bounds::default())),
            search_input,
            replace_input,
            replace_open: false,
            edit_sub: None,
            popup_sub: None,
            _subs: vec![search_sub, replace_sub],
        }
    }

    fn paint_order(&self) -> Vec<usize> {
        let mut cols = self.state.visible_columns();
        cols.sort_by_key(|&c| match self.state.layout.regions.get(c) {
            Some(Region::Scrollable) => 0u8,
            Some(Region::LeftPinned) => 1,
            _ => 2,
        });
        cols
    }

    fn cell_element(
        &self,
        view_row: usize,
        source: usize,
        col: usize,
        x: f64,
        w: f64,
        row_selected: bool,
        row_hover: bool,
        theme: &UiTheme,
        pal: &GridPalette,
    ) -> Div {
        let st = &self.state;
        let Some(column) = st.columns.get(col) else {
            return div();
        };
        let Some(row) = self.rows.get(source) else {
            return div();
        };
        let key = column.key;
        let selected = row_selected && st.selected.contains(&(view_row, col));
        let mut bg = pal.row_bg(row.is_highlighted, selected, row_hover);
        let error = cell_error(row, key);
        let search = st.search_cell_state(view_row, col);
        if error.is_some() {
            bg = pal.error_fill;
        }
        if let Some(current) = search {
            bg = if current { pal.current_search_fill } else { pal.search_fill };
        }
        let mut cell = div()
            .absolute()
            .left(px(x as f32))
            .top_0()
            .w(px(w as f32))
            .h(px(ROW_HEIGHT as f32))
            .bg(bg)
            .border_r_1()
            .border_b_1()
            .border_color(pal.divider)
            .overflow_hidden()
            .flex()
            .items_center();
        if st.current == Some((view_row, col)) && st.editing.is_none() {
            cell = cell.border_1().border_color(pal.link);
        }
        if error.is_some() {
            cell = cell
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .w(px(2.))
                        .h_full()
                        .bg(pal.error_accent),
                )
                .child(
                    div()
                        .flex_none()
                        .pl(px(7.))
                        .flex()
                        .items_center()
                        .child(grid_icon(LucideIcon::CircleAlert, 14., pal.error_accent)),
                );
        }
        let display_text = if matches!(column.kind, ColKind::Checkbox) {
            String::new()
        } else {
            clean(&key.display(row))
        };
        let content = match column.kind {
            ColKind::Checkbox => {
                let checked = matches!(key.value(row), CellVal::Bool(true));
                div().w_full().flex().justify_center().child(checkbox_box(checked, false, theme))
            }
            ColKind::Tag => {
                let (fill, fg) = tag_colors(&row.kind, pal.dark);
                div()
                    .px(px(6.))
                    .child(
                        div()
                            .px(px(7.))
                            .py(px(1.))
                            .rounded(px(9999.))
                            .bg(fill)
                            .text_color(fg)
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .truncate()
                            .child(display_text.clone()),
                    )
            }
            ColKind::Combo(_) => div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .px(px(6.))
                .gap(px(2.))
                .child(div().min_w_0().flex_1().truncate().child(display_text.clone()))
                .child(grid_icon(LucideIcon::ChevronDown, 12., pal.muted_text)),
            _ => div()
                .flex_1()
                .min_w_0()
                .when(error.is_some(), |d| d.pl(px(4.)).pr(px(6.)))
                .when(error.is_none(), |d| d.px(px(6.)))
                .truncate()
                .child(display_text.clone()),
        };
        cell = cell.child(content);
        let is_editing_cell = st.editing.as_ref().is_some_and(|e| e.row == view_row && e.col == col);
        if st.popup.is_none() && !is_editing_cell {
            if let Some(err) = error {
                let tip: SharedString = err.into();
                cell = cell.anchored_tooltip(move |_, cx| text_tooltip(tip.clone(), cx));
            } else if column.show_tooltip && !display_text.is_empty() {
                let tip: SharedString = display_text.into();
                cell = cell.anchored_tooltip(move |_, cx| text_tooltip(tip.clone(), cx));
            }
        }
        cell
    }

    fn render_search_bar(&self, theme: &UiTheme, pal: &GridPalette, cx: &mut Context<Self>) -> Div {
        let has_search = self.state.has_search();
        let (current, total) = self.state.search_count();
        let count_label = if !has_search {
            String::new()
        } else if total == 0 {
            "无结果".to_string()
        } else if current == 0 {
            format!("{total} 处")
        } else {
            format!("{current}/{total}")
        };
        let fg = theme.colors.foreground;
        let primary_fg = theme.colors.primary_foreground;
        let bar = div()
            .flex_none()
            .h(px(SEARCH_BAR_HEIGHT as f32))
            .flex()
            .items_center()
            .gap(px(5.))
            .px(px(8.))
            .bg(pal.header_bg)
            .border_b_1()
            .border_color(pal.border)
            .child(
                div().w(px(220.)).flex_none().child(
                    Input::new(&self.search_input)
                        .aria_label("搜索表格")
                        .h(px(26.))
                        .text_size(px(12.)),
                ),
            )
            .child(
                Button::new("search-prev")
                    .variant(ButtonVariant::Outline)
                    .size(ButtonSize::IconXs)
                    .aria_label("上一个匹配")
                    .disabled(total == 0)
                    .on_click(cx.listener(|this, _, window, cx| this.step_search(false, window, cx)))
                    .child(grid_icon(LucideIcon::ChevronLeft, 13., fg)),
            )
            .child(
                Button::new("search-next")
                    .variant(ButtonVariant::Outline)
                    .size(ButtonSize::IconXs)
                    .aria_label("下一个匹配")
                    .disabled(total == 0)
                    .on_click(cx.listener(|this, _, window, cx| this.step_search(true, window, cx)))
                    .child(grid_icon(LucideIcon::ChevronRight, 13., fg)),
            )
            .when(!count_label.is_empty(), |d| {
                d.child(Badge::new(count_label).variant(if total == 0 { BadgeVariant::Destructive } else { BadgeVariant::Secondary }))
            })
            .when(has_search, |d| {
                d.child(
                    Button::new("search-clear")
                        .variant(ButtonVariant::Ghost)
                        .size(ButtonSize::IconXs)
                        .aria_label("清除搜索")
                        .on_click(cx.listener(|this, _, window, cx| this.clear_search(window, cx)))
                        .child(grid_icon(LucideIcon::X, 13., pal.muted_text)),
                )
            })
            .child(div().flex_1())
            .child(
                Button::new("filter-errors")
                    .variant(if self.state.show_errors_only { ButtonVariant::Default } else { ButtonVariant::Outline })
                    .size(ButtonSize::Xs)
                    .aria_label("筛选错误行")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.state.toggle_errors_filter(&this.rows);
                        this.emit_selection(cx);
                        cx.notify();
                    }))
                    .child(grid_btn_content(
                        LucideIcon::CircleAlert,
                        if self.state.show_errors_only { "错误行：开" } else { "错误行" },
                        if self.state.show_errors_only { primary_fg } else { pal.error_text },
                    )),
            )
            .child(
                Button::new("filter-highlight")
                    .variant(if self.state.show_highlighted_only { ButtonVariant::Default } else { ButtonVariant::Outline })
                    .size(ButtonSize::Xs)
                    .aria_label("筛选高亮行")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.state.toggle_highlight_filter(&this.rows);
                        this.emit_selection(cx);
                        cx.notify();
                    }))
                    .child(grid_btn_content(
                        LucideIcon::Highlighter,
                        if self.state.show_highlighted_only { "高亮行：开" } else { "高亮行" },
                        if self.state.show_highlighted_only { primary_fg } else { fg },
                    )),
            )
            .child(
                Button::new("replace-toggle")
                    .variant(if self.replace_open { ButtonVariant::Default } else { ButtonVariant::Outline })
                    .size(ButtonSize::Xs)
                    .aria_label("显示替换栏")
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_replace(window, cx)))
                    .child(grid_btn_content(
                        LucideIcon::Replace,
                        "替换",
                        if self.replace_open { primary_fg } else { fg },
                    )),
            )
            .when(self.state.has_active_filters(), |d| {
                d.child(
                    Button::new("clear-filters")
                        .variant(ButtonVariant::Ghost)
                        .size(ButtonSize::Xs)
                        .aria_label("清除筛选")
                        .on_click(cx.listener(|this, _, window, cx| this.clear_all_filters(window, cx)))
                        .child(grid_btn_content(LucideIcon::FunnelX, "清除筛选", pal.muted_text)),
                )
            });
        if self.replace_open {
            let replace_row = div()
                .flex_none()
                .h(px(REPLACE_BAR_HEIGHT as f32))
                .flex()
                .items_center()
                .gap(px(5.))
                .px(px(8.))
                .bg(pal.header_bg)
                .border_b_1()
                .border_color(pal.border)
                .child(
                    div().w(px(220.)).flex_none().child(
                        Input::new(&self.replace_input)
                            .aria_label("替换为")
                            .h(px(26.))
                            .text_size(px(12.)),
                    ),
                )
                .child(
                    Button::new("replace-one")
                        .variant(ButtonVariant::Outline)
                        .size(ButtonSize::Xs)
                        .label("替换")
                        .disabled(self.read_only)
                        .on_click(cx.listener(|this, _, _, cx| this.replace_one(cx))),
                )
                .child(
                    Button::new("replace-all")
                        .variant(ButtonVariant::Secondary)
                        .size(ButtonSize::Xs)
                        .label("全部替换")
                        .disabled(self.read_only)
                        .on_click(cx.listener(|this, _, _, cx| this.replace_all(cx))),
                )
                .child(div().flex_1())
                .child(div().flex_none().text_color(pal.muted_text).text_size(px(11.)).child("范围：选中行，未选中时为全部可见行"));
            div().flex_none().flex().flex_col().child(bar).child(replace_row)
        } else {
            div().flex_none().flex().flex_col().child(bar)
        }
    }

    fn render_header(&self, pal: &GridPalette, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let st = &self.state;
        let bounds_cell = self.header_bounds.clone();
        let mut header = div()
            .id("grid-header")
            .relative()
            .flex_none()
            .w_full()
            .h(px(HEADER_HEIGHT as f32))
            .bg(pal.header_bg)
            .border_b_1()
            .border_color(pal.border)
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::header_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::header_mouse_right))
            .child(
                canvas(
                    move |bounds, _, _| bounds_cell.set(bounds),
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            );
        let scroll_left = st.layout.left_width;
        let scroll_w = st.layout.scroll_viewport();
        let mut scroll_header = div()
            .absolute()
            .left(px(scroll_left as f32))
            .top_0()
            .w(px(scroll_w as f32))
            .h_full()
            .overflow_hidden();
        let mut pinned_headers = Vec::new();
        for col in self.paint_order() {
            let Some(column) = st.columns.get(col) else { continue; };
            let (x, w) = st.layout.column_rect(col, st.scroll_x);
            if w <= 0. {
                continue;
            }
            let is_scrollable = matches!(st.layout.regions.get(col), Some(Region::Scrollable));
            let cell_left = if is_scrollable { x - scroll_left } else { x };
            let filtered = st.filters.get(&column.key).is_some_and(|f| f.active());
            let hover_filter = st.hover_filter == Some(column.key);
            let mut cell = div()
                .absolute()
                .left(px(cell_left as f32))
                .top_0()
                .w(px(w as f32))
                .h(px(HEADER_HEIGHT as f32))
                .overflow_hidden()
                .flex()
                .items_center()
                .px(px(8.))
                .border_r_1()
                .border_color(pal.divider)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(pal.header_text)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(column.header),
                );
            if column.filterable && !column.key.is_bool() {
                let funnel_color = if filtered {
                    pal.link
                } else if hover_filter {
                    pal.header_text
                } else {
                    pal.muted_text.opacity(0.65)
                };
                cell = cell.child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .child(grid_icon(LucideIcon::Funnel, 11., funnel_color))
                        .when(filtered, |d| d.child(div().w(px(5.)).h(px(5.)).rounded_full().bg(pal.link))),
                );
            }
            if is_scrollable {
                scroll_header = scroll_header.child(cell);
            } else {
                pinned_headers.push(cell);
            }
        }
        header = header.child(scroll_header);
        for cell in pinned_headers {
            header = header.child(cell);
        }
        header = append_pinned_seams(header, &st.layout, st.scroll_x, pal);
        let active = st.hover_resize.or_else(|| st.resize.as_ref().map(|r| st.columns[r.col].key));
        if let Some(key) = active {
            if let Some(col) = st.column_index(key) {
                let (x, w) = st.layout.column_rect(col, st.scroll_x);
                let edge = x + w;
                let is_scrollable = matches!(st.layout.regions.get(col), Some(Region::Scrollable));
                let visible = w > 0. && (!is_scrollable || (edge >= scroll_left && edge <= scroll_left + scroll_w));
                if visible {
                    header = header.child(
                        div()
                            .absolute()
                            .left(px((edge - 1.) as f32))
                            .top_0()
                            .w(px(2.))
                            .h_full()
                            .bg(pal.link),
                    );
                }
            }
        }
        header
    }

    fn render_body(&self, theme: &UiTheme, pal: &GridPalette, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let st = &self.state;
        let bounds_cell = self.body_bounds.clone();
        let handle = cx.entity();
        let prepaint = move |bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App| {
            let prev = bounds_cell.get();
            if prev.size != bounds.size {
                bounds_cell.set(bounds);
                let w = f64::from(f32::from(bounds.size.width));
                let h = f64::from(f32::from(bounds.size.height));
                let handle = handle.clone();
                window.defer(cx, move |_window, cx| {
                    let _ = handle.update(cx, |this, cx| {
                        this.state.set_viewport(w, h);
                        cx.notify();
                    });
                });
            } else if prev.origin != bounds.origin {
                bounds_cell.set(bounds);
            }
        };
        let mut body = div()
            .id("grid-body")
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .bg(pal.surface)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::body_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::body_right_down))
            .on_scroll(cx.listener(Self::body_scroll))
            .child(
                canvas(prepaint, |_, _, _, _| {})
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            );

        let range = st.visible_row_range();
        let scroll_left = st.layout.left_width;
        let scroll_w = st.layout.scroll_viewport();
        let mut scrollable_cols = Vec::new();
        let mut pinned_cols = Vec::new();
        for col in self.paint_order() {
            if matches!(st.layout.regions.get(col), Some(Region::Scrollable)) {
                scrollable_cols.push(col);
            } else {
                pinned_cols.push(col);
            }
        }
        let col_count = st.columns.len();
        for view_row in range {
            let Some(source) = st.source_row(view_row) else { continue; };
            let Some(row) = self.rows.get(source) else { continue; };
            let y = view_row as f64 * ROW_HEIGHT - st.scroll_y;
            let row_selected = (0..col_count).any(|c| st.selected.contains(&(view_row, c)));
            let row_hover = st.hover.is_some_and(|(r, _)| r == view_row);
            let row_bg = pal.row_bg(row.is_highlighted, row_selected, row_hover);
            let mut row_el = div()
                .absolute()
                .left_0()
                .top(px(y as f32))
                .w_full()
                .h(px(ROW_HEIGHT as f32))
                .bg(row_bg);
            let mut scroll_band = div()
                .absolute()
                .left(px(scroll_left as f32))
                .top_0()
                .w(px(scroll_w as f32))
                .h_full()
                .overflow_hidden();
            for &col in &scrollable_cols {
                let (x, w) = st.layout.column_rect(col, st.scroll_x);
                if w <= 0. {
                    continue;
                }
                scroll_band = scroll_band.child(self.cell_element(
                    view_row,
                    source,
                    col,
                    x - scroll_left,
                    w,
                    row_selected,
                    row_hover,
                    theme,
                    pal,
                ));
            }
            row_el = row_el.child(scroll_band);
            for &col in &pinned_cols {
                let (x, w) = st.layout.column_rect(col, st.scroll_x);
                if w <= 0. {
                    continue;
                }
                row_el = row_el.child(self.cell_element(view_row, source, col, x, w, row_selected, row_hover, theme, pal));
            }
            body = body.child(row_el);
        }

        if let Some(session) = &st.editing {
            if let Some((x, y, w, _)) = st.cell_rect(session.row, session.col) {
                let is_scrollable = matches!(st.layout.regions.get(session.col), Some(Region::Scrollable));
                let editor_left = if is_scrollable { x - scroll_left } else { x };
                let editor = div()
                    .absolute()
                    .left(px(editor_left as f32))
                    .top(px(y as f32))
                    .w(px(w as f32))
                    .h(px(ROW_HEIGHT as f32))
                    .border_1()
                    .border_color(pal.link)
                    .bg(pal.surface)
                    .child(
                        Input::new(&session.input)
                            .bordered(false)
                            .h_full()
                            .w_full()
                            .text_size(px(12.)),
                    );
                if is_scrollable {
                    body = body.child(
                        div()
                            .absolute()
                            .left(px(scroll_left as f32))
                            .top_0()
                            .w(px(scroll_w as f32))
                            .h_full()
                            .overflow_hidden()
                            .child(editor),
                    );
                } else {
                    body = body.child(editor);
                }
            }
        }

        body = append_pinned_seams(body, &st.layout, st.scroll_x, pal);

        let v_max = st.max_scroll_y();
        if v_max > 0. {
            let m = ScrollbarMetrics::compute(
                st.viewport_h,
                st.view.len() as f64 * ROW_HEIGHT,
                st.scroll_y,
                v_max,
                SCROLLBAR,
            );
            body = body
                .child(
                    div()
                        .absolute()
                        .right_0()
                        .top_0()
                        .w(px(SCROLLBAR as f32))
                        .h(px(m.track as f32))
                        .bg(pal.scrollbar_track),
                )
                .child(
                    div()
                        .absolute()
                        .right(px(2.))
                        .top(px(m.offset as f32))
                        .w(px((SCROLLBAR - 4.) as f32))
                        .h(px(m.thumb as f32))
                        .rounded(px(9999.))
                        .bg(pal.scrollbar_thumb),
                );
        }
        let h_max = st.layout.max_scroll_x();
        if h_max > 0. {
            let m = ScrollbarMetrics::compute(
                st.viewport_w,
                st.layout.scroll_width,
                st.scroll_x,
                h_max,
                SCROLLBAR,
            );
            body = body
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .bottom_0()
                        .w(px(m.track as f32))
                        .h(px(SCROLLBAR as f32))
                        .bg(pal.scrollbar_track),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(m.offset as f32))
                        .bottom(px(2.))
                        .w(px(m.thumb as f32))
                        .h(px((SCROLLBAR - 4.) as f32))
                        .rounded(px(9999.))
                        .bg(pal.scrollbar_thumb),
                );
        }

        if self.rows.is_empty() || st.view.is_empty() {
            let (title, description, icon, show_clear) = if self.rows.is_empty() {
                ("暂无注释数据", "打开 PDF 或导入 Excel Spec 后，注释行将显示在此处。", LucideIcon::Table2, false)
            } else {
                ("没有匹配的行", "当前筛选或搜索条件未匹配到任何注释。", LucideIcon::Search, true)
            };
            let mut empty = Empty::new().header(
                EmptyHeader::new()
                    .media(
                        EmptyMedia::new()
                            .with_variant(EmptyMediaVariant::Icon)
                            .child(grid_icon(icon, 16., pal.muted_text)),
                    )
                    .title(EmptyTitle::new().child(title))
                    .description(EmptyDescription::new().child(description)),
            );
            if show_clear {
                empty = empty.content(
                    EmptyContent::new().child(
                        Button::new("empty-clear")
                            .variant(ButtonVariant::Outline)
                            .size(ButtonSize::Xs)
                            .aria_label("清除筛选")
                            .on_click(cx.listener(|this, _, window, cx| this.clear_all_filters(window, cx)))
                            .child(grid_btn_content(LucideIcon::FunnelX, "清除筛选", theme.colors.foreground)),
                    ),
                );
            }
            body = body.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(empty),
            );
        }
        body
    }

    fn render_status_bar(&self, pal: &GridPalette, cx: &mut Context<Self>) -> Div {
        let total = self.rows.len();
        let filtered = self.state.view.len();
        let status = self.state.status_text(total);
        let mut bar = div()
            .flex_none()
            .h(px(STATUS_BAR_HEIGHT as f32))
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .bg(pal.header_bg)
            .border_t_1()
            .border_color(pal.border)
            .text_color(pal.muted_text)
            .text_size(px(11.))
            .child(div().flex_none().child(status));
        if filtered == 0 && total > 0 {
            bar = bar.child(
                Button::new("status-clear")
                    .variant(ButtonVariant::Ghost)
                    .size(ButtonSize::Xs)
                    .label("清除筛选")
                    .on_click(cx.listener(|this, _, window, cx| this.clear_all_filters(window, cx))),
            );
        }
        bar = bar.child(div().flex_1());
        if let Some((row, col)) = self.state.current {
            let name = self.state.columns.get(col).map(|c| c.header).unwrap_or("");
            bar = bar.child(div().flex_none().child(format!("{} · 第 {} 行", name, row + 1)));
        }
        bar
    }
}

impl Render for GridView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = UiTheme::read(cx).clone();
        let pal = GridPalette::from_theme(&theme);
        let body_top = SEARCH_BAR_HEIGHT + if self.replace_open { REPLACE_BAR_HEIGHT } else { 0. } + HEADER_HEIGHT;
        let panel_h = body_top + self.state.viewport_h + STATUS_BAR_HEIGHT;
        let search_bar = self.render_search_bar(&theme, &pal, cx);
        let header = self.render_header(&pal, cx);
        let body = self.render_body(&theme, &pal, cx);
        let status_bar = self.render_status_bar(&pal, cx);

        let mut root = div()
            .id("datagrid")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .bg(pal.surface)
            .text_color(pal.text)
            .text_size(px(12.))
            .font_family(theme.fonts.body.clone())
            .on_key_down(cx.listener(Self::key_down))
            .capture_key_down(cx.listener(Self::capture_key))
            .on_mouse_move(cx.listener(Self::root_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| this.finish_pointer(cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, cx| this.finish_pointer(cx)))
            .child(search_bar)
            .child(header)
            .child(body);

        if let Some(popup) = &self.state.popup {
            if !matches!(popup, ActivePopup::Adjust(_)) {
                root = root.child(self.backdrop(cx));
            }
            root = root.child(self.render_popup(popup, body_top, panel_h, &theme, &pal, cx));
        }
        if !self.state.suggestions.is_empty() {
            if let Some((x, y, w)) = self.state.editing.as_ref().and_then(|session| {
                self.state.cell_rect(session.row, session.col).map(|(x, y, w, _)| (x, y, w))
            }) {
                root = root.child(self.render_suggestions(x, y, w, body_top, &theme, &pal, cx));
            }
        }
        root.child(status_bar)
    }
}
